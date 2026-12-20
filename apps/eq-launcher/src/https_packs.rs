//! Missing-only publisher ZIPs. Use the same target checks, private staging,
//! and per-file integrity verification as the layered repair path.
use crate::torrents::Bundle;
use anyhow::{Context, Result, ensure};
use eq_install::{
    Control, Entry, Selection,
    manifest::{self, Archive},
    repair::{self, torrent},
    space::{self, Allocation, VolumeBudget},
    transfers::{self, Settings},
};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::atomic::Ordering,
};

#[derive(Debug)]
pub struct Preview {
    pub plan: torrent::Plan,
    pub downloads: Vec<(String, u64)>,
    bundle: Bundle,
    batches: Vec<Batch>,
    settings: Settings,
    base: PathBuf,
    budgets: Vec<VolumeBudget>,
    space_error: Option<String>,
    unresolved: Vec<String>,
}

#[derive(Debug)]
struct Batch {
    archive: Archive,
    entries: Vec<Entry>,
}

// Only separately installed packs. Stock maps, loose graphics and original
// UI files stay in the ordinary repair workflow.
fn pack_folder(path: &str) -> Option<&str> {
    for prefix in ["maps/packs/", "graphics/packs/", "uifiles/"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            let (folder, _) = rest.split_once('/')?;
            if prefix == "uifiles/" && folder.eq_ignore_ascii_case("default") {
                return None;
            }
            return Some(&path[..prefix.len() + folder.len()]);
        }
    }
    None
}

struct Scope {
    selected: Selection,
    available: Vec<Entry>,
    sources: HashMap<String, HashMap<String, Archive>>,
}

fn scope(inventory: &crate::Catalog, selection: &Selection) -> Result<Scope> {
    let options: HashMap<_, _> = inventory
        .options
        .iter()
        .map(|o| (o.id.as_str(), o))
        .collect();
    let components: HashSet<_> = selection
        .files
        .iter()
        .map(|f| f.component.as_str())
        .collect();
    let extras: Vec<_> = inventory
        .options
        .iter()
        .filter(|o| components.contains(o.id.as_str()))
        .map(|o| o.id.clone())
        .collect();
    // The caller's selection determines scope, never the expected bytes.
    let mut selected = manifest::resolve(&inventory.bytes, &inventory.profile, &extras)?;
    ensure!(
        selected.revision == selection.revision && selected.generation == selection.generation,
        "Pack list changed. Select the packs again."
    );
    // Reject injected members too, even alongside a legitimate selected pack.
    let signed_paths: HashMap<_, _> = selected
        .files
        .iter()
        .filter(|f| pack_folder(&f.path).is_some())
        .map(|f| (f.path.as_str(), f))
        .collect();
    for file in selection
        .files
        .iter()
        .filter(|f| pack_folder(&f.path).is_some())
    {
        ensure!(
            signed_paths.get(file.path.as_str()) == Some(&file),
            "Unrecognized pack entry. Select the packs again."
        );
    }
    let requested: HashMap<_, _> = selection
        .files
        .iter()
        .map(|f| (f.path.as_str(), f))
        .collect();
    ensure!(
        requested.len() == selection.files.len(),
        "Duplicate selected file"
    );
    selected
        .files
        .retain(|f| options.contains_key(f.component.as_str()) && pack_folder(&f.path).is_some());
    ensure!(
        !selected.files.is_empty(),
        "Select an optional map, UI or graphics pack first."
    );
    selected.excluded.extend_from_slice(&selection.excluded);
    let mut available = Vec::new();
    let mut sources: HashMap<String, HashMap<String, Archive>> = HashMap::new();
    for file in &selected.files {
        ensure!(
            requested.get(file.path.as_str()) == Some(&file),
            "Selected pack differs from its verified inventory. Select the packs again."
        );
        let Some(publisher) = &options[file.component.as_str()].publisher else {
            continue;
        };
        let folder = pack_folder(&file.path).context("Expected a named pack")?;
        let mut candidates = publisher
            .archives
            .iter()
            .filter(|a| a.destination == folder);
        // No per-member assignment is available for overlapping ZIPs.
        if let (Some(archive), None) = (candidates.next(), candidates.next()) {
            sources
                .entry(file.component.clone())
                .or_default()
                .entry(folder.to_owned())
                .or_insert_with(|| archive.clone());
            available.push(file.clone());
        }
    }
    Ok(Scope {
        selected,
        available,
        sources,
    })
}

fn stage_base(plan: &torrent::Plan) -> Result<PathBuf> {
    for path in plan.staging_parent().ancestors() {
        if path.try_exists()? {
            return space::existing_directory(path);
        }
    }
    anyhow::bail!("Cannot locate pack staging volume")
}

