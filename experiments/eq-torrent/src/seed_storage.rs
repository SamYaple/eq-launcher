//! Only serve bytes read from complete, pinned assets. Keep one digest per
//! block instead of copying the layer. Never read into a peer's buffer until
//! the very same bytes pass authentication, even during concurrent writes.
use crate::active;
use anyhow::{Context, Result, bail, ensure};
use eq_install::{Control, Entry, manifest::validate_path, space::existing_directory};
use librqbit::{
    ManagedTorrentShared, TorrentMetadata,
    storage::{BoxStorageFactory, StorageFactory, StorageFactoryExt, TorrentStorage},
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fmt::Write,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

const BLOCK: usize = 16 * 1024;

struct Asset {
    relative: PathBuf,
    size: u64,
    blocks: Vec<[u8; 32]>,
}

struct Layer {
    root: PathBuf,
    assets: Vec<Asset>,
    failed: AtomicBool,
}

#[derive(Clone)]
pub(crate) struct ReadOnly(Arc<Layer>);

#[cfg(windows)]
fn open(root: &Path, relative: &Path) -> Result<File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const OPEN_REPARSE_POINT: u32 = 0x00200000;
    const BACKUP_SEMANTICS: u32 = 0x02000000;
    const REPARSE_POINT: u32 = 0x400;
    const SHARE_READ_WRITE: u32 = 3;
    const READ_ATTRIBUTES: u32 = 0x80;
    let path = root.join(relative);
    // Pin every ancestor against rename while opening the next component.
    // Open a reparse point itself, never its destination.
    let mut parents = Vec::new();
    for dir in path
        .parent()
        .context("No parent")?
        .ancestors()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        let handle = File::options()
            .access_mode(READ_ATTRIBUTES)
            .share_mode(SHARE_READ_WRITE)
            .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
            .open(dir)?;
        let meta = handle.metadata()?;
        ensure!(
            meta.is_dir() && meta.file_attributes() & REPARSE_POINT == 0,
            "Redirected seed directory"
        );
        parents.push(handle);
    }
    let file = File::options()
        .read(true)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)?;
    ensure!(
        file.metadata()?.file_attributes() & REPARSE_POINT == 0,
        "Redirected seed file"
    );
    Ok(file)
}

#[cfg(target_os = "linux")]
fn open(root: &Path, relative: &Path) -> Result<File> {
    use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};
    let dir = openat2(
        CWD,
        root,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?;
    Ok(openat2(
        &dir,
        relative,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
        Mode::empty(),
        ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    )?
    .into())
}

#[cfg(not(any(windows, target_os = "linux")))]
fn open(_: &Path, _: &Path) -> Result<File> {
    bail!("Seeding unsupported on this platform")
}

fn check(file: &File, size: u64) -> Result<()> {
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() == size,
        "Seed file missing or resized"
    );
    #[cfg(windows)]
    let links = winapi_util::file::information(file)?.number_of_links();
    #[cfg(unix)]
    let links = std::os::unix::fs::MetadataExt::nlink(&meta);
    #[cfg(any(windows, unix))]
    ensure!(links == 1, "Linked seed file");
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(64);
    for b in bytes {
        write!(out, "{b:02x}").unwrap();
    }
    out
}

/// The session supplies the full authenticated catalog layer in torrent order.
/// Missing, changed, linked or unreadable assets disqualify the entire layer.
pub(crate) fn validate(
    root: &Path,
    files: &[Entry],
    control: &Control<'_>,
) -> Result<Option<ReadOnly>> {
    active(control.cancel)?;
    ensure!(
        !root.as_os_str().is_empty() && !files.is_empty(),
        "Empty seed source"
    );
    let root = existing_directory(root)?;
    #[cfg(windows)]
    ensure!(
        matches!(root.components().next(), Some(std::path::Component::Prefix(p))
        if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_))),
        "Expected a local drive"
    );
    let mut assets = Vec::new();
    let mut seen = HashSet::new();
    let mut buf = vec![0; BLOCK];
    for (index, entry) in files.iter().enumerate() {
        active(control.cancel)?;
        validate_path(&entry.path)?;
        ensure!(
            seen.insert(entry.path.to_ascii_lowercase()),
            "Duplicate seed file"
        );
        let relative = PathBuf::from(&entry.path);
        let Ok(mut file) = open(&root, &relative) else {
            return Ok(None);
        };
        if check(&file, entry.size).is_err() {
            return Ok(None);
        }
        let mut remaining = entry.size;
        let mut whole = Sha256::new();
        let mut blocks = Vec::new();
        while remaining > 0 {
            active(control.cancel)?;
            let chunk = &mut buf[..remaining.min(BLOCK as u64) as usize];
            if file.read_exact(chunk).is_err() {
                return Ok(None);
            }
            whole.update(&*chunk);
            blocks.push(Sha256::digest(&*chunk).into());
            remaining -= chunk.len() as u64;
        }
        active(control.cancel)?;
        if check(&file, entry.size).is_err() || hex(&whole.finalize()) != entry.sha256 {
            return Ok(None);
        }
        assets.push(Asset {
            relative,
            size: entry.size,
            blocks,
        });
        (control.progress)(index + 1, files.len());
    }
    active(control.cancel)?;
    Ok(Some(ReadOnly(Arc::new(Layer {
        root,
        assets,
        failed: AtomicBool::new(false),
    }))))
}

