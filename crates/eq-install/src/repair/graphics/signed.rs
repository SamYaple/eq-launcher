//! Bind explicit Titanium switches to a signed selection. The expectation is
//! kept only in the reviewed plan. Launching a client never uses it.
use super::*;
use crate::{manifest, trust::data::Release};
use std::fs;

#[cfg(test)]
mod tests;

// These archives distinguish the Titanium and server profiles even though
// neither pack is allowed to replace them. Include them on restore as well.
const PROTECTED: [&str; 3] = ["gequip.s3d", "global4_chr.s3d", "growthplane_chr.s3d"];

#[derive(Clone, Debug)]
pub(super) struct Selection {
    data: Release,
    profile: String,
    archives: Vec<Archive>,
}

#[derive(Clone, Debug)]
struct Archive {
    desired: Entry,
    stock: Entry,
}

fn protected_entries(bytes: &[u8], profile: &str) -> Result<Vec<Entry>> {
    let owner = if profile == "titanium-graphics" {
        "graphics-stock"
    } else {
        profile
            .strip_suffix("-graphics")
            .filter(|id| id.starts_with("p99-v"))
            .context("Unrecognized original-client graphics profile")?
    };
    let stock = manifest::resolve(bytes, profile, &[])?;
    PROTECTED
        .into_iter()
        .map(|path| {
            stock
                .files
                .iter()
                .find(|e| e.path == path && e.kind == Kind::Required && e.component == owner)
                .cloned()
                .with_context(|| format!("Missing signed {profile} original for {path}"))
        })
        .collect()
}

fn check_receipt(root: &Root, profile: &str) -> Result<()> {
    use crate::titanium::{self, profile::Profile};
    if let Some(bytes) = titanium::read_inventory(&root.path)? {
        let expected = match titanium::profile::inspect(&bytes)? {
            Profile::Stock => "titanium-graphics".to_owned(),
            Profile::Project1999(version) => format!("p99-v{version}-graphics"),
        };
        ensure!(
            profile == expected,
            "Installed server files disagree with the Titanium inventory. Verify this installation."
        );
    }
    Ok(())
}

fn detect(root: &Root, manifest: &[u8], control: &Control<'_>) -> Result<String> {
    let mut actual = Vec::new();
    for name in PROTECTED {
        size(root, &journal::internal(name))?
            .with_context(|| format!("Missing graphics profile file {name}"))?;
        let path = root.path.join(name);
        single_link(&path)?;
        actual.push(fingerprint(&path, control)?);
    }
    let mut found = None;
    for profile in manifest::profiles(manifest)? {
        if !profile.ends_with("-graphics") || !manifest::single_graphics(manifest, &profile)? {
            continue;
        }
        if protected_entries(manifest, &profile)?
            .iter()
            .zip(&actual)
            .all(|(entry, file)| entry.size == file.size && entry.sha256 == file.sha256)
        {
            ensure!(found.is_none(), "Ambiguous graphics profile");
            found = Some(profile);
        }
    }
    let id = found.context(
        "Cannot verify the installed Titanium or P99 graphics. Verify files before continuing.",
    )?;
    check_receipt(root, &id)?;
    Ok(id)
}

pub(super) fn single_link(path: &Path) -> Result<()> {
    #[cfg(windows)]
    let links = winapi_util::file::information(&File::open(path)?)?.number_of_links();
    #[cfg(unix)]
    let links = std::os::unix::fs::MetadataExt::nlink(&fs::symlink_metadata(path)?);
    ensure!(links == 1, "Refusing a hard-linked graphics file");
    Ok(())
}

const RESERVED: &[&str] = &["original", "switch.lock", "switch.json"];

fn names_in(path: &Path, reserved: &[&str], archives: bool) -> Result<HashSet<String>> {
    let mut names = HashSet::new();
    for item in fs::read_dir(path)? {
        let name = item?.file_name();
        let Some(name) = name.to_str() else { continue };
        let key = name.to_ascii_lowercase();
        if (archives && key.ends_with(".s3d")) || reserved.contains(&key.as_str()) {
            ensure!(names.insert(key.clone()), "Ambiguous graphics path {key}");
            if !key.ends_with(".s3d") {
                ensure!(name == key, "Unexpected graphics path {name}");
            }
        }
    }
    Ok(names)
}

fn check_cache(root: &Root) -> Result<()> {
    root.check()?;
    if names_in(&root.path, &[CACHE], false)?.contains(CACHE) {
        super::super::check_dir(&root.path.join(CACHE))?;
        check_mounts(
            root,
            &journal::internal(".eq-launcher-graphics/switch.lock"),
        )?;
        names_in(&root.path.join(CACHE), RESERVED, false)?;
    }
    Ok(())
}

