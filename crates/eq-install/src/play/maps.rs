//! Keep pack directory matching consistent with the MA map reader.
use super::existing_directory;
use crate::packs::{parse_filename, validate_pack_id};
use anyhow::{Result, ensure};
use std::{collections::HashSet, fs, io::ErrorKind, path::Path};

pub fn validate_map_pack_ids(ids: &[String]) -> Result<()> {
    let mut seen = HashSet::new();
    for id in ids {
        validate_pack_id(id)?;
        ensure!(
            seen.insert(id.to_ascii_lowercase()),
            "Duplicate map pack: {id}"
        );
    }
    Ok(())
}

/// Never follow a link or choose between two case variants. Only a pack
/// with an actual map file is selectable. Never look inside maps/player.
pub fn installed_map_pack(root: &Path, id: &str) -> Result<bool> {
    validate_pack_id(id)?;
    let parent = root.join("maps/packs");
    let parent = match existing_directory(&parent) {
        Ok(path) => path,
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == ErrorKind::NotFound) =>
        {
            return Ok(false);
        }
        Err(e) => return Err(e),
    };
    let mut found = None;
    for item in fs::read_dir(&parent)? {
        let Ok(name) = item?.file_name().into_string() else {
            continue;
        };
        if name.eq_ignore_ascii_case(id) {
            ensure!(found.replace(name).is_none(), "Ambiguous map folder: {id}");
        }
    }
    if found.as_deref() != Some(id) {
        return Ok(false);
    }
    let directory = existing_directory(&parent.join(id))?;
    for item in fs::read_dir(directory)? {
        let item = item?;
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        if parse_filename(&name).is_ok() && item.file_type()?.is_file() {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn check(root: &Path, ids: &[String]) -> Result<()> {
    validate_map_pack_ids(ids)?;
    for id in ids {
        ensure!(
            installed_map_pack(root, id)?,
            "Install the {id} map pack in Zones & packs or remove it from your selection."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_selection_is_portable_and_preserves_player_data() -> Result<()> {
        let game = tempfile::tempdir()?;
        let root = game.path();
        check(root, &[])?;
        assert!(!installed_map_pack(root, "goods")?);
        for invalid in ["", "--offline", "a/b", "..", "COM0", "C:bad", "bad."] {
            assert!(validate_map_pack_ids(&[invalid.into()]).is_err());
        }
        assert!(validate_map_pack_ids(&["goods".into(), "Goods".into()]).is_err());
        let folder = root.join("maps/packs/goods");
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("readme.md"), "notes")?;
        assert!(!installed_map_pack(root, "goods")?);
        fs::write(folder.join("commons_42.txt"), "sparse")?;
        assert!(installed_map_pack(root, "goods")?);
        assert!(!installed_map_pack(root, "Goods")?);
        assert!(crate::scan::local_setting("Maps/PLAYER/commons_1.txt"));
        assert!(!crate::scan::local_setting(
            "maps/packs/player/commons_1.txt"
        ));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn linked_packs_are_never_selected() -> Result<()> {
        let game = tempfile::tempdir()?;
        let root = game.path();
        fs::create_dir_all(root.join("maps/packs"))?;
        std::os::unix::fs::symlink(root, root.join("maps/packs/linked"))?;
        assert!(installed_map_pack(root, "linked").is_err());
        Ok(())
    }
}
