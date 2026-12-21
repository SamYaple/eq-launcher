//! Remember a client choice and ordered map and graphics pack IDs only. Never store launch arguments, account data,
//! proxy details or the offline switch. A restored choice still requires
//! ordinary preview, managed-release validation and explicit launch.
use super::{FileSnapshot, check_path};
use crate::preferences::{self, Preference, identity, read_settings};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Choice {
    Original,
    /// Resolve the current verified release when selected, never an old path.
    Managed,
    Manual(PathBuf),
}

#[derive(Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Saved {
    location: String,
    directory: String,
    choice: Choice,
    sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    map_packs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    graphics_packs: Vec<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PackOrders {
    pub maps: Vec<String>,
    pub graphics: Vec<String>,
}

#[derive(Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Settings {
    version: u32,
    choices: Vec<Saved>,
}

fn hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub(super) fn client_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stem = lower
        .strip_suffix(".exe")
        .or_else(|| lower.strip_suffix(".appimage"))
        .unwrap_or(&lower);
    if matches!(stem, "eq-client" | "ma-client") {
        return true;
    }
    let Some(version) = stem
        .strip_prefix("ma-client-")
        .or_else(|| stem.strip_prefix("eq-client-"))
    else {
        return false;
    };
    let version = version.strip_prefix('v').unwrap_or(version);
    let version = version
        .strip_suffix("-x86_64-pc-windows-msvc")
        .or_else(|| version.strip_suffix("-x86_64-unknown-linux-gnu"))
        .or_else(|| version.strip_suffix("-aarch64-apple-darwin"))
        .or_else(|| version.strip_suffix("-x86_64-apple-darwin"))
        .unwrap_or(version);
    semver::Version::parse(version).is_ok()
}

fn manual(path: &Path) -> Result<()> {
    check_path(path)?;
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        ensure!(
            matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)|Prefix::VerbatimDisk(_))),
            "Select a local MA Client"
        );
    }
    ensure!(
        path.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(client_name),
        "Only recognized eq-client and ma-client executable names can be remembered"
    );
    Ok(())
}

impl Preference for Settings {
    const MAX_BYTES: u64 = 256 * 1024;
    fn validate(&self) -> Result<()> {
        ensure!(self.version == 1, "Unsupported client preferences version");
        let mut seen = HashSet::new();
        for entry in &self.choices {
            ensure!(
                hash(&entry.location) && hash(&entry.directory) && seen.insert(&entry.location),
                "Invalid or duplicate installation"
            );
            super::validate_map_pack_ids(&entry.map_packs)?;
            super::validate_graphics_pack_ids(&entry.graphics_packs)?;
            match (&entry.choice, &entry.sha256) {
                (Choice::Manual(path), Some(digest)) if hash(digest) => manual(path)?,
                (Choice::Original | Choice::Managed, None) => {}
                _ => anyhow::bail!("Invalid client preference"),
            }
        }
        Ok(())
    }
}

pub fn load(settings_path: &Path, root: &Path) -> Result<Option<Choice>> {
    Ok(load_with_packs(settings_path, root)?.map(|(client, _)| client))
}

pub fn load_with_packs(settings_path: &Path, root: &Path) -> Result<Option<(Choice, PackOrders)>> {
    let (folder, location, directory) = identity(root)?;
    let entry = read_settings::<Settings>(settings_path, &folder)?.and_then(|settings| {
        settings
            .choices
            .into_iter()
            .find(|s| s.location == location && s.directory == directory)
    });
    let Some(entry) = entry else { return Ok(None) };
    if let Choice::Manual(path) = &entry.choice {
        let selected = FileSnapshot::read(path, true, None)?;
        ensure!(
            Some(selected.digest) == entry.sha256,
            "The manual MA Client changed. Select it again."
        );
    }
    folder.check()?;
    Ok(Some((
        entry.choice,
        PackOrders {
            maps: entry.map_packs,
            graphics: entry.graphics_packs,
        },
    )))
}

pub fn save_maps(settings_path: &Path, root: &Path, ids: &[String]) -> Result<()> {
    super::validate_map_pack_ids(ids)?;
    update_order(settings_path, root, |entry| entry.map_packs = ids.to_vec())
}

pub fn save_graphics(settings_path: &Path, root: &Path, ids: &[String]) -> Result<()> {
    super::validate_graphics_pack_ids(ids)?;
    update_order(settings_path, root, |entry| {
        entry.graphics_packs = ids.to_vec()
    })
}

/// Changing pack order must neither re-pin a manual executable nor change the client.
fn update_order(settings_path: &Path, root: &Path, update: impl FnOnce(&mut Saved)) -> Result<()> {
    let (folder, location, directory) = identity(root)?;
    let mut settings = read_settings::<Settings>(settings_path, &folder)?
        .ok_or_else(|| anyhow::anyhow!("Select the game client again before saving packs."))?;
    let entry = settings
        .choices
        .iter_mut()
        .find(|s| s.location == location && s.directory == directory)
        .ok_or_else(|| {
            anyhow::anyhow!("This game folder changed. Select the game client again.")
        })?;
    update(entry);
    folder.check()?;
    preferences::save(settings_path, &settings)?;
    folder.check()
}

pub fn save(settings_path: &Path, root: &Path, choice: &Choice) -> Result<()> {
    save_and_restore_packs(settings_path, root, choice).map(|_| ())
}