/// Read and verify a Titanium switch without creating any files.
pub fn preview_signed(
    target: &Path,
    donor: Option<&Path>,
    data: &Release,
    profile: &str,
    extras: &[String],
    control: &Control<'_>,
) -> Result<Plan> {
    data.recheck(control)?;
    let (mut plan, archives) =
        preview_profile(target, donor, data.manifest(), profile, extras, control)?;
    plan.selection = Some(Box::new(Selection {
        data: data.clone(),
        profile: profile.to_owned(),
        archives,
    }));
    Ok(plan)
}

fn preview_profile(
    target: &Path,
    donor: Option<&Path>,
    bytes: &[u8],
    profile: &str,
    extras: &[String],
    control: &Control<'_>,
) -> Result<(Plan, Vec<Archive>)> {
    let root = Root::open(target)?;
    ensure!(
        detect(&root, bytes, control)? == profile,
        "Select the graphics profile that matches this installation"
    );
    check_cache(&root)?;
    let changes = manifest::texture_changes(bytes, profile, extras)?;
    ensure!(!changes.is_empty(), "Missing graphics profile");
    let plan = preview(target, donor, &changes, control)?;
    let switching = plan
        .switches
        .iter()
        .map(|s| s.stock.path.as_str())
        .collect::<HashSet<_>>();
    let mut selected_pack = None;
    let mut archives = Vec::with_capacity(changes.len() + PROTECTED.len());
    for change in changes {
        let path = change.original.path.as_str();
        ensure!(
            path.is_ascii()
                && path == path.to_ascii_lowercase()
                && path.ends_with(".s3d")
                && !path.contains('/'),
            "Expected a canonical graphics archive path"
        );
        ensure!(
            !PROTECTED.contains(&path),
            "A graphics pack overlaps server files"
        );
        single_link(&plan.target.path.join(path))?;
        if change.desired != change.original {
            let id = change.desired.graphics_pack_id();
            ensure!(
                change.desired.component == format!("legacy-{id}")
                    && selected_pack.get_or_insert_with(|| id.to_owned()) == id,
                "Conflicting graphics replacements"
            );
            // An already active replacement must still be reversible.
            if !switching.contains(path) {
                verify_backup(&plan.target, &change.original, control)?;
            }
        }
        archives.push(Archive {
            stock: change.original,
            desired: change.desired,
        });
    }
    for stock in protected_entries(bytes, profile)? {
        archives.push(Archive {
            desired: stock.clone(),
            stock,
        });
    }
    Ok((plan, archives))
}

fn verify_backup(target: &Root, stock: &Entry, control: &Control<'_>) -> Result<()> {
    let backup = cache_file(stock, stock);
    verify(target, &backup, control).context("Missing or changed original graphics backup")?;
    single_link(&target.path.join(backup.path))
}

fn verify_files(
    target: &Root,
    archives: &[Archive],
    offset: usize,
    control: &Control<'_>,
) -> Result<()> {
    let names = names_in(&target.path, &[CACHE], true)?;
    let original = target.path.join(CACHE).join("original");
    let backups = if names_in(&target.path.join(CACHE), RESERVED, false)?.contains("original") {
        super::super::check_dir(&original)?;
        names_in(&original, &[], true)?
    } else {
        HashSet::new()
    };
    for (i, archive) in archives.iter().enumerate() {
        check_cancel(control)?;
        let path = &archive.stock.path;
        ensure!(names.contains(path), "Missing active archive {path}");
        verify(target, &archive.desired, control)?;
        single_link(&target.path.join(path))?;
        if archive.stock != archive.desired || backups.contains(path) {
            verify_backup(target, &archive.stock, control)?;
        }
        (control.progress)(offset + i + 1, offset + archives.len());
    }
    check_cancel(control)
}

impl Selection {
    pub(super) fn archive_count(&self) -> usize {
        self.archives.len()
    }

    pub(super) fn preflight(&self, target: &Root, control: &Control<'_>) -> Result<()> {
        self.data.recheck(control)?;
        ensure!(
            detect(target, self.data.manifest(), control)? == self.profile,
            "Installed graphics profile changed since preview"
        );
        Ok(())
    }

    pub(super) fn verify(&self, plan: &Plan, control: &Control<'_>) -> Result<()> {
        verify_files(&plan.target, &self.archives, plan.switches.len(), control)?;
        single_link(&plan.target.path.join(CACHE).join("switch.lock"))?;
        self.data.recheck(control)?;
        check_receipt(&plan.target, &self.profile)
    }
}
