//! Preview and apply verified additions from an explicitly chosen donor.
//!
//! Call [preview] again after interruption. Files already published are checked
//! like any other installed file. Existing files are never overwritten or
//! deleted, even during recovery. A killed process may leave a reserved
//! .eq-launcher-*.part file. Never trust or automatically delete such files.
//!
//! Use trusted, quiescent local target directories. Path checks reject links
//! and ordinary concurrent changes, but cannot sandbox a hostile process
//! racing to rename parent directories during filesystem operations.
//!
//! Resolve the desired profile and extras with [crate::manifest::resolve].
//! Supply the resulting [Selection] and an explicit local directory or
//! mounted share to [preview]. The donor's own inventory has no authority.
//! Show the additions, unresolved items and disk budget before asking for
//! approval. A new selection or a reconnected share needs a new preview.

use crate::{
    Control, Entry, Finding, Selection, State, allow::Rules, hash_file, manifest::validate_path,
};
use anyhow::{Context, Result, ensure};
use same_file::Handle;
use std::{
    collections::HashSet,
    fs::{self, File, Metadata},
    io::{ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
};

pub mod graphics;
pub mod torrent;

#[cfg(test)]
mod tests;

/// A directory's canonical path and identity at the time of preview.
#[derive(Clone, Debug)]
pub(crate) struct Root {
    pub(crate) path: PathBuf,
    identity: Arc<Handle>,
}

impl Root {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        ensure!(!path.as_os_str().is_empty(), "choose a directory");
        let path = std::path::absolute(path)?;
        check_dir(&path)?;
        let path = path.canonicalize()?;
        Ok(Self {
            identity: Arc::new(Handle::from_path(&path)?),
            path,
        })
    }

    pub(crate) fn check(&self) -> Result<()> {
        check_dir(&self.path)?;
        ensure!(
            *self.identity == Handle::from_path(&self.path)?,
            "installation directory changed since preview"
        );
        Ok(())
    }

    /// Compare directory identities, including aliases through a parent,
    /// mapped drive or alternate casing.
    fn contains(&self, other: &Self) -> Result<bool> {
        for ancestor in other.path.ancestors() {
            if *self.identity == Handle::from_path(ancestor)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Return the size of an existing regular file. Check each component
    /// before descending, including dangling links. Paths are validated at
    /// preview and cannot be changed through the public API.
    pub(crate) fn size(&self, entry: &Entry, create_parents: bool) -> Result<Option<u64>> {
        let mut path = self.path.clone();
        let mut parts = entry.path.split('/').peekable();
        while let Some(part) = parts.next() {
            path.push(part);
            let leaf = parts.peek().is_none();
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    if !create_parents || leaf {
                        return Ok(None);
                    }
                    fs::create_dir(&path)?;
                    fs::symlink_metadata(&path)?
                }
                Err(error) => return Err(error.into()),
            };
            ensure!(!linked(&meta), "link or reparse point refused");
            if leaf {
                ensure!(meta.is_file(), "expected a regular file");
                return Ok(Some(meta.len()));
            }
            ensure!(meta.is_dir(), "expected a directory");
        }
        anyhow::bail!("empty path")
    }
}

fn check_dir(path: &Path) -> Result<()> {
    for parent in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        ensure!(
            !parent
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(".git")),
            "repository metadata directories are protected"
        );
        let meta = fs::symlink_metadata(parent)?;
        ensure!(
            meta.is_dir() && !linked(&meta),
            "expected a directory without links or reparse points"
        );
    }
    Ok(())
}