// Plan already accounts for both copies, journal, directory rounding and
// per-volume headroom. Add one ZIP at peak, and let space::check group the
// allocations again so shared volumes receive headroom only once.
fn budget(
    plan: &torrent::Plan,
    base: &Path,
    pending: &[Batch],
    staged: u64,
) -> Result<Vec<VolumeBudget>> {
    let Some(peak) = pending.iter().map(|b| b.archive.size).max() else {
        return Ok(vec![]);
    };
    let mut costs = space::Plan::default();
    for volume in plan.budgets() {
        let bytes = volume
            .required
            .checked_sub(space::MARGIN)
            .context("Invalid pack budget")?;
        let present = if plan.budgets().len() == 1 || volume.directory == base {
            staged
        } else {
            0
        };
        costs.additions.push(Allocation {
            directory: volume.directory.clone(),
            bytes,
            present,
        });
    }
    costs.zip.push(Allocation {
        directory: base.into(),
        bytes: peak,
        present: 0,
    });
    space::check(&costs)
}

pub fn preview(
    bundle: Bundle,
    root: &Path,
    staging: &Path,
    selection: &Selection,
    control: &Control<'_>,
) -> Result<Preview> {
    bundle.recheck(control)?;
    let inventory = bundle.inventory()?;
    let scope = scope(&inventory, selection)?;
    let plan = torrent::preview(
        root,
        staging,
        &scope.selected,
        &scope.available,
        control,
        crate::review::repair_config(crate::review::config_path(), false)?.as_deref(),
    )?;
    let mut batches: Vec<Batch> = Vec::new();
    for file in plan.additions() {
        let folder = pack_folder(&file.path).context("Unrecognized publisher path")?;
        let archive = scope
            .sources
            .get(&file.component)
            .and_then(|folders| folders.get(folder))
            .context("Missing publisher archive")?;
        if let Some(batch) = batches.iter_mut().find(|b| &b.archive == archive) {
            batch.entries.push(file.clone());
        } else {
            batches.push(Batch {
                archive: archive.clone(),
                entries: vec![file.clone()],
            });
        }
    }
    let downloads = batches
        .iter()
        .map(|b| {
            let label = inventory
                .options
                .iter()
                .find(|opt| opt.id == b.entries[0].component)
                .map_or_else(|| b.archive.destination.clone(), |opt| opt.label.clone());
            (label, b.archive.size)
        })
        .collect();
    let base = stage_base(&plan)?;
    let (budgets, space_error) = match plan.space_error() {
        Some(message) => (vec![], Some(message.to_owned())),
        None => match budget(&plan, &base, &batches, 0) {
            Ok(volumes) => (volumes, None),
            Err(error) => (vec![], Some(format!("{error:#}"))),
        },
    };
    let unresolved = plan
        .unresolved()
        .iter()
        .map(|s| {
            s.replace(
                "no matching torrent file",
                "no unique verified HTTPS archive for this pack",
            )
            .replace("excluded from torrent repair", "excluded from HTTPS repair")
        })
        .collect();
    let settings = if batches.is_empty() {
        Settings::default()
    } else {
        transfers::load(&eq_install::transfer_settings_path()?)?
    };
    Ok(Preview {
        plan,
        downloads,
        bundle,
        batches,
        settings,
        base,
        budgets,
        space_error,
        unresolved,
    })
}

impl Preview {
    pub fn download_bytes(&self) -> u64 {
        self.batches.iter().map(|b| b.archive.size).sum()
    }

    pub fn budgets(&self) -> &[VolumeBudget] {
        &self.budgets
    }
    pub fn space_error(&self) -> Option<&str> {
        self.space_error.as_deref()
    }
    pub fn unresolved(&self) -> &[String] {
        &self.unresolved
    }

