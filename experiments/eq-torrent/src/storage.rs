//! Keep the edges of shared pieces in bounded memory until verified.
//! The default file backend creates even unselected torrent paths.
use anyhow::{Context, Result, ensure};
use eq_install::transfers::DownloadBudget;
use librqbit::{
    ManagedTorrentShared, TorrentMetadata,
    storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt, TorrentStorage},
};
use librqbit_core::lengths::ValidPieceIndex;
use std::{
    collections::{HashMap, VecDeque},
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};

const MAX_SPILL: usize = 64 << 20;
const MAX_OPEN_FILES: usize = 16;

#[derive(Clone)]
pub(super) struct Selected {
    pub paths: Arc<HashMap<usize, PathBuf>>,
    budget: Arc<DownloadBudget>,
    stopped: Arc<AtomicBool>,
}

impl Selected {
    pub fn new(paths: HashMap<usize, PathBuf>, rate: Option<NonZeroU32>) -> Result<Self> {
        Ok(Self {
            paths: Arc::new(paths),
            budget: Arc::new(DownloadBudget::new(rate.map(|v| u64::from(v.get())))?),
            stopped: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
    }
}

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
                selected: self.paths.get(&id).cloned(),
            })
            .collect();
        Ok(Storage(Mutex::new(Some(Data {
            source: self.clone(),
            files,
            piece_size: meta.info.info().piece_length as usize,
            spill: HashMap::new(),
            open: VecDeque::new(),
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
    source: Selected,
    files: Vec<FileSlot>,
    piece_size: usize,
    spill: HashMap<u64, Box<[u8]>>,
    open: VecDeque<(usize, File)>,
}

impl Data {
    // Keep only the most recently used handles, even for a large pack.
    // The storage mutex protects each seek together with its read or write.
    // The cache moves with take() and closes with the session, before repair.
    fn selected_file(&mut self, id: usize, offset: u64) -> Result<&mut File> {
        if self.open.front().is_none_or(|(key, _)| *key != id) {
            let entry = if let Some(index) = self.open.iter().position(|(key, _)| *key == id) {
                self.open.remove(index).context("Missing cached file")?
            } else {
                let path = self
                    .files
                    .get(id)
                    .and_then(|f| f.selected.as_ref())
                    .context("Missing selected file")?;
                if self.open.len() == MAX_OPEN_FILES {
                    self.open.pop_back();
                }
                // Only use a file already created by the worker, never create
                // or truncate a path on a cache miss.
                (id, File::options().read(true).write(true).open(path)?)
            };
            self.open.push_front(entry);
        }
        let file = &mut self.open.front_mut().context("Missing cached file")?.1;
        file.seek(SeekFrom::Start(offset))?;
        Ok(file)
    }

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
        let mut guard = self.lock()?;
        let data = guard.as_mut().context("Stopped")?;
        let f = data.slot(id, offset, buf.len())?;
        if buf.is_empty() {
            return Ok(());
        }
        if f.selected.is_some() {
            data.selected_file(id, offset)?.read_exact(buf)?;
        } else {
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
        // librqbit's default vectored write always passes a second slice,
        // even when all bytes were in the first one.
        if buf.is_empty() {
            return Ok(());
        }
        // The engine's request bucket rounds the per-byte time down to
        // whole nanoseconds. Charge every staged byte, including spill and
        // retries, on its blocking disk worker before making it available.
        data.source
            .budget
            .charge(buf.len(), || data.source.stopped.load(Ordering::Acquire))?;
        if f.selected.is_some() {
            data.selected_file(id, offset)?.write_all(buf)?;
        } else {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::IoSlice;

    fn fixture(root: &Path) -> Result<Storage> {
        let mut files = Vec::new();
        for i in 0..=MAX_OPEN_FILES {
            let path = root.join(format!("{i}.dat"));
            File::create_new(&path)?;
            files.push(FileSlot {
                start: (1u64 << 32) + 8 * i as u64,
                len: 8,
                selected: Some(path),
            });
        }
        files.push(FileSlot {
            start: (1u64 << 32) + 512,
            len: 8,
            selected: None,
        });
        Ok(Storage(Mutex::new(Some(Data {
            source: Selected::new(HashMap::new(), None)?,
            files,
            piece_size: 16 * 1024,
            spill: HashMap::new(),
            open: VecDeque::new(),
        }))))
    }

    #[test]
    fn bounded_cache_handles_out_of_order_writes_eviction_and_transfer() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let storage = fixture(temp.path())?;
        let ids = || {
            storage
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .open
                .iter()
                .map(|(key, _)| *key)
                .collect::<Vec<_>>()
        };
        for id in 0..MAX_OPEN_FILES {
            storage.pwrite_all(id, 4, b"tail")?;
            storage.pwrite_all_vectored(id, 0, [IoSlice::new(b"he"), IoSlice::new(b"ad")])?;
        }
        assert_eq!(ids().len(), MAX_OPEN_FILES);
        let mut bytes = [0; 8];
        storage.pread_exact(0, 0, &mut bytes)?;
        assert_eq!(&bytes, b"headtail");
        assert_eq!(ids()[0], 0);
        storage.pwrite_all(MAX_OPEN_FILES, 0, b"new")?;
        assert_eq!(ids().len(), MAX_OPEN_FILES);
        assert!(!ids().contains(&1));
        storage.pwrite_all(1, 2, b"XX")?;
        assert_eq!(ids().len(), MAX_OPEN_FILES);
        let moved = storage.take()?;
        assert!(storage.pwrite_all(1, 0, b"x").is_err());
        moved.pread_exact(1, 0, &mut bytes)?;
        assert_eq!(&bytes, b"heXXtail");
        drop(moved);
        temp.close()?;
        Ok(())
    }

    #[test]
    fn aggregate_budget_charges_selected_spill_and_retries_at_sixty_mb() -> Result<()> {
        use std::time::{Duration, Instant};
        let temp = tempfile::tempdir()?;
        let storage = fixture(temp.path())?;
        let spill = MAX_OPEN_FILES + 1;
        let block = [7; 16 * 1024];
        let start = Instant::now();
        let source = Selected::new(HashMap::new(), NonZeroU32::new(60_000_000))?;
        {
            let mut guard = storage.lock()?;
            let data = guard.as_mut().unwrap();
            data.source = source.clone();
            data.files[0].len = block.len() as u64;
            data.files[spill].start = block.len() as u64;
            data.files[spill].len = block.len() as u64;
        }
        // A new provider uses the same process-wide budget. Simulate
        // concurrent work here without involving a real HTTP source.
        let http = DownloadBudget::new(Some(60_000_000))?;
        for _ in 0..256 {
            storage.pwrite_all(0, 0, &block)?;
            storage.pwrite_all(spill, 0, &block)?;
            http.charge(block.len(), || false)?;
        }
        // 12,582,912 bytes at 60,000,000 B/s, not 16 ns per byte.
        assert!(start.elapsed() >= Duration::from_nanos(209_715_200));
        source.stop();
        assert!(storage.pwrite_all(0, 0, &[8]).is_err());
        assert_eq!(std::fs::read(temp.path().join("0.dat"))?, block);
        Ok(())
    }

    #[test]
    fn empty_spill_and_invalid_writes_never_open_a_file() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let storage = fixture(temp.path())?;
        storage.pwrite_all(0, 8, b"")?;
        assert!(storage.pwrite_all(0, 9, b"").is_err());
        assert!(storage.pwrite_all(1, 7, b"ab").is_err());
        let spill = MAX_OPEN_FILES + 1;
        storage.pwrite_all(spill, 0, b"12345678")?;
        let mut bytes = [0; 8];
        storage.pread_exact(spill, 0, &mut bytes)?;
        assert_eq!(&bytes, b"12345678");
        std::fs::remove_file(temp.path().join("1.dat"))?;
        assert!(storage.pwrite_all(1, 0, b"x").is_err());
        assert!(!temp.path().join("1.dat").exists());
        assert!(storage.lock()?.as_ref().unwrap().open.is_empty());
        Ok(())
    }
}
