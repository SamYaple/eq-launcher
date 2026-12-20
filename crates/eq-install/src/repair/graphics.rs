//! Reversible, explicitly approved texture changes for the original client.
//! As in donor repair, use trusted local directories with the game closed.
//! Verified pack files and stock backups survive failed runs, so stock can be restored without a donor.
use super::{Root, check_cancel, check_mounts, copy_exact, protected, validate_path};
use crate::{Control, Entry, Kind, fingerprint, manifest::TextureChange, packs, space};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    path::Path,
    sync::atomic::AtomicBool,
};
use tempfile::TempPath;

#[cfg(test)]
mod tests;

const CACHE: &str = ".eq-launcher-graphics";

#[derive(Clone, Debug)]
enum Source {
    Cached,
    Active(Entry),
    Donor(Entry),
}

#[derive(Clone, Debug)]
struct CacheItem {
    file: Entry,
    source: Source,
}

#[derive(Clone, Debug)]
struct Switch {
    stock: Entry,
    before: Entry,
    after: Entry,
}

/// An immutable preview. Approval applies to these exact files and sources.
#[derive(Clone, Debug)]
pub struct Plan {
    target: Root,
    donor: Option<Root>,
    cache: BTreeMap<String, CacheItem>,
    switches: Vec<Switch>,
    changes: Vec<String>,
    budgets: Vec<space::VolumeBudget>,
}

impl Plan {
    pub fn changes(&self) -> &[String] {
        &self.changes
    }

    pub fn budgets(&self) -> &[space::VolumeBudget] {
        &self.budgets
    }

    pub fn target(&self) -> &Path {
        &self.target.path
    }

    fn budget(&self) -> Result<Vec<space::VolumeBudget>> {
        self.remaining_budget(true)
    }

    fn remaining_budget(&self, include_cache: bool) -> Result<Vec<space::VolumeBudget>> {
        if self.switches.is_empty() {
            return Ok(Vec::new());
        }
        let allocation = |bytes| space::Allocation {
            directory: self.target.path.clone(),
            bytes,
            present: 0,
        };
        let mut costs = space::Plan::default();
        let mut dirs = HashSet::new();
        // Directory and lock, one copy of each new file, plus complete
        // replacement and rollback files while the installed bytes remain.
        costs.scratch.extend([allocation(0), allocation(0)]);
        for item in self.cache.values() {
            if include_cache && !matches!(item.source, Source::Cached) {
                costs.backups.push(allocation(item.file.size));
                for (i, _) in item.file.path.match_indices('/') {
                    dirs.insert(&item.file.path[..i]);
                }
            }
        }
        for change in &self.switches {
            costs.additions.push(allocation(change.after.size));
            costs.scratch.push(allocation(change.before.size));
        }
        costs.scratch.extend(dirs.iter().map(|_| allocation(0)));
        space::check(&costs)
    }
}

fn cache_file(entry: &Entry, stock: &Entry) -> Entry {
    let path = if entry == stock {
        format!("{CACHE}/original/{}", entry.path)
    } else {
        format!("graphics/packs/{}/{}", entry.graphics_pack_id(), entry.path)
    };
    Entry {
        path,
        ..entry.clone()
    }
}

fn validate(change: &TextureChange) -> Result<()> {
    let path = &change.original.path;
    validate_path(path)?;
    let key = path.to_ascii_lowercase();
    ensure!(
        !protected(path)
            && !["graphics/", "maps/", "uifiles/"]
                .iter()
                .any(|p| key.starts_with(p))
            && matches!(
                key.rsplit_once('.'),
                Some((_, "bmp" | "dds" | "png" | "s3d"))
            ),
        "Expected an original-client texture at {path}"
    );
    for entry in std::iter::once(&change.original).chain(&change.variants) {
        ensure!(
            entry.path == *path
                && entry.kind == Kind::Required
                && entry.sha256.len() == 64
                && entry
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "Invalid graphics entry for {path}"
        );
    }
    for variant in &change.variants {
        packs::validate_pack_id(variant.graphics_pack_id())?;
    }
    ensure!(
        change.desired == change.original || change.variants.contains(&change.desired),
        "Unknown graphics selection for {path}"
    );
    Ok(())
}

fn size(root: &Root, entry: &Entry) -> Result<Option<u64>> {
    root.check()?;
    check_mounts(root, entry)?;
    root.size(entry, false)
}

fn verify_path(path: &Path, entry: &Entry, control: &Control<'_>) -> Result<()> {
    let actual = fingerprint(path, control)?;
    ensure!(
        actual.size == entry.size && actual.sha256 == entry.sha256,
        "Texture checksum mismatch for {}",
        entry.path
    );
    Ok(())
}

fn verify(root: &Root, entry: &Entry, control: &Control<'_>) -> Result<()> {
    ensure!(
        size(root, entry)? == Some(entry.size),
        "Missing or changed texture {}",
        entry.path
    );
    verify_path(&root.path.join(&entry.path), entry, control)
}