    pub fn apply(&self, control: &Control<'_>) -> Result<usize> {
        ensure!(!control.cancel.load(Ordering::Relaxed), "cancelled");
        self.bundle.recheck(control)?;
        if let Some(message) = self.space_error() {
            anyhow::bail!("{message}")
        }
        if self.batches.is_empty() {
            return Ok(0);
        }
        ensure!(
            self.plan.replacements().is_empty()
                && self
                    .downloads
                    .iter()
                    .map(|(_, size)| *size)
                    .eq(self.batches.iter().map(|b| b.archive.size)),
            "Reviewed pack list changed"
        );
        self.plan.recheck()?;
        budget(&self.plan, &self.base, &self.batches, 0)?;
        let stage = self.plan.create_stage()?;
        let mut remaining: HashSet<_> = self
            .plan
            .additions()
            .iter()
            .map(|f| f.path.as_str())
            .collect();
        let mut staged = 0u64;
        let total = usize::try_from(self.download_bytes())?;
        let mut downloaded = 0usize;
        for (i, batch) in self.batches.iter().enumerate() {
            ensure!(!control.cancel.load(Ordering::Relaxed), "cancelled");
            self.bundle.recheck(control)?;
            self.plan.recheck_layer(&remaining)?;
            budget(&self.plan, &self.base, &self.batches[i..], staged)?;
            let transfer = Control {
                cancel: control.cancel,
                progress: &|n, _| (control.progress)(downloaded + n, total),
            };
            eq_install::pack_download::stage(
                &batch.archive,
                &batch.entries,
                stage.path(),
                self.settings,
                &transfer,
            )?;
            downloaded += usize::try_from(batch.archive.size)?;
            for file in &batch.entries {
                ensure!(remaining.remove(file.path.as_str()), "Unapproved pack file");
                staged = staged
                    .checked_add(file.size)
                    .context("Pack size overflow")?;
            }
        }
        ensure!(remaining.is_empty(), "Incomplete pack download");
        let verified = torrent::staged(&self.plan, stage.path(), control)?;
        self.bundle.recheck(control)?;
        repair::apply(&verified, control)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    // Synthetic launcher data only. Never fetch the declared URLs.
    fn fixture(extra_archive: bool) -> Result<crate::Catalog> {
        let mut doc: Value = serde_json::from_slice(include_bytes!("../../../fixtures/demo.json"))?;
        let skin = doc["components"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|f| f["id"] == "skin-rustle")
            .unwrap();
        let mut archives = vec![json!({
            "url":"https://www.eqinterface.com/example.zip", "size":123, "sha256":"a".repeat(64),
            "strip_prefix":"Example", "destination":"uifiles/demo-rustle"
        })];
        if extra_archive {
            let mut second = archives[0].clone();
            second["url"] = "https://www.eqinterface.com/other.zip".into();
            archives.push(second);
        }
        skin["publisher"] = json!({"page":"https://www.eqinterface.com/downloads/fileinfo.php?id=1234","archives":archives});
        crate::Catalog::load(serde_json::to_vec(&doc)?, crate::torrents::NAME.into())
    }

    #[test]
    fn only_selected_named_packs_enter_https_review() -> Result<()> {
        let mut catalog = fixture(false)?;
        catalog.extras = ["luclin", "maps"].into_iter().map(String::from).collect();
        assert!(scope(&catalog, &catalog.selection()?).is_err());
        catalog
            .extras
            .extend(["skin-rustle", "skin-duxaui"].into_iter().map(String::from));
        let scoped = scope(&catalog, &catalog.selection()?)?;
        assert_eq!(scoped.selected.files.len(), 2);
        assert_eq!(scoped.available.len(), 1);
        assert_eq!(scoped.available[0].path, "uifiles/demo-rustle/demo.xml");
        assert_eq!(scoped.sources.len(), 1);
        assert!(scoped.sources["skin-rustle"].contains_key("uifiles/demo-rustle"));
        assert!(pack_folder("uifiles/default/example.xml").is_none());
        assert!(pack_folder("maps/demo.txt").is_none());
        Ok(())
    }

    #[test]
    fn reject_changed_entries_and_injected_archive_members() -> Result<()> {
        let mut catalog = fixture(false)?;
        catalog.extras.insert("skin-rustle".into());
        let selected = catalog.selection()?;
        let index = selected
            .files
            .iter()
            .position(|e| e.component == "skin-rustle")
            .unwrap();
        for change in [
            "hash",
            "size",
            "path",
            "kind",
            "component",
            "extra",
            "duplicate",
            "revision",
        ] {
            let mut bad = selected.clone();
            let mut file = bad.files[index].clone();
            match change {
                "hash" => bad.files[index].sha256 = "e".repeat(64),
                "size" => bad.files[index].size += 1,
                "path" => bad.files[index].path = "uifiles/demo-rustle-4k/demo.xml".into(),
                "kind" => bad.files[index].kind = eq_install::Kind::Required,
                "component" => bad.files[index].component = "skin-duxaui".into(),
                "extra" => {
                    file.path = "uifiles/demo-rustle/unapproved.xml".into();
                    bad.files.push(file);
                }
                "duplicate" => bad.files.push(file),
                "revision" => bad.revision.push('x'),
                _ => unreachable!(),
            }
            assert!(scope(&catalog, &bad).is_err(), "{change}");
        }
        Ok(())
    }

    #[test]
    fn ambiguous_component_zip_assignment_grants_no_download() -> Result<()> {
        let mut catalog = fixture(true)?;
        catalog.extras.insert("skin-rustle".into());
        let scoped = scope(&catalog, &catalog.selection()?)?;
        assert_eq!(scoped.selected.files.len(), 1);
        assert!(scoped.sources.is_empty() && scoped.available.is_empty());
        Ok(())
    }
}
