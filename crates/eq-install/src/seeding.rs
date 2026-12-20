//! Per-installation opt-in. Only `Ok(Some(true))` permits seeding. Treat
//! unknown installations and all errors as disabled. Reload when changing
//! folders and before starting a new session. Verify the files separately.
use crate::{
    preferences::{self, Preference},
    repair::Root,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fmt::Write,
    path::{Component, Path},
    time::UNIX_EPOCH,
};

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Choice {
    location: String,
    directory: String,
    enabled: bool,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Settings {
    version: u32,
    choices: Vec<Choice>,
}

impl Preference for Settings {
    const MAX_BYTES: u64 = 128 * 1024;

    fn validate(&self) -> Result<()> {
        ensure!(self.version == 1, "Unsupported seeding settings version");
        let mut seen = HashSet::new();
        for choice in &self.choices {
            for key in [&choice.location, &choice.directory] {
                ensure!(
                    key.len() == 64
                        && key
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
                    "Invalid seeding installation identity"
                );
            }
            ensure!(seen.insert(&choice.location), "Duplicate seeding choice");
        }
        Ok(())
    }
}

fn digest(bytes: &[u8]) -> Result<String> {
    let mut key = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(key, "{byte:02x}")?;
    }
    Ok(key)
}

// The path distinguishes installations even when an old directory is moved.
// The volume, file ID and birth time reject a replacement at the same path,
// including reuse of an inode. Changes to files inside do not change consent.
fn identity(path: &Path) -> Result<(Root, String, String)> {
    ensure!(
        path.is_absolute() && !path.components().any(|c| c == Component::ParentDir),
        "Choose an absolute installation path without '..'"
    );
    let root = Root::open(path)?;
    let location = digest(root.path.as_os_str().as_encoded_bytes())?;
    let meta = root.path.metadata()?;
    let created = meta
        .created()
        .context("Cannot determine installation creation time")?
        .duration_since(UNIX_EPOCH)?
        .as_nanos();
    #[cfg(unix)]
    let (volume, index) = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    };
    #[cfg(windows)]
    let (volume, index) = {
        let handle = winapi_util::Handle::from_path_any(&root.path)?;
        let info = winapi_util::file::information(&handle)?;
        (info.volume_serial_number(), info.file_index())
    };
    ensure!(
        volume != 0 && index != 0 && created != 0,
        "Cannot identify installation folder"
    );
    let directory = digest(format!("{volume}:{index}:{created}").as_bytes())?;
    root.check()?;
    Ok((root, location, directory))
}

fn read_settings(settings_path: &Path, folder: &Root) -> Result<Option<Settings>> {
    let settings = preferences::load::<Settings>(settings_path)?;
    // The preference helper has checked existing ancestors for links. Check
    // directory identity too, to catch aliases such as alternate drive names.
    for parent in std::path::absolute(settings_path)?.ancestors().skip(1) {
        ensure!(
            !parent.try_exists()? || !same_file::is_same_file(parent, &folder.path)?,
            "Store seeding preferences outside the installation"
        );
    }
    folder.check()?;
    Ok(settings)
}

/// `None` means no choice for this exact installation. A decline is `Some(false)`.
pub fn load(settings_path: &Path, root: &Path) -> Result<Option<bool>> {
    let (folder, location, directory) = identity(root)?;
    let settings = read_settings(settings_path, &folder)?;
    Ok(settings.and_then(|s| {
        s.choices
            .into_iter()
            .find(|choice| choice.location == location && choice.directory == directory)
            .map(|choice| choice.enabled)
    }))
}

