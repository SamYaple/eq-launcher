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

// Walk from the root descriptor without following symlinks. macOS lacks
// openat2, so enforce each component and mount boundary separately.
#[cfg(target_os = "macos")]
fn open(root: &Path, relative: &Path) -> Result<File> {
    use rustix::fs::{Mode, OFlags, openat};
    use std::{os::unix::fs::MetadataExt, path::Component};
    let flags =
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NOCTTY;
    let mut dir = File::open("/")?;
    for component in root.components() {
        if component == Component::RootDir {
            continue;
        }
        let Component::Normal(part) = component else {
            bail!("Invalid seed root")
        };
        dir = openat(&dir, part, flags | OFlags::DIRECTORY, Mode::empty())?.into();
    }
    let device = dir.metadata()?.dev();
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        let Component::Normal(part) = component else {
            bail!("Invalid seed path")
        };
        let file: File = openat(
            &dir,
            part,
            if components.peek().is_some() {
                flags | OFlags::DIRECTORY
            } else {
                flags
            },
            Mode::empty(),
        )?
        .into();
        ensure!(file.metadata()?.dev() == device, "Mounted seed path");
        dir = file;
    }
    Ok(dir)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn open(_: &Path, _: &Path) -> Result<File> {
    bail!("Seeding unsupported on this platform")
}

