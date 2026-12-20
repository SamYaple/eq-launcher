//! A journal records what may have reached disk, never permission to write.
//! Recovery always uses a fresh manifest, byte checks and an approved preview.
use super::*;
use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
};

const RECORD: &str = ".eq-launcher-graphics/switch.json";
const LIMIT: u64 = 16 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Journal {
    version: u8,
    pub(super) files: Vec<Switch>,
}

fn internal(path: &str) -> Entry {
    Entry {
        path: path.into(),
        component: String::new(),
        kind: Kind::Required,
        size: 0,
        sha256: String::new(),
    }
}

fn location(target: &Root) -> PathBuf {
    target.path.join(RECORD)
}

impl Journal {
    pub(super) fn new(plan: &Plan) -> Self {
        Self {
            version: 1,
            files: plan.switches.clone(),
        }
    }

    pub(super) fn encode(&self) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec(self)?;
        ensure!(
            bytes.len() as u64 <= LIMIT,
            "Graphics journal exceeds 16 MiB"
        );
        Ok(bytes)
    }

    pub(super) fn read(target: &Root) -> Result<Option<Self>> {
        let Some(len) = size(target, &internal(RECORD))? else {
            return Ok(None);
        };
        ensure!(len <= LIMIT, "Oversized graphics journal");
        let mut bytes = Vec::new();
        File::open(location(target))?
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 == len, "Graphics journal changed");
        let journal: Self = serde_json::from_slice(&bytes).context("Invalid graphics journal")?;
        ensure!(
            journal.version == 1 && !journal.files.is_empty() && journal.encode()? == bytes,
            "Unexpected graphics journal"
        );
        let mut paths = HashSet::new();
        for file in &journal.files {
            ensure!(
                paths.insert(file.stock.path.to_ascii_lowercase()),
                "Repeated texture in graphics journal"
            );
            validate_destination(&file.stock.path)?;
            ensure!(
                file.stock.path == file.before.path && file.stock.path == file.after.path,
                "Invalid graphics journal paths"
            );
        }
        Ok(Some(journal))
    }

    pub(super) fn check(target: &Root, expected: Option<&Self>) -> Result<()> {
        ensure!(
            Self::read(target)?.as_ref() == expected,
            "Graphics recovery state changed. Preview again."
        );
        Ok(())
    }

    pub(super) fn write(&self, plan: &Plan) -> Result<()> {
        let target = &plan.target;
        let mut tmp = tempfile::NamedTempFile::new_in(target.path.join(CACHE))?;
        tmp.write_all(&self.encode()?)?;
        tmp.as_file().sync_all()?;
        Self::check(target, plan.prior.as_ref())?;
        let dest = location(target);
        if plan.prior.is_some() {
            tmp.persist(dest)?;
        } else {
            tmp.persist_noclobber(dest)?;
        }
        sync_dir(&target.path.join(CACHE))?;
        sync_dir(&target.path)
    }

    pub(super) fn clear(&self, target: &Root) -> Result<()> {
        Self::check(target, Some(self))?;
        fs::remove_file(location(target))?;
        sync_dir(&target.path.join(CACHE))
    }
}

/// All affected paths await a fresh graphics review, even if a crash happened
/// between the last publication and the final integrity check.
pub fn pending(target: &Path) -> Result<Vec<String>> {
    Ok(Journal::read(&Root::open(target)?)?
        .into_iter()
        .flat_map(|journal| journal.files)
        .map(|switch| switch.stock.path)
        .collect())
}

/// Hold the shared lock through spawn. A concurrent switch must also check
/// that the game is idle after creating its exclusive lock.
pub(crate) fn launch_guard(root: &Path) -> Result<Option<File>> {
    let target = Root::open(root)?;
    let lock = internal(".eq-launcher-graphics/switch.lock");
    let guard = if size(&target, &lock)?.is_some() {
        let file = File::open(target.path.join(lock.path))?;
        file.try_lock_shared()
            .context("Wait for the graphics switch to finish.")?;
        Some(file)
    } else {
        None
    };
    ensure!(
        size(&target, &internal(RECORD))?.is_none(),
        "Interrupted graphics switch. Open Files & packs, choose the Titanium graphics you want, then preview and apply the graphics change."
    );
    Ok(guard)
}
