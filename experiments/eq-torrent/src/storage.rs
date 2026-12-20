//! Keep the edges of shared pieces in bounded memory until verified.
//! The default file backend creates even unselected torrent paths.
use anyhow::{Context, Result, ensure};
use librqbit::{
    ManagedTorrentShared, TorrentMetadata,
    storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt, TorrentStorage},
};
use librqbit_core::lengths::ValidPieceIndex;
use std::{
    collections::HashMap,
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

const MAX_SPILL: usize = 64 << 20;

#[derive(Clone)]
pub(super) struct Selected(pub Arc<HashMap<usize, PathBuf>>);

impl StorageFactory for Selected {
    type Storage = Storage;
    fn create(&self, _: &ManagedTorrentShared, meta: &TorrentMetadata) -> Result<Storage> {
        let files = meta
            .file_infos
            .iter()
            .enumerate()
            .map(|(id, info)| FileSlot {
                start: info.offset_in_torrent,
                len: info.len,
                selected: self.0.get(&id).cloned(),
            })
            .collect();
        Ok(Storage(Mutex::new(Some(Data {
            files,
            piece_size: meta.info.info().piece_length as usize,
            spill: HashMap::new(),
        }))))
    }
    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

struct FileSlot {
    start: u64,
    len: u64,
    selected: Option<PathBuf>,
}

struct Data {
    files: Vec<FileSlot>,
    piece_size: usize,
    spill: HashMap<u64, Box<[u8]>>,
}

impl Data {
    fn slot(&self, id: usize, offset: u64, len: usize) -> Result<&FileSlot> {
        let f = self.files.get(id).context("Bad torrent file index")?;
        ensure!(
            offset <= f.len && len as u64 <= f.len - offset,
            "Torrent file range out of bounds"
        );
        Ok(f)
    }

    fn edge(&self, pos: u64, len: usize) -> Result<(u64, std::ops::Range<usize>)> {
        let piece = pos / self.piece_size as u64;
        let start = (pos % self.piece_size as u64) as usize;
        ensure!(
            len <= self.piece_size - start,
            "Spill crosses piece boundary"
        );
        Ok((piece, start..start + len))
    }
}

pub(super) struct Storage(Mutex<Option<Data>>);

impl Storage {
    fn lock(&self) -> Result<MutexGuard<'_, Option<Data>>> {
        self.0
            .lock()
            .map_err(|_| anyhow::anyhow!("Torrent storage unavailable"))
    }
}

impl TorrentStorage for Storage {
    fn init(&mut self, _: &ManagedTorrentShared, _: &TorrentMetadata) -> Result<()> {
        Ok(())
    }
    fn take(&self) -> Result<Box<dyn TorrentStorage>> {
        let data = self.lock()?.take().context("Already stopped")?;
        Ok(Box::new(Self(Mutex::new(Some(data)))))
    }
    fn pread_exact(&self, id: usize, offset: u64, buf: &mut [u8]) -> Result<()> {
        let guard = self.lock()?;
        let data = guard.as_ref().context("Stopped")?;
        let f = data.slot(id, offset, buf.len())?;
        if let Some(path) = &f.selected {
            let mut file = File::open(path)?;
            file.seek(SeekFrom::Start(offset))?;
            file.read_exact(buf)?;
        } else if !buf.is_empty() {
            let (piece, range) = data.edge(f.start + offset, buf.len())?;
            let bytes = data.spill.get(&piece).context("Piece not downloaded yet")?;
            buf.copy_from_slice(&bytes[range]);
        }
        Ok(())
    }
    fn pwrite_all(&self, id: usize, offset: u64, buf: &[u8]) -> Result<()> {
        let mut guard = self.lock()?;
        let data = guard.as_mut().context("Stopped")?;
        let f = data.slot(id, offset, buf.len())?;
        if let Some(path) = &f.selected {
            let mut file = File::options().write(true).open(path)?;
            file.seek(SeekFrom::Start(offset))?;
            file.write_all(buf)?;
        } else if !buf.is_empty() {
            let (piece, range) = data.edge(f.start + offset, buf.len())?;
            let size = data.piece_size;
            ensure!(
                data.spill.contains_key(&piece) || data.spill.len() < MAX_SPILL / size,
                "Too many incomplete shared pieces"
            );
            let bytes = data
                .spill
                .entry(piece)
                .or_insert_with(|| vec![0; size].into_boxed_slice());
            bytes[range].copy_from_slice(buf);
        }
        Ok(())
    }
    fn on_piece_completed(&self, index: ValidPieceIndex) -> Result<()> {
        self.lock()?
            .as_mut()
            .context("Stopped")?
            .spill
            .remove(&u64::from(index.get()));
        Ok(())
    }
    // All selected paths start empty. Avoid preallocating or resizing files
    // behind the launcher's back. Piece writes extend them to their final size.
    fn ensure_file_length(&self, _: usize, _: u64) -> Result<()> {
        Ok(())
    }
    fn remove_file(&self, _: usize, _: &Path) -> Result<()> {
        Ok(())
    }
    fn remove_directory_if_empty(&self, _: &Path) -> Result<()> {
        Ok(())
    }
}