/// Open a single regular file without following links or crossing a mount
/// below the supplied root. Also used to inspect untrusted resume candidates.
pub(crate) fn open_single(root: &Path, relative: &Path) -> Result<File> {
    let file = open(root, relative)?;
    check(&file, file.metadata()?.len())?;
    Ok(file)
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

pub(crate) fn hex(bytes: &[u8]) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use eq_install::Kind;
    use std::fs;

    fn entry(path: &str, data: &[u8]) -> Entry {
        Entry {
            path: path.into(),
            size: data.len() as u64,
            sha256: hex(&Sha256::digest(data)),
            component: "sample".into(),
            kind: Kind::Required,
        }
    }

    fn seed(root: &Path, files: &[Entry]) -> Result<Option<ReadOnly>> {
        validate(
            root,
            files,
            &Control {
                cancel: &AtomicBool::new(false),
                progress: &|_, _| {},
            },
        )
    }

    #[test]
    fn complete_layer_checks_all_entries_and_ignores_unrelated_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let entries = [
            entry("foo.dat", b"abc"),
            entry("bar.dat", b"xyz"),
            entry("empty.dat", b""),
        ];
        fs::write(root.join("foo.dat"), b"abc")?;
        fs::write(root.join("unrelated.dat"), b"unrelated")?;
        fs::write(root.join("empty.dat"), b"")?;
        assert!(seed(root, &entries)?.is_none());
        for invalid in [b"".as_slice(), b"xy", b"xyZ", b"xyzz"] {
            fs::write(root.join("bar.dat"), invalid)?;
            assert!(seed(root, &entries)?.is_none());
        }
        fs::write(root.join("bar.dat"), b"xyz")?;
        let source = seed(root, &entries)?.context("Expected valid seed")?;
        let storage = Storage(Mutex::new(Some(source)));
        let moved = storage.take()?;
        assert!(storage.pread_exact(0, 0, &mut [0; 1]).is_err());
        let mut output = [0; 3];
        moved.pread_exact(1, 0, &mut output)?;
        assert_eq!(&output, b"xyz");
        moved.pread_exact(2, 0, &mut [])?;
        assert!(moved.pread_exact(2, 0, &mut [0; 1]).is_err());
        Ok(())
    }

    #[test]
    fn arbitrary_ranges_checked_against_initial_data_before_copy() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir(root.join("assets"))?;
        let path = root.join("assets/data.dat");
        let mut bytes = (0..2 * BLOCK + 37)
            .map(|i| (i % 251) as u8)
            .collect::<Vec<_>>();
        fs::write(&path, &bytes)?;
        let original = entry("assets/data.dat", &bytes);
        let source = seed(root, &[original])?.context("Expected valid seed")?;
        let storage = Storage(Mutex::new(Some(source.clone())));
        for part in [
            0..1,
            10..BLOCK + 3,
            BLOCK..2 * BLOCK,
            BLOCK - 1..bytes.len(),
            bytes.len()..bytes.len(),
        ] {
            let mut output = vec![0; part.len()];
            storage.pread_exact(0, part.start as u64, &mut output)?;
            assert_eq!(output, bytes[part]);
        }
        // Even a change outside the requested subrange invalidates its block.
        bytes[BLOCK + 99] ^= 1;
        fs::write(&path, &bytes)?;
        let mut output = [1; 4];
        assert!(
            storage
                .pread_exact(0, (BLOCK - 2) as u64, &mut output)
                .is_err()
        );
        assert_eq!(output, [0; 4]);
        assert!(source.failed());
        assert!(storage.pread_exact(0, 0, &mut output).is_err());
        Ok(())
    }

    #[test]
    fn rejects_links_before_and_after_validation_and_disallows_traversal() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let path = root.join("data.dat");
        fs::write(&path, b"abc")?;
        for name in [
            "../data.dat",
            "C:/data.dat",
            "bad\\data.dat",
            "data.dat:secret",
            "a/../data.dat",
        ] {
            assert!(seed(root, &[entry(name, b"abc")]).is_err());
        }
        let entries = [entry("data.dat", b"abc")];
        let source = seed(root, &entries)?.context("Expected valid seed")?;
        fs::hard_link(&path, root.join("alias.dat"))?;
        assert!(seed(root, &entries)?.is_none());
        let storage = Storage(Mutex::new(Some(source)));
        assert!(storage.pread_exact(0, 0, &mut [0; 3]).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn rejects_parent_and_leaf_symlinks_even_with_matching_bytes() -> Result<()> {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::create_dir(root.join("data"))?;
        fs::write(root.join("data/content.dat"), b"xyz")?;
        symlink("data", root.join("alias"))?;
        symlink("data/content.dat", root.join("leaf.dat"))?;
        for path in ["alias/content.dat", "leaf.dat"] {
            assert!(seed(root, &[entry(path, b"xyz")])?.is_none());
        }
        Ok(())
    }

    #[test]
    fn cannot_create_overwrite_truncate_or_delete() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let path = root.join("data.dat");
        fs::write(&path, b"abc")?;
        let source = seed(root, &[entry("data.dat", b"abc")])?.context("Expected valid seed")?;
        let storage = Storage(Mutex::new(Some(source.clone())));
        storage.ensure_file_length(0, 3)?;
        assert!(storage.ensure_file_length(0, 4).is_err());
        assert!(storage.remove_file(0, &path).is_err());
        assert!(storage.remove_directory_if_empty(root).is_err());
        assert!(storage.pwrite_all(0, 0, b"new").is_err());
        assert!(source.failed());
        assert_eq!(fs::read(&path)?, b"abc");
        let source = seed(root, &[entry("data.dat", b"abc")])?.context("Expected valid seed")?;
        fs::remove_file(&path)?;
        let storage = Storage(Mutex::new(Some(source)));
        assert!(storage.ensure_file_length(0, 3).is_err());
        assert!(storage.pread_exact(0, 0, &mut [0; 3]).is_err());
        assert!(!path.exists());
        Ok(())
    }

    #[test]
    fn cancellation_before_and_after_hashing_prevents_activation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        fs::write(root.join("data.dat"), b"abc")?;
        let cancel = AtomicBool::new(false);
        let control = Control {
            cancel: &cancel,
            progress: &|done, total| {
                assert_eq!((done, total), (1, 1));
                cancel.store(true, Ordering::Relaxed);
            },
        };
        let files = [entry("data.dat", b"abc")];
        assert!(validate(root, &files, &control).is_err());
        assert!(cancel.load(Ordering::Relaxed));
        assert!(validate(root, &files, &control).is_err());
        Ok(())
    }
}
