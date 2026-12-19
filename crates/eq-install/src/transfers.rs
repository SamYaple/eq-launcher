//! Shared transfer limits for the launcher and CLI. Use a private per-user
//! config directory. Reads never create files and invalid data is preserved.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;

pub const MAX_MB_PER_SEC: u32 = 10_000;
pub const MAX_CONNECTIONS: u16 = 1_000;
const MAX_JSON_BYTES: u64 = 4096;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// Decimal megabytes per second. Zero means unlimited.
    pub max_download_mb_per_sec: u32,
    /// Maximum simultaneous torrent peer connections.
    pub max_torrent_connections: u16,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            max_download_mb_per_sec: 0,
            max_torrent_connections: 50,
        }
    }
}

impl Settings {
    /// Returns None for an unlimited download.
    pub fn bytes_per_second(&self) -> Option<u64> {
        (self.max_download_mb_per_sec != 0)
            .then(|| u64::from(self.max_download_mb_per_sec) * 1_000_000)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.max_download_mb_per_sec <= MAX_MB_PER_SEC,
            "Download limit must be between 0 and {MAX_MB_PER_SEC} MB/s"
        );
        ensure!(
            (1..=MAX_CONNECTIONS).contains(&self.max_torrent_connections),
            "Torrent connections must be between 1 and {MAX_CONNECTIONS}"
        );
        Ok(())
    }
}

fn absolute(path: &Path) -> Result<PathBuf> {
    ensure!(
        !path.components().any(|part| part == Component::ParentDir),
        "Invalid transfer settings path"
    );
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("Missing transfer settings filename")?;
    crate::manifest::validate_path(name)?;
    Ok(std::path::absolute(path)?)
}

// Inspect ancestors first, including dangling symlinks and Windows junctions.
// Limit the actual read even if the file changes after the metadata check.
fn read(path: &Path) -> Result<Option<Settings>> {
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
                "Transfer settings path contains a reparse point"
            );
        }
        ensure!(!meta.is_symlink(), "Transfer settings path contains a link");
        if part == path {
            ensure!(meta.is_file(), "Expected a regular transfer settings file");
            ensure!(
                meta.len() <= MAX_JSON_BYTES,
                "Transfer settings file is too large"
            );
        } else {
            ensure!(meta.is_dir(), "Expected a transfer settings directory");
        }
    }
    let file = File::open(path)?;
    #[cfg(windows)]
    let links = winapi_util::file::information(&file)?.number_of_links();
    #[cfg(unix)]
    let links = std::os::unix::fs::MetadataExt::nlink(&file.metadata()?);
    #[cfg(any(windows, unix))]
    ensure!(links == 1, "Transfer settings file has multiple hard links");
    let mut bytes = Vec::new();
    file.take(MAX_JSON_BYTES + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= MAX_JSON_BYTES,
        "Transfer settings file is too large"
    );
    let settings: Settings =
        serde_json::from_slice(&bytes).context("Invalid transfer settings file")?;
    settings.validate()?;
    Ok(Some(settings))
}

/// Return defaults only when no settings file exists.
pub fn load(path: &Path) -> Result<Settings> {
    Ok(read(&absolute(path)?)?.unwrap_or_default())
}

/// Atomically publish validated settings through a sibling temporary file.
/// Refuse to replace malformed settings or a file changed while staging.
pub fn save(path: &Path, settings: Settings) -> Result<()> {
    settings.validate()?;
    let path = absolute(path)?;
    let previous = read(&path)?;
    let parent = path
        .parent()
        .context("Missing transfer settings directory")?;
    fs::create_dir_all(parent)?;
    crate::space::existing_directory(parent)?;
    let mut temp = NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut temp, &settings)?;
    temp.write_all(b"\n")?;
    temp.as_file().sync_all()?;
    ensure!(
        read(&path)? == previous,
        "Transfer settings changed while saving"
    );
    if previous.is_some() {
        temp.persist(&path)?;
    } else {
        temp.persist_noclobber(&path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_rates_and_connection_bounds() {
        let mut settings = Settings::default();
        assert_eq!(settings.bytes_per_second(), None);
        assert_eq!(settings.max_torrent_connections, 50);
        settings.max_download_mb_per_sec = 1;
        settings.max_torrent_connections = 1;
        settings.validate().unwrap();
        assert_eq!(settings.bytes_per_second(), Some(1_000_000));
        settings.max_download_mb_per_sec = MAX_MB_PER_SEC;
        settings.max_torrent_connections = MAX_CONNECTIONS;
        settings.validate().unwrap();
        assert_eq!(settings.bytes_per_second(), Some(10_000_000_000));
        settings.max_download_mb_per_sec += 1;
        assert!(settings.validate().is_err());
        settings.max_download_mb_per_sec = 0;
        for connections in [0, MAX_CONNECTIONS + 1] {
            settings.max_torrent_connections = connections;
            assert!(settings.validate().is_err());
        }
    }

    #[test]
    fn missing_is_read_only_and_saves_round_trip() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("prefs/transfers.json");
        let mut settings = Settings::default();
        assert_eq!(load(&path)?, settings);
        assert!(!path.parent().unwrap().exists());
        save(&path, settings)?;
        settings.max_download_mb_per_sec = 123;
        settings.max_torrent_connections = 900;
        save(&path, settings)?;
        assert_eq!(load(&path)?, settings);
        assert!(
            save(
                &path,
                Settings {
                    max_torrent_connections: 0,
                    ..settings
                }
            )
            .is_err()
        );
        assert_eq!(load(&path)?, settings);
        assert_eq!(fs::read_dir(path.parent().unwrap())?.count(), 1);
        Ok(())
    }

    #[test]
    fn corrupt_or_unsupported_preferences_are_preserved() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("transfers.json");
        let oversized = format!(
            "{}{}",
            serde_json::to_string(&Settings::default())?,
            " ".repeat(MAX_JSON_BYTES as usize)
        );
        for data in [
            "",
            "{",
            "{}",
            &oversized,
            r#"{"max_download_mb_per_sec":1,"max_torrent_connections":0}"#,
            r#"{"max_download_mb_per_sec":10001,"max_torrent_connections":1}"#,
            r#"{"max_download_mb_per_sec":1,"max_torrent_connections":50,"other":1}"#,
        ] {
            fs::write(&path, data)?;
            assert!(load(&path).is_err());
            assert!(save(&path, Settings::default()).is_err());
            assert_eq!(fs::read_to_string(&path)?, data);
        }
        Ok(())
    }

    #[test]
    fn refuse_hard_links_and_non_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("source.json");
        let link = dir.path().join("alias.json");
        save(&file, Settings::default())?;
        fs::hard_link(&file, &link)?;
        for path in [
            link.as_path(),
            dir.path(),
            &dir.path().join("nested/../other.json"),
        ] {
            assert!(load(path).is_err());
            assert!(save(path, Settings::default()).is_err());
        }
        assert!(same_file::is_same_file(file, link)?);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn refuse_linked_parents_and_dangling_links() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let link = dir.path().join("linked");
        let dangling = dir.path().join("dangling");
        std::os::unix::fs::symlink(dir.path(), &link)?;
        std::os::unix::fs::symlink(dir.path().join("absent"), &dangling)?;
        for path in [link.join("transfers.json"), dangling] {
            assert!(load(&path).is_err());
            assert!(save(&path, Settings::default()).is_err());
        }
        Ok(())
    }
}