impl ReadOnly {
    /// A failed read permanently revokes this layer, including factory clones.
    pub(crate) fn failed(&self) -> bool {
        self.0.failed.load(Ordering::Acquire)
    }

    fn read(&self, id: usize, offset: u64, mut out: &mut [u8]) -> Result<()> {
        ensure!(!self.failed(), "Revoked seed");
        let asset = self.0.assets.get(id).context("Bad seed index")?;
        ensure!(
            offset <= asset.size && out.len() as u64 <= asset.size - offset,
            "Bad seed range"
        );
        let mut file = open(&self.0.root, &asset.relative)?;
        check(&file, asset.size)?;
        let mut start = offset / BLOCK as u64 * BLOCK as u64;
        let mut skip = (offset - start) as usize;
        file.seek(SeekFrom::Start(start))?;
        let mut buf = vec![0; BLOCK];
        while !out.is_empty() {
            let chunk = &mut buf[..(asset.size - start).min(BLOCK as u64) as usize];
            file.read_exact(chunk)?;
            let index = usize::try_from(start / BLOCK as u64)?;
            let digest: [u8; 32] = Sha256::digest(&*chunk).into();
            ensure!(
                asset.blocks.get(index) == Some(&digest),
                "Seed data changed"
            );
            let n = out.len().min(chunk.len() - skip);
            out[..n].copy_from_slice(&chunk[skip..skip + n]);
            out = &mut out[n..];
            start += chunk.len() as u64;
            skip = 0;
        }
        check(&file, asset.size)?;
        ensure!(!self.failed(), "Revoked seed");
        Ok(())
    }
}

pub(crate) struct Storage(Mutex<Option<ReadOnly>>);

impl StorageFactory for ReadOnly {
    type Storage = Storage;
    fn create(&self, _: &ManagedTorrentShared, meta: &TorrentMetadata) -> Result<Storage> {
        ensure!(
            !self.failed()
                && meta.file_infos.len() == self.0.assets.len()
                && meta
                    .file_infos
                    .iter()
                    .zip(&self.0.assets)
                    .all(|(f, a)| f.relative_filename == a.relative && f.len == a.size),
            "Seed layer does not match metainfo"
        );
        Ok(Storage(Mutex::new(Some(self.clone()))))
    }
    fn clone_box(&self) -> BoxStorageFactory {
        self.clone().boxed()
    }
}

impl Storage {
    fn current(&self) -> Result<ReadOnly> {
        self.0
            .lock()
            .map_err(|_| anyhow::anyhow!("Seed unavailable"))?
            .clone()
            .context("Stopped seed")
    }
}

impl TorrentStorage for Storage {
    fn init(&mut self, _: &ManagedTorrentShared, _: &TorrentMetadata) -> Result<()> {
        Ok(())
    }
    fn take(&self) -> Result<Box<dyn TorrentStorage>> {
        let data = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("Seed unavailable"))?
            .take()
            .context("Stopped seed")?;
        Ok(Box::new(Self(Mutex::new(Some(data)))))
    }
    fn pread_exact(&self, id: usize, offset: u64, out: &mut [u8]) -> Result<()> {
        let seed = self.current()?;
        if let Err(e) = seed.read(id, offset, out) {
            seed.0.failed.store(true, Ordering::Release);
            out.fill(0);
            return Err(e);
        }
        Ok(())
    }
    fn pwrite_all(&self, _: usize, _: u64, _: &[u8]) -> Result<()> {
        self.current()?.0.failed.store(true, Ordering::Release);
        bail!("Seed is read-only")
    }
    fn ensure_file_length(&self, id: usize, length: u64) -> Result<()> {
        let seed = self.current()?;
        let asset = seed.0.assets.get(id).context("Bad seed index")?;
        ensure!(
            !seed.failed() && length == asset.size,
            "Seed cannot be resized"
        );
        check(&open(&seed.0.root, &asset.relative)?, length)
    }
    fn remove_file(&self, _: usize, _: &Path) -> Result<()> {
        bail!("Seed is read-only")
    }
    fn remove_directory_if_empty(&self, _: &Path) -> Result<()> {
        bail!("Seed is read-only")
    }
}
