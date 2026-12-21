//! Match the MA graphics reader's directory and ID rules. The caller supplies
//! the signed native profile's inventory, separate from Titanium replacements.
use super::existing_directory;
use crate::{Entry, Kind, manifest::validate_path, packs::validate_pack_id, repair::Root};
use anyhow::{Result, ensure};
use std::{collections::HashSet, fs, io::ErrorKind, path::Path};

pub fn validate_graphics_pack_ids(ids: &[String]) -> Result<()> {
    let mut seen = HashSet::new();
    for id in ids {
        ensure!(
            id.len() <= 255 && validate_pack_id(id).is_ok(),
            "Invalid graphics pack ID"
        );
        ensure!(
            seen.insert(id.to_ascii_lowercase()),
            "Duplicate graphics pack: {id}"
        );
    }
    Ok(())
}

fn directory(root: &Path, id: &str) -> Result<bool> {
    let parent = match existing_directory(&root.join("graphics/packs")) {
        Ok(path) => path,
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|error| error.kind() == ErrorKind::NotFound) =>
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
            ensure!(
                found.replace(name).is_none(),
                "Ambiguous graphics folder: {id}"
            );
        }
    }
    if found.as_deref() != Some(id) {
        return Ok(false);
    }
    existing_directory(&parent.join(id))?;
    Ok(true)
}

/// Fast availability check for Play. Full hashing belongs to Verify files.
/// Require the complete native pack even when some other pack is installed.
pub fn installed_graphics_pack(root: &Path, id: &str, files: &[Entry]) -> Result<bool> {
    validate_graphics_pack_ids(&[id.to_owned()])?;
    if files.is_empty() || !directory(root, id)? {
        return Ok(false);
    }
    let folder = Root::open(root)?;
    let prefix = format!("graphics/packs/{id}/");
    for file in files {
        validate_path(&file.path)?;
        ensure!(
            file.component == id && file.kind == Kind::Skin && file.path.starts_with(&prefix),
            "Expected a native graphics pack"
        );
        if file.size == 0 || folder.size(file, false)? != Some(file.size) {
            return Ok(false);
        }
    }
    folder.check()?;
    Ok(true)
}

pub(super) fn check(root: &Path, ids: &[String]) -> Result<()> {
    validate_graphics_pack_ids(ids)?;
    for id in ids {
        ensure!(
            directory(root, id)?,
            "Install the {id} graphics pack in Files & packs or remove it from your selection."
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphics_selection_requires_portable_ids_and_complete_files() -> Result<()> {
        let game = tempfile::tempdir()?;
        let root = game.path();
        check(root, &[])?;
        for id in [
            "",
            "--offline",
            "a/b",
            "..",
            "COM0",
            "C:bad",
            "bad.",
            &"w".repeat(256),
        ] {
            assert!(validate_graphics_pack_ids(&[id.into()]).is_err());
        }
        assert!(validate_graphics_pack_ids(&["HD".into(), "hd".into()]).is_err());
        let selected = crate::manifest::resolve(
            include_bytes!("../../../../fixtures/graphics-demo.json"),
            "native",
            &["bright".into()],
        )?;
        let files: Vec<_> = selected
            .files
            .into_iter()
            .filter(|f| f.component == "bright")
            .collect();
        assert_eq!(files.len(), 2);
        assert!(!installed_graphics_pack(root, "bright", &files)?);
        for file in &files {
            assert!(!installed_graphics_pack(root, "bright", &files)?);
            let path = root.join(&file.path);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, vec![0; file.size as usize])?;
        }
        assert!(installed_graphics_pack(root, "bright", &files)?);
        assert!(!installed_graphics_pack(root, "Bright", &files)?);
        fs::write(root.join(&files[0].path), b"short")?;
        assert!(!installed_graphics_pack(root, "bright", &files)?);
        fs::create_dir_all(root.join("graphics/packs/other"))?;
        assert!(installed_graphics_pack(root, "other", &files).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn linked_graphics_directories_are_not_selected() -> Result<()> {
        let game = tempfile::tempdir()?;
        let root = game.path();
        fs::create_dir_all(root.join("graphics/packs"))?;
        std::os::unix::fs::symlink(root, root.join("graphics/packs/linked"))?;
        assert!(check(root, &["linked".into()]).is_err());
        Ok(())
    }
}