// An incorrect preferred asset is an error. Never silently fall through to a
// different donor path when a named pack file is present but fails verification.
fn donor_source(
    plan: &mut Plan,
    donor: Option<&Path>,
    desired: &Entry,
    control: &Control<'_>,
) -> Result<Entry> {
    if plan.donor.is_none() {
        let root =
            Root::open(donor.context("Install the graphics pack before switching textures")?)?;
        ensure!(
            !root.contains(&plan.target)? && !plan.target.contains(&root)?,
            "Target and donor overlap"
        );
        plan.donor = Some(root);
    }
    let root = plan.donor.as_ref().context("Missing graphics donor")?;
    let mut file = Entry {
        path: format!(
            "graphics/packs/{}/{}",
            desired.graphics_pack_id(),
            desired.path
        ),
        ..desired.clone()
    };
    if size(root, &file)?.is_none() {
        file.path.clone_from(&desired.path);
    }
    verify(root, &file, control).context("Cannot verify graphics donor")?;
    Ok(file)
}

fn preview_one(
    plan: &mut Plan,
    donor: Option<&Path>,
    change: &TextureChange,
    control: &Control<'_>,
) -> Result<()> {
    let stock = &change.original;
    let desired = &change.desired;
    let len = size(&plan.target, stock)?.context("Missing active texture")?;
    let known = || std::iter::once(stock).chain(&change.variants);
    ensure!(
        known().any(|entry| entry.size == len),
        "Custom texture preserved"
    );
    let current = fingerprint(&plan.target.path.join(&stock.path), control)?;
    let before = known()
        .find(|entry| entry.size == current.size && entry.sha256 == current.sha256)
        .context("Custom texture preserved")?;
    if before.sha256 == desired.sha256 {
        ensure!(before.size == desired.size, "Inconsistent texture size");
        return Ok(());
    }

    for entry in [stock, before, desired] {
        let file = cache_file(entry, stock);
        let key = file.path.to_ascii_lowercase();
        if let Some(existing) = plan.cache.get(&key) {
            ensure!(file == existing.file, "Conflicting graphics cache entries");
            continue;
        }
        let source = if size(&plan.target, &file)?.is_some() {
            verify(&plan.target, &file, control).context("Corrupt graphics backup or cache")?;
            Source::Cached
        } else if entry.sha256 == before.sha256 {
            Source::Active(before.clone())
        } else {
            ensure!(
                entry.sha256 != stock.sha256,
                "Missing verified stock backup"
            );
            Source::Donor(donor_source(plan, donor, desired, control)?)
        };
        plan.cache.insert(key, CacheItem { file, source });
    }
    let original_path = cache_file(stock, stock).path;
    let desired_path = cache_file(desired, stock).path;
    let backup = match plan.cache[&original_path.to_ascii_lowercase()].source {
        Source::Cached => "verified stock backup",
        _ => "save stock backup",
    };
    let source = match &plan.cache[&desired_path.to_ascii_lowercase()].source {
        Source::Cached => "verified cache".to_string(),
        Source::Active(entry) => format!("cache active {}", entry.path),
        Source::Donor(entry) => format!("cache donor {}", entry.path),
    };
    plan.changes.push(format!(
        "{} — {} → {} ({backup} at {original_path}, {source} at {desired_path})",
        stock.path, before.component, desired.component
    ));
    plan.switches.push(Switch {
        stock: stock.clone(),
        before: before.clone(),
        after: desired.clone(),
    });
    Ok(())
}

/// Read all referenced active, cached and donor textures without changing them.
pub fn preview(
    target: &Path,
    donor: Option<&Path>,
    files: &[TextureChange],
    control: &Control<'_>,
) -> Result<Plan> {
    check_cancel(control)?;
    let mut plan = Plan {
        target: Root::open(target)?,
        donor: None,
        cache: BTreeMap::new(),
        switches: vec![],
        changes: vec![],
        budgets: vec![],
    };
    let mut seen = HashSet::new();
    for (i, change) in files.iter().enumerate() {
        check_cancel(control)?;
        validate(change)?;
        ensure!(
            seen.insert(change.original.path.to_ascii_lowercase()),
            "Duplicate graphics path"
        );
        preview_one(&mut plan, donor, change, control).map_err(|error| {
            anyhow::anyhow!("Cannot switch {}: {error:#}", change.original.path)
        })?;
        (control.progress)(i + 1, files.len());
    }
    check_cancel(control)?;
    plan.budgets = plan.budget()?;
    Ok(plan)
}

// All temporary copies live beside the items on the verified target mount.
// Close handles after writing so large packs do not exhaust the file limit.
fn stage(plan: &Plan, root: &Root, source: &Entry, control: &Control<'_>) -> Result<TempPath> {
    check_cancel(control)?;
    ensure!(
        size(root, source)? == Some(source.size),
        "Source changed after preview"
    );
    let input = File::open(root.path.join(&source.path))?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".eq-launcher-")
        .suffix(".part")
        .tempfile_in(plan.target.path.join(CACHE))?;
    copy_exact(input, &mut tmp, source.size, control)?;
    tmp.as_file().sync_all()?;
    verify_path(tmp.path(), source, control)?;
    Ok(tmp.into_temp_path())
}