/// Save an explicit choice in the trusted per-user settings directory.
/// Retain other installations and replace any stale choice at this location.
pub fn save(settings_path: &Path, root: &Path, enabled: bool) -> Result<()> {
    let (folder, location, directory) = identity(root)?;
    let mut settings = read_settings(settings_path, &folder)?.unwrap_or(Settings {
        version: 1,
        choices: Vec::new(),
    });
    settings
        .choices
        .retain(|choice| choice.location != location);
    settings.choices.push(Choice {
        location,
        directory,
        enabled,
    });
    folder.check()?;
    preferences::save(settings_path, &settings)?;
    folder.check()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn choices_stay_separate_and_survive_file_changes() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("preferences/seeding.json");
        let first = temp.path().join("installation-a");
        let second = temp.path().join("installation-b");
        fs::create_dir(&first)?;
        fs::create_dir(&second)?;
        assert_eq!(load(&path, &first)?, None);
        assert!(!path.parent().unwrap().exists());
        save(&path, &first, true)?;
        assert_eq!(load(&path, &second)?, None);
        save(&path, &second, false)?;
        fs::write(first.join("demo.dat"), b"demo")?;
        assert_eq!(load(&path, &first.canonicalize()?)?, Some(true));
        assert_eq!(load(&path, &second)?, Some(false));
        save(&path, &second, true)?;
        save(&path, &first, false)?;
        assert_eq!(load(&path, &first)?, Some(false));
        assert_eq!(load(&path, &second)?, Some(true));
        assert!(!fs::read_to_string(path)?.contains("installation-"));
        Ok(())
    }

    #[test]
    fn neither_moved_nor_replaced_directories_inherit_consent() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("seeding.json");
        let root = temp.path().join("install");
        let moved = temp.path().join("moved");
        fs::create_dir(&root)?;
        save(&path, &root, true)?;
        fs::rename(&root, &moved)?;
        assert!(load(&path, &root).is_err());
        assert_eq!(load(&path, &moved)?, None);
        fs::create_dir(&root)?;
        assert_eq!(load(&path, &root)?, None);
        save(&path, &root, false)?;
        assert_eq!(load(&path, &root)?, Some(false));
        assert_eq!(
            preferences::load::<Settings>(&path)?.unwrap().choices.len(),
            1
        );
        Ok(())
    }

    #[test]
    fn invalid_storage_never_grants_consent_or_replaces_data() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("seeding.json");
        let root = temp.path().join("install");
        fs::create_dir(&root)?;
        assert!(save(&root.join("prefs/seeding.json"), &root, true).is_err());
        assert!(!root.join("prefs").exists());
        assert!(save(&path, Path::new("relative"), true).is_err());
        save(&path, &root, true)?;
        let original = fs::read(&path)?;
        let mut duplicate: serde_json::Value = serde_json::from_slice(&original)?;
        let first = duplicate["choices"][0].clone();
        duplicate["choices"].as_array_mut().unwrap().push(first);
        for invalid in [
            "{".to_owned(),
            r#"{"enabled":true}"#.to_owned(),
            r#"{"version":2,"choices":[]}"#.to_owned(),
            duplicate.to_string(),
            "x".repeat(Settings::MAX_BYTES as usize + 1),
        ] {
            fs::write(&path, &invalid)?;
            assert!(load(&path, &root).is_err());
            assert!(save(&path, &root, false).is_err());
            assert_eq!(fs::read_to_string(&path)?, invalid);
        }
        fs::write(&path, original)?;
        fs::hard_link(&path, temp.path().join("alias.json"))?;
        assert!(load(&path, &root).is_err());
        assert!(save(&path, &root, true).is_err());
        Ok(())
    }

    #[test]
    fn rejects_linked_installations() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("install");
        let alias = temp.path().join("linked");
        let path = temp.path().join("seeding.json");
        fs::create_dir(&root)?;
        save(&path, &root, true)?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(&root, &alias)?;
        #[cfg(windows)]
        if std::os::windows::fs::symlink_dir(&root, &alias).is_err() {
            return Ok(());
        }
        assert!(load(&path, &alias).is_err());
        assert!(save(&path, &alias, true).is_err());
        Ok(())
    }
}