#[cfg(windows)]
fn linked(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn linked(meta: &Metadata) -> bool {
    meta.is_symlink()
}

fn check_cancel(control: &Control<'_>) -> Result<()> {
    ensure!(!control.cancel.load(Ordering::Relaxed), "cancelled");
    Ok(())
}

// A bind mount need not change st_dev. On Linux compare mount identities
// of opened directories, including the root handle retained from preview.
// Missing or unreadable mount IDs must not authorize a write.
#[cfg(any(target_os = "linux", test))]
fn parse_mount_id(info: &str) -> Result<u64> {
    let id = info
        .lines()
        .find_map(|line| line.strip_prefix("mnt_id:"))
        .context("missing Linux mount ID")?;
    id.trim().parse().context("invalid Linux mount ID")
}

#[cfg(any(target_os = "linux", test))]
fn check_mounts_with(
    target: &Root,
    entry: &Entry,
    mut identify: impl FnMut(&Handle) -> Result<u64>,
) -> Result<()> {
    let expected = identify(&target.identity)?;
    let mut path = target.path.clone();
    let mut parts = entry.path.split('/');
    parts.next_back(); // Only directories can receive new files.
    for part in std::iter::once("").chain(parts) {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta) => ensure!(
                meta.is_dir() && !linked(&meta),
                "unsafe destination directory"
            ),
            Err(e) if e.kind() == ErrorKind::NotFound && !part.is_empty() => break,
            Err(e) => return Err(e.into()),
        }
        ensure!(
            identify(&Handle::from_path(&path)?)? == expected,
            "installation path crosses a mount boundary"
        );
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn check_mounts(target: &Root, entry: &Entry) -> Result<()> {
    use std::os::fd::AsRawFd;
    check_mounts_with(target, entry, |handle| {
        let fd = handle.as_file().as_raw_fd();
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{fd}"))
            .context("cannot verify Linux mount identity")?;
        parse_mount_id(&info)
    })
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn check_mounts(_: &Root, _: &Entry) -> Result<()> {
    Ok(())
}

/// Immutable, process-local result of a preview, bound to both directories.
#[derive(Clone, Debug)]
pub struct Plan {
    target: Root,
    donor: Root,
    additions: Vec<Entry>,
    bytes: u64,
    unresolved: Vec<String>,
    space_error: Option<String>,
    budgets: Vec<crate::space::VolumeBudget>,
}

impl Plan {
    /// Per-volume peak space, measured during preview.
    pub fn budgets(&self) -> &[crate::space::VolumeBudget] {
        &self.budgets
    }

    /// A failed preflight keeps the preview readable but prevents approval.
    pub fn space_error(&self) -> Option<&str> {
        self.space_error.as_deref()
    }

    /// Missing files with a verified donor.
    pub fn additions(&self) -> &[Entry] {
        &self.additions
    }

    /// Content bytes to add, excluding filesystem overhead.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Human-readable reasons a selected path could not be repaired.
    pub fn unresolved(&self) -> &[String] {
        &self.unresolved
    }
}

fn protected(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    // A donor can have valid game assets and still be configured for a
    // different login service or player. These are not portable assets,
    // even if a local inventory happens to list their exact checksums.
    if crate::scan::local_setting(&path)
        || matches!(
            path.as_str(),
            "eqlog.txt"
                | "settings.xml"
                | "settings.dat"
                | "credentials.xml"
                | "credentials.dat"
                | "accounts.xml"
                | "accounts.dat"
        )
        || (path.starts_with("eqlog_") && path.ends_with(".txt"))
    {
        return true;
    }
    if path
        .split('/')
        .any(|name| name.starts_with('.') || matches!(name, "logs" | "screenshots" | "userdata"))
    {
        return true;
    }
    // Only recognized data assets are eligible for unsigned local repair.
    // Installing executable programs is outside this provider's authority.
    !matches!(
        Path::new(&path).extension().and_then(|ext| ext.to_str()),
        Some(
            "s3d"
                | "eqg"
                | "wld"
                | "dat"
                | "txt"
                | "xml"
                | "dds"
                | "tga"
                | "bmp"
                | "png"
                | "jpg"
                | "wav"
                | "mp3"
                | "xmi"
                | "eff"
                | "lit"
                | "zon"
                | "ter"
                | "mod"
                | "lay"
                | "emt"
        )
    )
}

enum Action {
    Add,
    Keep,
    Skip(&'static str),
}

// An Add here means the target is eligible. Each provider must still check
// the source, mount boundaries and storage before proposing an addition.
fn target_action(
    target: &Root,
    entry: &Entry,
    control: &Control<'_>,
    rules: Option<&Rules>,
) -> Action {
    if crate::scan::local_setting(&entry.path) {
        return Action::Keep;
    }
    // Report only manifest-relative paths. OS errors may expose private paths.
    let installed = match target.size(entry, false) {
        Ok(size) => size,
        Err(e) if e.is::<std::io::Error>() => {
            return Action::Skip("installation path is unreadable");
        }
        Err(_) => {
            return Action::Skip("installation path contains a link or conflicting file type");
        }
    };
    if let Some(size) = installed {
        const SIZE: &str = "installed size differs, file preserved";
        if size != entry.size && rules.is_none() {
            return Action::Skip(SIZE);
        }
        let Ok(actual) = crate::fingerprint(&target.path.join(&entry.path), control) else {
            return Action::Skip("installed file is unreadable, file preserved");
        };
        if actual.size == entry.size && actual.sha256 == entry.sha256 {
            return Action::Keep;
        }
        let (state, reason) = if actual.size == entry.size {
            (
                State::HashMismatch,
                "installed SHA-256 differs, file preserved",
            )
        } else {
            (State::SizeMismatch, SIZE)
        };
        if rules.is_some_and(|r| {
            r.allows(&Finding {
                path: entry.path.clone(),
                state,
                actual: Some(actual),
            })
        }) {
            return Action::Keep;
        }
        return Action::Skip(reason);
    }
    if protected(&entry.path) {
        return Action::Skip("missing, protected path or unsupported file type");
    }
    Action::Add
}

fn decide(plan: &Plan, entry: &Entry, control: &Control<'_>, rules: Option<&Rules>) -> Action {
    match target_action(&plan.target, entry, control, rules) {
        Action::Add => {}
        other => return other,
    }
    let size = match plan.donor.size(entry, false) {
        Ok(Some(size)) => size,
        Ok(None) => return Action::Skip("missing from both installation and source"),
        Err(e) if e.is::<std::io::Error>() => {
            return Action::Skip("missing, source path is unreadable");
        }
        Err(_) => {
            return Action::Skip("missing, source path contains a link or conflicting file type");
        }
    };
    if check_mounts(&plan.target, entry).is_err() {
        return Action::Skip("missing, mount boundary or unverified destination");
    }
    if size != entry.size {
        return Action::Skip("missing, source size differs");
    }
    match crate::fingerprint(&plan.donor.path.join(&entry.path), control) {
        Err(_) => Action::Skip("missing, source file is unreadable"),
        Ok(actual) if actual.size != entry.size => Action::Skip("missing, source size differs"),
        Ok(actual) if actual.sha256 != entry.sha256 => {
            Action::Skip("missing, source SHA-256 differs")
        }
        Ok(_) => Action::Add,
    }
}

/// Inspect two existing directories without writing. An empty target is valid.
/// Only selected manifest files can be considered, never an entire directory.
pub fn preview(
    target: &Path,
    donor: &Path,
    selected: &Selection,
    control: &Control<'_>,
) -> Result<Plan> {
    preview_with_exceptions(target, donor, selected, control, None)
}

/// Suppress only explicitly allowed target differences. Never accept
/// exceptions when checking donors or verifying staged bytes.
pub fn preview_with_exceptions(
    target: &Path,
    donor: &Path,
    selected: &Selection,
    control: &Control<'_>,
    config: Option<&Path>,
) -> Result<Plan> {
    check_cancel(control)?;
    ensure!(
        !selected.revision.trim().is_empty()
            && !selected.generation.trim().is_empty()
            && !selected.files.is_empty(),
        "incomplete selection"
    );
    let target = Root::open(target).context("cannot open target")?;
    let rules = config.and_then(|p| Rules::load(p, &target.path, selected).ok());
    let donor = Root::open(donor).context("cannot open donor")?;
    ensure!(
        !target.contains(&donor)? && !donor.contains(&target)?,
        "target and donor overlap"
    );
    let mut plan = Plan {
        target,
        donor,
        additions: vec![],
        bytes: 0,
        unresolved: vec![],
        space_error: None,
        budgets: Vec::new(),
    };
    // A directly supplied selection must not authorize an excluded path,
    // including through an alternate spelling on a case-insensitive share.
    let mut paths = HashSet::new();
    for excluded in &selected.excluded {
        check_cancel(control)?;
        validate_path(excluded)?;
        paths.insert(excluded.to_ascii_lowercase());
    }
    for (i, entry) in selected.files.iter().enumerate() {
        check_cancel(control)?;
        validate_path(&entry.path)?;
        ensure!(
            paths.insert(entry.path.to_ascii_lowercase()),
            "duplicate or excluded selection path"
        );
        let decision = decide(&plan, entry, control, rules.as_ref());
        check_cancel(control)?;
        match decision {
            Action::Add => {
                plan.bytes = plan
                    .bytes
                    .checked_add(entry.size)
                    .context("plan size overflow")?;
                plan.additions.push(entry.clone());
            }
            Action::Keep => (),
            Action::Skip(why) => plan.unresolved.push(format!("{}: {why}", entry.path)),
        }
        (control.progress)(i + 1, selected.files.len());
    }
    check_cancel(control)?;
    plan.donor
        .check()
        .context("source folder unavailable or changed during preview")?;
    plan.target.check()?;
    match crate::space::check_additions(&plan.target.path, &plan.additions) {
        Ok(budgets) => plan.budgets = budgets,
        Err(error) => plan.space_error = Some(format!("{error:#}")),
    }
    Ok(plan)
}

/// Bound reads to the expected file length and check cancellation within
/// large files. The source may have changed since preview.
fn copy_exact(
    mut input: impl Read,
    mut output: impl Write,
    mut left: u64,
    control: &Control<'_>,
) -> Result<()> {
    let mut buffer = vec![0; 128 * 1024];
    while left != 0 {
        check_cancel(control)?;
        let amount = left.min(buffer.len() as u64) as usize;
        input.read_exact(&mut buffer[..amount])?;
        output.write_all(&buffer[..amount])?;
        left -= amount as u64;
    }
    ensure!(input.read(&mut buffer[..1])? == 0, "source file grew");
    Ok(())
}

fn install(plan: &Plan, entry: &Entry, control: &Control<'_>) -> Result<()> {
    check_cancel(control)?;
    plan.donor
        .check()
        .context("source folder unavailable or changed since preview")?;
    plan.target.check()?;
    // A second process may have consumed space since the full preflight.
    crate::space::check_additions(&plan.target.path, std::slice::from_ref(entry))?;
    ensure!(
        plan.donor.size(entry, false)? == Some(entry.size),
        "donor changed since preview"
    );
    let input = File::open(plan.donor.path.join(&entry.path))?;
    check_mounts(&plan.target, entry)?;
    ensure!(
        plan.target.size(entry, true)?.is_none(),
        "target changed since preview"
    );

    let destination = plan.target.path.join(&entry.path);
    let mut staged = tempfile::Builder::new()
        .prefix(".eq-launcher-")
        .suffix(".part")
        .tempfile_in(destination.parent().context("missing parent")?)?;
    copy_exact(input, &mut staged, entry.size, control)?;
    staged.as_file().sync_all()?;
    ensure!(
        hash_file(staged.path(), control)? == entry.sha256,
        "staged checksum mismatch"
    );
    plan.target.check()?;
    check_mounts(&plan.target, entry)?;
    ensure!(
        plan.target.size(entry, false)?.is_none(),
        "target changed during staging"
    );
    check_cancel(control)?;
    // Never replace a concurrent writer, even if it arrived after the check.
    staged.persist_noclobber(destination).map_err(|e| e.error)?;
    Ok(())
}

/// Apply an explicitly approved plan. Each file is committed independently.
/// On error or cancellation previously verified additions remain in place.
/// Preview again before retrying and run the scanner for a full post-check.
pub fn apply(plan: &Plan, control: &Control<'_>) -> Result<usize> {
    check_cancel(control)?;
    if let Some(error) = plan.space_error() {
        anyhow::bail!("{error}. Preview again after freeing space.");
    }
    plan.target.check()?;
    for entry in &plan.additions {
        check_cancel(control)?;
        check_mounts(&plan.target, entry)?;
    }
    crate::space::check_additions(&plan.target.path, &plan.additions)?;
    for (i, entry) in plan.additions.iter().enumerate() {
        install(plan, entry, control)
            .with_context(|| format!("could not install {}", entry.path))?;
        (control.progress)(i + 1, plan.additions.len());
    }
    Ok(plan.additions.len())
}