fn populate_cache(plan: &Plan, control: &Control<'_>) -> Result<()> {
    for item in plan.cache.values() {
        check_cancel(control)?;
        let (source, entry) = match &item.source {
            Source::Cached => {
                verify(&plan.target, &item.file, control)?;
                continue;
            }
            Source::Active(file) => (&plan.target, file),
            Source::Donor(file) => (plan.donor.as_ref().context("Missing graphics donor")?, file),
        };
        ensure!(
            size(&plan.target, &item.file)?.is_none(),
            "Cache changed after preview"
        );
        let staged = stage(plan, source, entry, control)?;
        ensure!(
            plan.target.size(&item.file, true)?.is_none(),
            "Cache changed since preview"
        );
        ensure!(
            size(&plan.target, &item.file)?.is_none(),
            "Cache changed while staging"
        );
        check_cancel(control)?;
        staged
            .persist_noclobber(plan.target.path.join(&item.file.path))
            .map_err(|e| e.error)?;
    }
    Ok(())
}

fn check_switch(plan: &Plan, switch: &Switch, control: &Control<'_>) -> Result<()> {
    verify(&plan.target, &switch.before, control)?;
    verify(
        &plan.target,
        &cache_file(&switch.stock, &switch.stock),
        control,
    )?;
    verify(
        &plan.target,
        &cache_file(&switch.after, &switch.stock),
        control,
    )
}

fn publish(
    plan: &Plan,
    tmp: TempPath,
    from: &Entry,
    to: &Entry,
    control: &Control<'_>,
) -> Result<()> {
    let target = &plan.target;
    // Reject an edit or redirection after staging, including during rollback.
    target.check()?;
    let reserved = Entry {
        path: format!("{CACHE}/switch.lock"),
        ..to.clone()
    };
    size(target, &reserved)?.context("Missing switch lock")?;
    let meta = std::fs::symlink_metadata(&tmp)?;
    ensure!(
        !super::linked(&meta) && meta.is_file(),
        "Unexpected staged texture"
    );
    verify_path(&tmp, to, control)?;
    verify(target, from, control)?;
    check_cancel(control)?;
    tmp.persist(target.path.join(&to.path))
        .map_err(|err| err.error)?;
    Ok(())
}

/// Apply the reviewed switch. Verified cache items remain available on retry.
/// Each publication is atomic. On error, attempt to restore every file already
/// switched unless it has since been edited by someone else.
pub fn apply(plan: &Plan, control: &Control<'_>) -> Result<usize> {
    check_cancel(control)?;
    if plan.switches.is_empty() {
        return Ok(0);
    }
    let target = &plan.target;
    target.check()?;
    crate::play::check_idle(&target.path)?;
    plan.budget()?;
    for switch in &plan.switches {
        verify(target, &switch.before, control)?;
    }
    // Serialize switches across launcher processes, including after a crash.
    let lock = Entry {
        path: format!("{CACHE}/switch.lock"),
        ..plan.switches[0].stock.clone()
    };
    check_mounts(target, &lock)?;
    target.size(&lock, true)?;
    check_mounts(target, &lock)?;
    let lock = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(target.path.join(&lock.path))?;
    lock.try_lock()
        .context("Another graphics switch is running")?;
    populate_cache(plan, control)?;
    plan.remaining_budget(false)?;
    let mut staged = Vec::with_capacity(plan.switches.len());
    for switch in &plan.switches {
        check_switch(plan, switch, control)?;
        let next = stage(
            plan,
            target,
            &cache_file(&switch.after, &switch.stock),
            control,
        )?;
        let undo = stage(
            plan,
            target,
            &cache_file(&switch.before, &switch.stock),
            control,
        )?;
        staged.push((switch, next, undo));
    }
    crate::play::check_idle(&target.path)?;
    let mut committed = Vec::with_capacity(staged.len());
    let result = (|| -> Result<()> {
        for (switch, next, undo) in staged {
            check_switch(plan, switch, control)?;
            publish(plan, next, &switch.before, &switch.after, control)?;
            committed.push((switch, undo));
            (control.progress)(committed.len(), plan.switches.len());
            check_cancel(control)?;
        }
        for item in plan.cache.values() {
            verify(target, &item.file, control)?;
        }
        for switch in &plan.switches {
            verify(target, &switch.after, control)?;
        }
        check_cancel(control)
    })();
    if let Err(error) = result {
        let rollback = Control {
            cancel: &AtomicBool::new(false),
            progress: &|_, _| {},
        };
        let mut failed = vec![];
        for (switch, undo) in committed.into_iter().rev() {
            if publish(plan, undo, &switch.after, &switch.before, &rollback).is_err() {
                failed.push(switch.before.path.as_str());
            }
        }
        if !failed.is_empty() {
            return Err(error.context(format!(
                "Rollback incomplete. Check {}. Verified backups retained in {CACHE}",
                failed.join(", ")
            )));
        }
        return Err(error);
    }
    Ok(committed.len())
}
