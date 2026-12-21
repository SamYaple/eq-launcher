//! The client uses this record to locate stock archives beneath a Titanium
//! override. It carries evidence only. Every launch recomputes the expected
//! bytes from the signed manifest and verifies the corresponding files.
use super::*;
use crate::{
    manifest,
    trust::{data::Release, sha256},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
};

const RECORD: &str = ".eq-launcher-graphics/active.json";
const LIMIT: u64 = 2 << 20;
#[cfg(test)]
mod tests;
// These archives distinguish the Titanium and server profiles even though
// neither pack is allowed to replace them. Include them on restore as well.
const PROTECTED: [&str; 3] = ["gequip.s3d", "global4_chr.s3d", "growthplane_chr.s3d"];

// Field order is part of the canonical encoding shared with MA Client.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Identity {
    sha256: String,
    size: u64,
}

impl From<&Entry> for Identity {
    fn from(file: &Entry) -> Self {
        Self {
            sha256: file.sha256.clone(),
            size: file.size,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    active: Identity,
    path: String,
    stock: Identity,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    files: Vec<Row>,
    manifest_sha256: String,
    profile: String,
    schema: u8,
    selected_pack: Option<String>,
}

impl Record {
    fn project(bytes: &[u8], profile: &str, changes: &[TextureChange]) -> Result<Self> {
        ensure!(!changes.is_empty(), "Missing graphics profile");
        let mut selected_pack = None;
        let mut files = Vec::with_capacity(changes.len() + PROTECTED.len());
        for change in changes {
            let path = &change.original.path;
            ensure!(
                !PROTECTED.contains(&path.as_str()),
                "A graphics pack overlaps server files"
            );
            if change.desired != change.original {
                let id = change.desired.graphics_pack_id();
                ensure!(
                    change.desired.component == format!("legacy-{id}")
                        && selected_pack.get_or_insert_with(|| id.to_owned()) == id,
                    "Conflicting graphics replacements"
                );
            }
            files.push(Row {
                path: path.clone(),
                stock: (&change.original).into(),
                active: (&change.desired).into(),
            });
        }
        for file in protected_entries(bytes, profile)? {
            files.push(Row {
                path: file.path.clone(),
                stock: (&file).into(),
                active: (&file).into(),
            });
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        for row in &files {
            validate_destination(&row.path)?;
            ensure!(
                row.path.is_ascii()
                    && row.path == row.path.to_ascii_lowercase()
                    && row.path.ends_with(".s3d")
                    && !row.path.contains('/'),
                "Expected a canonical graphics archive path"
            );
        }
        ensure!(
            files.windows(2).all(|w| w[0].path != w[1].path),
            "Duplicate graphics archive"
        );
        Ok(Self {
            files,
            manifest_sha256: sha256(bytes),
            profile: profile.to_owned(),
            schema: 1,
            selected_pack,
        })
    }

    fn encode(&self) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec(self)?;
        ensure!(bytes.len() as u64 <= LIMIT, "Graphics record too large");
        Ok(bytes)
    }

    fn verify_files(&self, target: &Root, offset: usize, control: &Control<'_>) -> Result<()> {
        let names = names_in(&target.path, &[CACHE], true)?;
        let original = target.path.join(CACHE).join("original");
        let backups = if names_in(&target.path.join(CACHE), RESERVED, false)?.contains("original") {
            super::super::check_dir(&original)?;
            names_in(&original, &[], true)?
        } else {
            HashSet::new()
        };
        for (i, row) in self.files.iter().enumerate() {
            check_cancel(control)?;
            ensure!(
                names.contains(&row.path),
                "Missing active archive {}",
                row.path
            );
            verify_identity(target, row.path.clone(), &row.active, control)?;
            if row.stock != row.active || backups.contains(&row.path) {
                verify_identity(
                    target,
                    format!("{CACHE}/original/{}", row.path),
                    &row.stock,
                    control,
                )?;
            }
            (control.progress)(offset + i + 1, offset + self.files.len());
        }
        check_cancel(control)
    }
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

/// Detect a stock or P99 installation by all protected graphics archives.
/// A receipt may veto the match but cannot supply any authorized bytes.
pub fn installed_profile(target: &Path, data: &Release, control: &Control<'_>) -> Result<String> {
    data.recheck(control)?;
    detect(&Root::open(target)?, data.manifest(), control)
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

fn verify_identity(
    target: &Root,
    path: String,
    id: &Identity,
    control: &Control<'_>,
) -> Result<()> {
    let file = Entry {
        size: id.size,
        sha256: id.sha256.clone(),
        ..journal::internal(&path)
    };
    size(target, &file)?.context("Missing graphics archive or backup")?;
    single_link(&target.path.join(path))?;
    verify(target, &file, control)
}

fn single_link(path: &Path) -> Result<()> {
    #[cfg(windows)]
    let links = winapi_util::file::information(&File::open(path)?)?.number_of_links();
    #[cfg(unix)]
    let links = std::os::unix::fs::MetadataExt::nlink(&fs::symlink_metadata(path)?);
    ensure!(links == 1, "Refusing a hard-linked graphics file");
    Ok(())
}

const RESERVED: &[&str] = &["original", "switch.lock", "switch.json", "active.json"];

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

/// A missing record or lock never makes a managed installation independent.
pub fn managed(target: &Path) -> Result<bool> {
    has_cache(&Root::open(target)?)
}

fn has_cache(root: &Root) -> Result<bool> {
    root.check()?;
    if !names_in(&root.path, &[CACHE], false)?.contains(CACHE) {
        return Ok(false);
    }
    super::super::check_dir(&root.path.join(CACHE))?;
    check_mounts(root, &journal::internal(RECORD))?;
    names_in(&root.path.join(CACHE), RESERVED, false)?;
    Ok(true)
}

fn read_record(root: &Root) -> Result<Option<Vec<u8>>> {
    let Some(len) = size(root, &journal::internal(RECORD))? else {
        return Ok(None);
    };
    ensure!(len <= LIMIT, "Graphics record too large");
    let path = root.path.join(RECORD);
    single_link(&path)?;
    let mut bytes = Vec::new();
    File::open(path)?.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == len, "Graphics record changed");
    let record: Record = serde_json::from_slice(&bytes).context("Invalid graphics record")?;
    ensure!(
        record.schema == 1 && record.encode()? == bytes,
        "Unknown graphics record format"
    );
    Ok(Some(bytes))
}

/// Keep the returned shared lock alive through spawn. The client must
/// reacquire the lock, check the digest and keep it for its own lifetime.
pub fn verified_guard(
    target: &Path,
    data: &Release,
    profile: &str,
    control: &Control<'_>,
) -> Result<Option<(File, String)>> {
    let root = Root::open(target)?;
    if !has_cache(&root)? {
        return Ok(None);
    }
    data.recheck(control)?;
    let guard = launch_guard(&root.path)?.context("Missing graphics switch lock")?;
    let digest = validate_handoff(&root, data.manifest(), profile, control)?;
    data.recheck(control)?;
    Ok(Some((guard, digest)))
}

fn validate_handoff(
    root: &Root,
    manifest: &[u8],
    profile: &str,
    control: &Control<'_>,
) -> Result<String> {
    let lock = root.path.join(CACHE).join("switch.lock");
    single_link(&lock)?;
    check_receipt(root, profile)?;
    let raw = read_record(root)?
        .context("Review and apply the Titanium graphics selection before launching MA Client.")?;
    let selected = serde_json::from_slice::<Record>(&raw)?.selected_pack;
    let mut extras = Vec::new();
    if let Some(id) = selected {
        packs::validate_pack_id(&id)?;
        extras.push(format!("legacy-{id}"));
    }
    let changes = manifest::texture_changes(manifest, profile, &extras)?;
    let expected = Record::project(manifest, profile, &changes)?;
    ensure!(
        expected.encode()? == raw,
        "The graphics record does not match this profile and file list. Review the Titanium graphics selection."
    );
    expected.verify_files(root, 0, control)?;
    Journal::check(root, None)?;
    ensure!(
        read_record(root)?.as_ref() == Some(&raw),
        "Graphics record changed during launch"
    );
    Ok(sha256(&raw))
}

/// Bind the exact signed selection to a reviewed switch. No-op previews
/// leave independent installations untouched.
pub fn preview_signed(
    target: &Path,
    donor: Option<&Path>,
    data: &Release,
    profile: &str,
    extras: &[String],
    control: &Control<'_>,
) -> Result<Plan> {
    ensure!(
        installed_profile(target, data, control)? == profile,
        "Select the graphics profile that matches this installation"
    );
    let changes = manifest::texture_changes(data.manifest(), profile, extras)?;
    let mut plan = preview(target, donor, &changes, control)?;
    let record = Record::project(data.manifest(), profile, &changes)?;
    if !has_cache(&plan.target)? && plan.changes.is_empty() {
        ensure!(
            record.selected_pack.is_none(),
            "Cannot activate replacement textures without verified originals"
        );
        return Ok(plan);
    }
    let switching = plan
        .switches
        .iter()
        .map(|s| &s.stock.path)
        .collect::<HashSet<_>>();
    for row in &record.files {
        single_link(&plan.target.path.join(&row.path))?;
        if row.stock != row.active && !switching.contains(&row.path) {
            verify_identity(
                &plan.target,
                format!("{CACHE}/original/{}", row.path),
                &row.stock,
                control,
            )?;
        }
    }
    let before = read_record(&plan.target)?;
    let encoded = record.encode()?;
    if plan.changes.is_empty()
        && let Some(description) = metadata_change(&plan.target, before.as_deref(), &encoded)?
    {
        plan.changes.push(description.into());
    }
    plan.handoff = Some(Box::new(Publication {
        data: data.clone(),
        record,
        encoded,
        before,
    }));
    plan.budgets = plan.budget()?;
    Ok(plan)
}

// Without the lock the client cannot use even a byte-for-byte current record.
// Applying this approved metadata-only plan creates and locks switch.lock,
// then rechecks the profile, record and archives under the exclusive lock.
fn metadata_change(
    root: &Root,
    before: Option<&[u8]>,
    encoded: &[u8],
) -> Result<Option<&'static str>> {
    let lock = journal::internal(".eq-launcher-graphics/switch.lock");
    let missing = size(root, &lock)?.is_none();
    if !missing {
        single_link(&root.path.join(lock.path))?;
    }
    Ok(match (before != Some(encoded), missing) {
        (false, false) => None,
        (true, false) => Some("Update the verified graphics record for MA Client"),
        (false, true) => Some("Restore the graphics switch lock for MA Client"),
        (true, true) => {
            Some("Update the graphics record and restore the switch lock for MA Client")
        }
    })
}

#[derive(Clone, Debug)]
pub(super) struct Publication {
    data: Release,
    record: Record,
    encoded: Vec<u8>,
    before: Option<Vec<u8>>,
}

pub(super) fn check_preview(plan: &Plan, control: &Control<'_>) -> Result<()> {
    let root = &plan.target;
    single_link(&root.path.join(CACHE).join("switch.lock"))?;
    let actual = read_record(root)?;
    if let Some(p) = &plan.handoff {
        p.data.recheck(control)?;
        check_receipt(root, &p.record.profile)?;
        ensure!(
            actual == p.before,
            "Graphics record changed. Preview again."
        );
    } else {
        ensure!(
            actual.is_none(),
            "Use the signed graphics selection for this installation"
        );
    }
    Ok(())
}

impl Publication {
    pub(super) fn row_count(&self) -> usize {
        self.record.files.len()
    }

    pub(super) fn preflight(&self, target: &Root, control: &Control<'_>) -> Result<()> {
        ensure!(
            detect(target, self.data.manifest(), control)? == self.record.profile,
            "Installed graphics profile changed since preview"
        );
        Ok(())
    }

    pub(super) fn verify(&self, plan: &Plan, control: &Control<'_>) -> Result<()> {
        self.record
            .verify_files(&plan.target, plan.switches.len(), control)?;
        check_preview(plan, control)
    }

    pub(super) fn needs_write(&self) -> bool {
        self.before.as_ref() != Some(&self.encoded)
    }

    pub(super) fn bytes(&self) -> u64 {
        self.encoded.len() as u64
    }

    pub(super) fn publish(
        &self,
        plan: &Plan,
        journal: Option<&Journal>,
        control: &Control<'_>,
    ) -> Result<()> {
        let root = &plan.target;
        check_preview(plan, control)?;
        if self.needs_write() {
            persist(root, &self.encoded, self.before.as_ref(), journal)?;
        }
        Ok(())
    }
}

fn persist(
    root: &Root,
    bytes: &[u8],
    before: Option<&Vec<u8>>,
    journal: Option<&Journal>,
) -> Result<()> {
    let cache = root.path.join(CACHE);
    let mut tmp = tempfile::NamedTempFile::new_in(&cache)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    Journal::check(root, journal)?;
    ensure!(
        read_record(root)?.as_ref() == before,
        "Graphics record changed during publication"
    );
    let path = root.path.join(RECORD);
    if before.is_none() {
        tmp.persist_noclobber(path)?;
    } else {
        tmp.persist(path)?;
    }
    sync_dir(&cache)?;
    sync_dir(&root.path)
}