/// Return this installation's saved order even if a missing client prevented
/// restoring the selection at startup. Reuse the settings read for this save.
pub fn save_and_restore_packs(
    settings_path: &Path,
    root: &Path,
    choice: &Choice,
) -> Result<PackOrders> {
    let (folder, location, directory) = identity(root)?;
    let mut settings = read_settings::<Settings>(settings_path, &folder)?.unwrap_or(Settings {
        version: 1,
        choices: vec![],
    });
    let orders = settings
        .choices
        .iter()
        .find(|s| s.location == location && s.directory == directory)
        .map(|entry| PackOrders {
            maps: entry.map_packs.clone(),
            graphics: entry.graphics_packs.clone(),
        })
        .unwrap_or_default();
    let mut entry = Saved {
        map_packs: orders.maps.clone(),
        graphics_packs: orders.graphics.clone(),
        location,
        directory,
        choice: choice.clone(),
        sha256: None,
    };
    if let Choice::Manual(path) = choice {
        manual(path)?;
        let selected = FileSnapshot::read(path, true, None)?;
        let canonical = path.canonicalize()?;
        ensure!(
            *selected.handle == same_file::Handle::from_path(&canonical)?,
            "Client path changed"
        );
        entry.choice = Choice::Manual(canonical);
        entry.sha256 = Some(selected.digest);
    }
    settings.choices.retain(|s| s.location != entry.location);
    settings.choices.push(entry);
    folder.check()?;
    preferences::save(settings_path, &settings)?;
    folder.check()?;
    Ok(orders)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn markers_belong_to_one_installation_only() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let prefs = temp.path().join("settings/clients.json");
        let a = temp.path().join("Installed 日本語");
        let b = temp.path().join("Other");
        fs::create_dir(&a)?;
        fs::create_dir(&b)?;
        assert_eq!(load(&prefs, &a)?, None);
        assert!(!prefs.exists());
        save(&prefs, &a, &Choice::Managed)?;
        assert_eq!(load(&prefs, &b)?, None);
        save(&prefs, &b, &Choice::Original)?;
        assert_eq!(load(&prefs, &a)?, Some(Choice::Managed));
        assert_eq!(load(&prefs, &b)?, Some(Choice::Original));
        fs::rename(&a, temp.path().join("old"))?;
        fs::create_dir(&a)?;
        assert_eq!(load(&prefs, &a)?, None);
        assert!(save(&a.join("clients.json"), &a, &Choice::Original).is_err());
        fs::write(&prefs, r#"{"version":1,"choices":[],"args":["--online"]}"#)?;
        assert!(load(&prefs, &a).is_err());
        assert!(save(&prefs, &b, &Choice::Managed).is_err());
        Ok(())
    }

    #[test]
    fn pack_orders_survive_client_switches_but_not_a_replaced_folder() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let prefs = temp.path().join("settings/clients.json");
        let a = temp.path().join("A");
        let b = temp.path().join("B");
        fs::create_dir(&a)?;
        fs::create_dir(&b)?;
        save(&prefs, &a, &Choice::Managed)?;
        save(&prefs, &b, &Choice::Managed)?;
        let order = vec!["zulu".to_owned(), "alpha".to_owned()];
        let graphics = vec!["classic".to_owned(), "highres".to_owned()];
        save_graphics(&prefs, &a, &graphics)?;
        save_maps(&prefs, &a, &order)?;
        save(&prefs, &a, &Choice::Original)?;
        save(&prefs, &a, &Choice::Managed)?;
        for invalid in [
            vec!["../player".into()],
            vec!["alpha".into(), "alpha".into()],
        ] {
            assert!(save_maps(&prefs, &a, &invalid).is_err());
            assert!(save_graphics(&prefs, &a, &invalid).is_err());
        }
        assert_eq!(
            load_with_packs(&prefs, &a)?,
            Some((
                Choice::Managed,
                PackOrders {
                    maps: order,
                    graphics
                }
            ))
        );
        assert_eq!(
            load_with_packs(&prefs, &b)?,
            Some((Choice::Managed, PackOrders::default()))
        );
        fs::rename(&a, temp.path().join("old"))?;
        fs::create_dir(&a)?;
        save(&prefs, &a, &Choice::Managed)?;
        assert_eq!(
            load_with_packs(&prefs, &a)?,
            Some((Choice::Managed, PackOrders::default()))
        );
        Ok(())
    }

    #[test]
    fn manual_is_a_pinned_selection_not_a_command() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let prefs = temp.path().join("choices.json");
        let game = temp.path().join("game");
        fs::create_dir(&game)?;
        let exe = temp
            .path()
            .join(format!("eq-client{}", std::env::consts::EXE_SUFFIX));
        fs::write(&exe, b"synthetic")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o700))?;
        }
        let other = exe.with_file_name("other.exe");
        fs::copy(&exe, &other)?;
        for path in [
            other,
            PathBuf::from("eq-client.exe"),
            exe.with_file_name("eq-client.exe --online"),
        ] {
            assert!(save(&prefs, &game, &Choice::Manual(path)).is_err());
        }
        save(&prefs, &game, &Choice::Manual(exe.clone()))?;
        assert_eq!(
            load(&prefs, &game)?,
            Some(Choice::Manual(exe.canonicalize()?))
        );
        fs::write(&exe, b"substitute")?;
        save_graphics(&prefs, &game, &["classic".into()])?;
        assert!(load(&prefs, &game).is_err());
        fs::remove_file(exe)?;
        assert!(load(&prefs, &game).is_err());
        save(&prefs, &game, &Choice::Original)?;
        assert_eq!(load(&prefs, &game)?, Some(Choice::Original));
        Ok(())
    }
}
