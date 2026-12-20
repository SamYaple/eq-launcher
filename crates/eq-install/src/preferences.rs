//! Shared, bounded JSON preferences in a private per-user directory.
use anyhow::{Context, Result, ensure};
use serde::{Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;

pub(crate) trait Preference: Serialize + DeserializeOwned + Eq {
    const MAX_BYTES: u64;
    fn validate(&self) -> Result<()>;
}

fn absolute(path: &Path) -> Result<PathBuf> {
    ensure!(
        !path.components().any(|part| part == Component::ParentDir),
        "Invalid settings path"
    );
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("Missing settings filename")?;
    crate::manifest::validate_path(name)?;
    Ok(std::path::absolute(path)?)
}

// Inspect ancestors first, including dangling symlinks and Windows junctions.
// Limit the actual read even if the file changes after the metadata check.
fn read<T: Preference>(path: &Path) -> Result<Option<T>> {
    for part in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = match fs::symlink_metadata(part) {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(
                meta.file_attributes() & 0x400 == 0,
                "Settings path contains a reparse point"
            );
        }
        ensure!(!meta.is_symlink(), "Settings path contains a link");
        if part == path {
            ensure!(meta.is_file(), "Expected a regular settings file");
            ensure!(meta.len() <= T::MAX_BYTES, "Settings file is too large");
        } else {
            ensure!(meta.is_dir(), "Expected a settings directory");
        }
    }
    let file = File::open(path)?;
    #[cfg(windows)]
    let links = winapi_util::file::information(&file)?.number_of_links();
    #[cfg(unix)]
    let links = std::os::unix::fs::MetadataExt::nlink(&file.metadata()?);
    #[cfg(any(windows, unix))]
    ensure!(links == 1, "Settings file has multiple hard links");
    let mut bytes = Vec::new();
    file.take(T::MAX_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= T::MAX_BYTES,
        "Settings file is too large"
    );
    let settings: T = serde_json::from_slice(&bytes).context("Invalid settings file")?;
    settings.validate()?;
    Ok(Some(settings))
}

pub(crate) fn load<T: Preference>(path: &Path) -> Result<Option<T>> {
    read(&absolute(path)?)
}

/// Atomically publish validated settings through a sibling temporary file.
/// Refuse to replace malformed settings or a file changed while staging.
pub(crate) fn save<T: Preference>(path: &Path, settings: &T) -> Result<()> {
    settings.validate()?;
    let path = absolute(path)?;
    let previous = read::<T>(&path)?;
    let mut bytes = serde_json::to_vec_pretty(settings)?;
    bytes.push(b'\n');
    ensure!(
        bytes.len() as u64 <= T::MAX_BYTES,
        "Settings file is too large"
    );
    let parent = path.parent().context("Missing settings directory")?;
    fs::create_dir_all(parent)?;
    crate::space::existing_directory(parent)?;
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    ensure!(
        read::<T>(&path)? == previous,
        "Settings changed while saving"
    );
    if previous.is_some() {
        temp.persist(&path)?;
    } else {
        temp.persist_noclobber(&path)?;
    }
    Ok(())
}
