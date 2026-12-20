//! Read-only space preflight. Check the complete plan before starting a
//! download. No space is reserved. Check again before each writing stage
//! with a fresh plan containing only the work still to do.
//!
//! Free bytes already reflect existing files. Omit completed allocations,
//! including a ZIP already downloaded, whether retained or removed. Do not
//! subtract their sizes from the budget or add their sizes to measured free
//! space. If resuming a file, set `present` to the reusable allocated bytes.
//! Count replacement staging, backups and scratch that still have to be
//! written, even when the destination file already exists.

use crate::{Entry, manifest::validate_path};
use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[cfg(test)]
mod tests;

/// Per writing volume, in addition to allocation-unit rounding.
pub const MARGIN: u64 = 64 * 1024 * 1024;

/// One file or a bounded temporary allocation. Use a known upper bound,
/// never a guess or zero as a placeholder for an unknown size. A zero-byte
/// allocation means a new, empty file and reserves one allocation unit.
#[derive(Clone, Debug)]
pub struct Allocation {
    /// Existing directory on the actual destination filesystem.
    pub directory: PathBuf,
    /// Total bytes including any resumable prefix.
    pub bytes: u64,
    /// Validated bytes already allocated in place. Do not count sparse
    /// holes or a source file that must be copied into a new allocation.
    pub present: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub zip: Vec<Allocation>,
    pub isos: Vec<Allocation>,
    pub cabinets: Vec<Allocation>,
    /// Includes files staged beside their destination then renamed in place.
    /// If publishing duplicates the staged bytes, budget the extra copy too.
    pub additions: Vec<Allocation>,
    pub backups: Vec<Allocation>,
    /// Peak bounded workspace assumed to coexist with every stage.
    pub scratch: Vec<Allocation>,
    /// Set only if ZIP deletion after ISO verification is mandatory before
    /// cabinet staging. Recheck measured free space if cleanup fails.
    pub remove_zip_after_verification: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Download,
    ExtractIsos,
    StageCabinets,
    Install,
}

impl Stage {
    fn action(self) -> &'static str {
        match self {
            Self::Download => "downloading",
            Self::ExtractIsos => "extracting ISO images",
            Self::StageCabinets => "staging cabinet files",
            Self::Install => "installing files",
        }
    }
}

#[derive(Clone, Debug)]
pub struct VolumeBudget {
    /// Representative directory. Several aliases can share this budget.
    pub directory: PathBuf,
    /// Peak additional allocation, including the safety margin.
    pub required: u64,
    pub available: u64,
    pub stage: Stage,
}

#[derive(Clone, Copy)]
struct Volume {
    id: Option<u64>,
    available: u64,
    unit: u64,
}

#[cfg(windows)]
fn volume_id(directory: &Path) -> Option<u64> {
    let handle = winapi_util::Handle::from_path_any(directory).ok()?;
    let serial = winapi_util::file::information(&handle)
        .ok()?
        .volume_serial_number();
    (serial != 0).then_some(serial)
}

#[cfg(unix)]
fn volume_id(directory: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(fs::metadata(directory).ok()?.dev())
}

fn check_directory(meta: &fs::Metadata) -> Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        ensure!(
            meta.file_attributes() & REPARSE_POINT == 0,
            "Refusing a linked or redirected directory"
        );
    }
    ensure!(
        meta.is_dir() && !meta.is_symlink(),
        "Expected an existing directory without links"
    );
    Ok(())
}

/// Check each ancestor without following links, then return an absolute path.
pub fn existing_directory(directory: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(directory)?;
    for ancestor in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        check_directory(&fs::symlink_metadata(ancestor)?)?;
    }
    Ok(path)
}

fn probe(directory: &Path) -> Result<Volume> {
    let directory = &existing_directory(directory)?;
    let available = fs2::available_space(directory).context("available space is unknown")?;
    let unit = fs2::allocation_granularity(directory).context("allocation size is unknown")?;
    Ok(Volume {
        id: volume_id(directory),
        available,
        unit,
    })
}

#[derive(Default)]
struct Costs {
    zip: u64,
    isos: u64,
    cabinets: u64,
    destination: u64,
    scratch: u64,
}

fn add(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b)
        .context("space requirement overflows u64 bytes")
}

impl Costs {
    fn peak(&self, remove_zip: bool) -> Result<(Stage, u64)> {
        use Stage::*;
        let download = add(self.scratch, self.zip)?;
        let extract = add(download, self.isos)?;
        // Only release the new ZIP allocation. Never assume that deleting a
        // preexisting file will actually return its nominal size to the disk.
        let retained = if remove_zip {
            add(self.scratch, self.isos)?
        } else {
            extract
        };
        let cabinets = add(retained, self.cabinets)?;
        let install = add(cabinets, self.destination)?;
        let mut peak = (Download, download);
        for (stage, bytes) in [
            (ExtractIsos, extract),
            (StageCabinets, cabinets),
            (Install, install),
        ] {
            if bytes > peak.1 {
                peak = (stage, bytes);
            }
        }
        Ok((peak.0, add(peak.1, MARGIN)?))
    }
}

/// Reject unknown free space, inconsistent resume counts, overflow or a
/// shortfall on any writing volume. An empty plan needs no space checks.
pub fn check(plan: &Plan) -> Result<Vec<VolumeBudget>> {
    #[cfg(test)]
    if let Some(available) = FAKE_SPACE.with(|values| values.borrow_mut().pop_front()) {
        return check_with(plan, |path| {
            Ok(Volume {
                available,
                ..probe(path)?
            })
        });
    }
    check_with(plan, probe)
}

#[cfg(test)]
thread_local! {
    static FAKE_SPACE: std::cell::RefCell<std::collections::VecDeque<u64>> = const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
}

