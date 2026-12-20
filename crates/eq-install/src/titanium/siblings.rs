//! Convenience for a single file picker result. This is not authentication:
//! install still hashes each private image copy and rejects duplicate discs.
use super::{DISCS, Handle, Path, PathBuf, checked_image_sizes, fs, space};

/// Expand only a single selection, and only when the whole directory has
/// exactly one possible matching set. Any ambiguity leaves the picker intact.
pub fn expand_iso_selection(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    expand(paths, DISCS.map(|d| d.1), 4096)
}

fn expand(paths: Vec<PathBuf>, sizes: [u64; DISCS.len()], limit: usize) -> Vec<PathBuf> {
    let [selected] = paths.as_slice() else {
        return paths;
    };
    siblings(selected, sizes, limit).unwrap_or(paths)
}

fn iso(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("iso"))
}

fn regular_size(path: &Path) -> std::io::Result<Option<u64>> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Ok(None);
        }
    }
    Ok(meta.is_file().then_some(meta.len()))
}

fn siblings(selected: &Path, sizes: [u64; DISCS.len()], limit: usize) -> Option<Vec<PathBuf>> {
    if !iso(selected) {
        return None;
    }
    let absolute = std::path::absolute(selected).ok()?;
    let directory = space::existing_directory(absolute.parent()?).ok()?;
    if !sizes.contains(&regular_size(&absolute).ok()??) {
        return None;
    }
    let chosen = Handle::from_path(&absolute).ok()?;
    let mut identities = Vec::new();
    let mut found = Vec::new();
    for (index, entry) in fs::read_dir(directory).ok()?.enumerate() {
        if index >= limit {
            return None;
        }
        let path = entry.ok()?.path();
        if !iso(&path) {
            continue;
        }
        let Some(size) = regular_size(&path).ok()? else {
            continue;
        };
        if !sizes.contains(&size) {
            continue;
        }
        if found.len() == sizes.len() {
            return None;
        }
        let identity = Handle::from_path(&path).ok()?;
        if identities.contains(&identity) {
            return None;
        }
        found.push(if identity == chosen {
            selected.to_owned()
        } else {
            selected.parent()?.join(path.file_name()?)
        });
        identities.push(identity);
    }
    if !identities.contains(&chosen) {
        return None;
    }
    found.sort();
    checked_image_sizes(&found, sizes).ok()?;
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;

    // Like the real media, three of the discs have identical lengths.
    const SIZES: [u64; 5] = [4, 5, 5, 5, 3];

    fn images(dir: &Path) -> Result<Vec<PathBuf>> {
        let mut paths = Vec::new();
        for (i, size) in SIZES.into_iter().enumerate() {
            let path = dir.join(format!("disc {i}.IsO"));
            fs::write(&path, vec![0; size as usize])?;
            paths.push(path);
        }
        Ok(paths)
    }

    #[test]
    fn discovers_siblings_only_for_a_member_and_respects_explicit_selection() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = images(dir.path())?;
        let other = dir.path().join("other.iso");
        fs::write(&other, b"unrelated")?;
        fs::write(dir.path().join("copy.zip"), b"12345")?;
        for selected in &paths {
            assert_eq!(expand(vec![selected.clone()], SIZES, 10), paths);
        }
        assert_eq!(expand(vec![other.clone()], SIZES, 10), [other]);
        let explicit = vec![paths[2].clone(), paths[0].clone()];
        assert_eq!(expand_iso_selection(explicit.clone()), explicit);
        assert!(expand_iso_selection(vec![]).is_empty());
        Ok(())
    }

    #[test]
    fn incomplete_ambiguous_aliased_or_truncated_scan_keeps_original() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let paths = images(dir.path())?;
        let original = vec![paths[0].clone()];
        let check = |limit| assert_eq!(expand(original.clone(), SIZES, limit), original);
        check(4);
        fs::write(dir.path().join("extra.iso"), b"12345")?;
        check(20);
        fs::remove_file(dir.path().join("extra.iso"))?;
        fs::write(&paths[1], b"1234")?;
        check(20);
        fs::remove_file(&paths[1])?;
        check(20);
        fs::hard_link(&paths[2], &paths[1])?;
        check(20);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_folder_or_image_never_supplies_a_disc() -> Result<()> {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir()?;
        let paths = images(dir.path())?;
        let alias = dir.path().join("alias");
        symlink(dir.path(), &alias)?;
        let selected = vec![alias.join("disc 2.IsO")];
        assert_eq!(expand(selected.clone(), SIZES, 20), selected);
        fs::remove_file(&paths[2])?;
        symlink(&paths[3], &paths[2])?;
        for path in [&paths[0], &paths[2]] {
            let selected = vec![path.clone()];
            assert_eq!(expand(selected.clone(), SIZES, 20), selected);
        }
        Ok(())
    }
}