/// Override only the free bytes for consecutive checks on this test thread.
#[cfg(test)]
pub(crate) fn with_available<T>(values: &[u64], f: impl FnOnce() -> T) -> T {
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            FAKE_SPACE.with(|q| q.borrow_mut().clear());
        }
    }
    let _guard = Guard;
    FAKE_SPACE.with(|q| q.borrow_mut().extend(values));
    let out = f();
    assert!(
        FAKE_SPACE.with(|q| q.borrow().is_empty()),
        "Expected space probe did not run"
    );
    out
}

fn check_with(
    plan: &Plan,
    mut query: impl FnMut(&Path) -> Result<Volume>,
) -> Result<Vec<VolumeBudget>> {
    // Probe each directory once. When identities are ambiguous, assume all
    // paths could alias one volume and use the lowest available byte count.
    let mut volumes = BTreeMap::new();
    type Bucket = fn(&mut Costs) -> &mut u64;
    let groups: [(&[Allocation], Stage, Bucket); 6] = [
        (&plan.zip, Stage::Download, |costs| &mut costs.zip),
        (&plan.isos, Stage::ExtractIsos, |costs| &mut costs.isos),
        (&plan.cabinets, Stage::StageCabinets, |costs| {
            &mut costs.cabinets
        }),
        (&plan.additions, Stage::Install, |costs| {
            &mut costs.destination
        }),
        (&plan.backups, Stage::Install, |costs| {
            &mut costs.destination
        }),
        (&plan.scratch, Stage::Download, |costs| &mut costs.scratch),
    ];
    // When probing fails, we cannot safely calculate a peak or
    // shortfall. Report the first stage that needs this path instead.
    for (file, stage) in groups
        .into_iter()
        .flat_map(|(files, stage, _)| files.iter().map(move |file| (file, stage)))
    {
        ensure!(
            file.present <= file.bytes,
            "resumed bytes exceed planned size"
        );
        if (file.bytes == 0 || file.bytes > file.present)
            && let std::collections::btree_map::Entry::Vacant(entry) =
                volumes.entry(file.directory.as_path())
        {
            let volume = query(&file.directory).with_context(|| {
                format!(
                    "Cannot determine available space for {} in {}.",
                    stage.action(),
                    file.directory.display()
                )
            })?;
            ensure!(
                volume.unit > 0,
                "Unknown disk allocation unit for {} in {}",
                stage.action(),
                file.directory.display()
            );
            entry.insert(volume);
        }
    }
    let uncertain = volumes.values().any(|v| v.id.is_none());
    let mut totals = BTreeMap::new();
    for (items, _, bucket) in groups {
        for file in items {
            let remaining = file.bytes.max(1) - file.present;
            if remaining == 0 {
                continue;
            }
            let volume = volumes[file.directory.as_path()];
            let id = if uncertain { None } else { volume.id };
            let (directory, available, costs) =
                totals
                    .entry(id)
                    .or_insert((&file.directory, volume.available, Costs::default()));
            if volume.available < *available {
                *directory = &file.directory;
                *available = volume.available;
            }
            let rounded = remaining
                .div_ceil(volume.unit.max(4096))
                .checked_mul(volume.unit.max(4096))
                .context("rounded file size overflows u64 bytes")?;
            let field = bucket(costs);
            *field = add(*field, rounded)?;
        }
    }
    totals.into_values().map(|(directory, available, costs)| {
        let (stage, required) = costs.peak(plan.remove_zip_after_verification)?;
        let stage_name = stage.action();
        ensure!(available >= required,
            "Insufficient disk space for {stage_name} in {}. Space required {}, available {}, shortfall {}.",
            directory.display(), amount(required), amount(available), amount(required - available));
        Ok(VolumeBudget { directory: directory.clone(), required, available, stage })
    }).collect()
}

fn amount(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = MIB * 1024;
    let (unit, name) = if bytes >= GIB {
        (GIB, "GiB")
    } else {
        (MIB, "MiB")
    };
    // Format only. All budgeting and comparisons use checked integer bytes.
    format!("{:.2} {name} ({bytes} bytes)", bytes as f64 / unit as f64)
}

/// Budget a local no-clobber repair. Group files by destination parent so
/// that existing nested mounts get their own space probes. Missing folders
/// inherit their nearest existing parent's volume until the next check.
pub fn check_additions(root: &Path, files: &[Entry]) -> Result<Vec<VolumeBudget>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let root = existing_directory(root)
        .context("Cannot check the installation folder. Choose a directory without links.")?;
    let mut parents = BTreeMap::new();
    let mut missing = BTreeSet::new();
    let mut plan = Plan::default();
    for file in files {
        validate_path(&file.path)?;
        let relative = Path::new(&file.path)
            .parent()
            .context("missing destination parent")?;
        if let std::collections::btree_map::Entry::Vacant(entry) = parents.entry(relative) {
            let mut existing = root.clone();
            for part in relative.components() {
                let child = existing.join(part);
                match fs::symlink_metadata(&child) {
                    Ok(meta) => check_directory(&meta)?,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        // Charge one allocation unit per new directory on the
                        // closest existing parent's volume, once per plan.
                        for dir in root.join(relative).ancestors() {
                            if dir == existing || !missing.insert(dir.to_owned()) {
                                break;
                            }
                            plan.additions.push(Allocation {
                                directory: existing.clone(),
                                bytes: 0,
                                present: 0,
                            });
                        }
                        break;
                    }
                    Err(e) => return Err(e).context("cannot check destination volume"),
                }
                existing = child;
            }
            entry.insert(existing);
        }
        plan.additions.push(Allocation {
            directory: parents[relative].clone(),
            bytes: file.size,
            present: 0,
        });
    }
    check(&plan)
}
