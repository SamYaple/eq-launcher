//! Review and install standalone MA Client releases. Never run a download here.
use crate::{
    Control, github,
    ma_store::{self, Asset},
    preferences::{self, Preference},
    titanium::fetch::Pace,
    transfers,
    trust::{self, Checkpoint, TrustedKey},
};
use anyhow::{Context, Result, ensure};
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::{SystemTime, UNIX_EPOCH},
};

#[cfg(test)]
mod tests;

const REPO: &str = "https://github.com/eq-p99-tools/eq-client/releases";
// Only reviewed keys and release pins shipped with the launcher are trusted.
// No remote fallback when the signed channel is unavailable.
const KEYS: &[TrustedKey<'static>] = &[];
// Public release assets matched the attested output of eq-client run 50594106727.
const PINS: &[Pin] = &[Pin {
    release: "0.1.0",
    target: "x86_64-pc-windows-msvc",
    name: "eq-client-v0.1.0-x86_64-pc-windows-msvc.exe",
    size: 132_730_880,
    digest: "8d0110557d15eae3d3c6c4039e1b70e207ecaa899b80c6397861d4d205451cae",
    commit: "ad96726068574d284e45d77870b5823649620fa8",
    notes: "First Windows x64 release. Requires the x64 Visual C++ runtime and a separate game installation.",
}];

struct Pin {
    release: &'static str,
    target: &'static str,
    name: &'static str,
    size: u64,
    digest: &'static str,
    commit: &'static str,
    notes: &'static str,
}

fn root() -> Result<PathBuf> {
    Ok(crate::config_dir()?.join("ma-client"))
}
fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}
fn active(control: &Control<'_>) -> Result<()> {
    ensure!(!control.cancel.load(Ordering::Relaxed), "cancelled");
    Ok(())
}

impl Preference for Checkpoint {
    const MAX_BYTES: u64 = 1024;
    // trust::verify_client validates all previous checkpoint fields.
    fn validate(&self) -> Result<()> {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize, Default, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum UpdateMode {
    #[default]
    Manual,
    Notify,
    Automatic,
}

#[derive(serde::Serialize, serde::Deserialize, Eq, PartialEq)]
#[serde(untagged)]
enum Automatic {
    Legacy(bool),
    Mode(UpdateMode),
}

impl Preference for Automatic {
    const MAX_BYTES: u64 = 32;
    fn validate(&self) -> Result<()> {
        Ok(())
    }
}

fn read_mode(root: &Path) -> Result<UpdateMode> {
    Ok(
        match preferences::load::<Automatic>(&root.join("automatic.json"))? {
            Some(Automatic::Mode(mode)) => mode,
            Some(Automatic::Legacy(true)) => UpdateMode::Automatic,
            Some(Automatic::Legacy(false)) | None => UpdateMode::Manual,
        },
    )
}

pub fn update_mode() -> Result<UpdateMode> {
    read_mode(&root()?)
}

pub fn set_update_mode(mode: UpdateMode) -> Result<()> {
    preferences::save(&root()?.join("automatic.json"), &Automatic::Mode(mode))
}

pub fn auto_update() -> Result<bool> {
    Ok(update_mode()? == UpdateMode::Automatic)
}

pub fn set_auto_update(enabled: bool) -> Result<()> {
    set_update_mode(if enabled {
        UpdateMode::Automatic
    } else {
        UpdateMode::Manual
    })
}

pub fn current(control: &Control<'_>) -> Result<Option<(Asset, PathBuf)>> {
    ma_store::current(&root()?, control)
}
pub fn previous() -> Result<Option<Asset>> {
    ma_store::previous(&root()?)
}
pub fn rollback(control: &Control<'_>) -> Result<PathBuf> {
    active(control)?;
    set_auto_update(false)?;
    ma_store::rollback(&root()?, control)
}
pub fn configured() -> bool {
    ma_store::host_target()
        .is_ok_and(|target| !KEYS.is_empty() || PINS.iter().any(|p| p.target == target))
}

/// A one-time pinned bootstrap does not provide a trusted update channel.
pub fn signed_updates_available() -> bool {
    ma_store::host_target().is_ok() && !KEYS.is_empty()
}

#[derive(Clone, Debug)]
pub struct Plan {
    asset: Asset,
    notes: String,
    prior: Option<Asset>,
    checkpoint: Option<Checkpoint>,
    expires: u64,
}

impl Plan {
    pub fn release(&self) -> &str {
        &self.asset.release
    }
    pub fn notes(&self) -> &str {
        &self.notes
    }
    pub fn size(&self) -> u64 {
        self.asset.size
    }
    pub fn is_current(&self) -> bool {
        self.prior.as_ref() == Some(&self.asset)
    }
    pub fn can_auto_update(&self) -> bool {
        self.checkpoint.is_some() && self.prior.is_some() && !self.is_current()
    }
    fn url(&self) -> String {
        format!(
            "{REPO}/download/v{}/{}",
            self.release(),
            filename(self.release(), &self.asset.target)
        )
    }
}

fn filename(release: &str, target: &str) -> String {
    format!(
        "eq-client-v{release}-{target}{}",
        std::env::consts::EXE_SUFFIX
    )
}

fn review(
    root: &Path,
    control: &Control<'_>,
    asset: Asset,
    notes: String,
    checkpoint: Option<Checkpoint>,
    expires: u64,
) -> Result<Plan> {
    ma_store::preflight(root, &asset)?;
    let prior = ma_store::current(root, control)?.map(|c| c.0);
    Ok(Plan {
        asset,
        notes,
        prior,
        checkpoint,
        expires,
    })
}

fn bootstrap(root: &Path, control: &Control<'_>, pin: &Pin) -> Result<Plan> {
    trust::validate_release(pin.release, "stable")?;
    ensure!(
        pin.target == ma_store::host_target()?
            && filename(pin.release, pin.target) == pin.name
            && pin.commit.len() == 40
            && pin.commit.bytes().all(|b| b.is_ascii_hexdigit()),
        "Invalid bootstrap pin"
    );
    ensure!(
        preferences::load::<Checkpoint>(&root.join("stable.json"))?.is_none(),
        "Signed channel required"
    );
    let asset = Asset {
        release: pin.release.into(),
        target: pin.target.into(),
        sha256: pin.digest.into(),
        size: pin.size,
    };
    review(
        root,
        control,
        asset,
        format!("{}\nSource commit {}", pin.notes, pin.commit),
        None,
        u64::MAX,
    )
}

fn authenticate(
    root: &Path,
    control: &Control<'_>,
    keys: &[TrustedKey<'_>],
    time: u64,
    doc: &[u8],
    sig: &[u8],
) -> Result<Plan> {
    active(control)?;
    let path = root.join("stable.json");
    let previous = preferences::load(&path)?;
    let policy = trust::Policy {
        keys,
        channel: "stable",
        now: time,
        max_lifetime: 31 * 86400,
        previous: previous.as_ref(),
    };
    let index = trust::verify_client(&policy, doc, sig)?;
    let target = ma_store::host_target()?;
    let file = index
        .asset(target)
        .context("No verified MA Client for this platform")?;
    ensure!(
        file.name() == filename(index.release(), target),
        "Unexpected MA Client asset name"
    );
    let asset = Asset {
        release: index.release().into(),
        target: target.into(),
        size: file.size(),
        sha256: file.sha256().into(),
    };
    let plan = review(
        root,
        control,
        asset,
        index.notes().into(),
        Some(index.checkpoint().clone()),
        index.expires_at(),
    )?;
    let _lock = ma_store::lock(root)?;
    active(control)?;
    ensure!(
        preferences::load::<Checkpoint>(&path)? == previous,
        "Another check completed. Check again."
    );
    if previous.as_ref() != Some(index.checkpoint()) {
        preferences::save(&path, index.checkpoint())?;
    }
    Ok(plan)
}

fn metadata(name: &str, max: usize, pace: &mut Pace, control: &Control<'_>) -> Result<Vec<u8>> {
    active(control)?;
    let response = github::request(
        &format!("{REPO}/latest/download/ma-client-index.{name}"),
        max as u64,
        false,
    )?;
    read_metadata(response, max, pace, control)
}

fn read_metadata(
    mut input: impl Read,
    max: usize,
    pace: &mut Pace,
    control: &Control<'_>,
) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let limit = buffer.len().min(max - bytes.len() + 1);
        let limit = pace.limit(control, limit, std::thread::sleep)?;
        let n = input.read(&mut buffer[..limit])?;
        active(control)?;
        if n == 0 {
            return Ok(bytes);
        }
        pace.charge(n, control)?;
        ensure!(n <= max - bytes.len(), "Oversized MA Client metadata");
        bytes.extend_from_slice(&buffer[..n]);
    }
}

pub fn check(control: &Control<'_>) -> Result<Plan> {
    active(control)?;
    let target = ma_store::host_target()?;
    let root = root()?;
    if KEYS.is_empty() {
        let pin = PINS
            .iter()
            .find(|pin| pin.target == target)
            .context("No verified MA Client release yet. Choose an existing executable.")?;
        return bootstrap(&root, control, pin);
    }
    let rate = transfers::load(&crate::transfer_settings_path()?)?.bytes_per_second();
    let mut pace = Pace::new(rate)?;
    let doc = metadata("json", trust::MAX_INDEX_BYTES, &mut pace, control)?;
    let sig = metadata("sig", 64, &mut pace, control)?;
    authenticate(&root, control, KEYS, now()?, &doc, &sig)
}

// Open only on first read. Store preflight, locking and verified cache reuse
// happen before any request for executable bytes.
struct Download<'a> {
    plan: &'a Plan,
    control: &'a Control<'a>,
    pace: Pace,
    response: Option<reqwest::blocking::Response>,
}
impl Read for Download<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let count = self
            .pace
            .limit(self.control, buf.len(), std::thread::sleep)
            .map_err(io::Error::other)?;
        if self.response.is_none() {
            self.response = Some(
                github::request(&self.plan.url(), self.plan.size(), true)
                    .map_err(io::Error::other)?,
            );
        }
        let n = self.response.as_mut().unwrap().read(&mut buf[..count])?;
        self.pace
            .charge(n, self.control)
            .map_err(io::Error::other)?;
        Ok(n)
    }
}

#[derive(Clone, Copy)]
enum Approval {
    Explicit,
    Automatic,
}

fn apply(
    approval: Approval,
    root: &Path,
    plan: &Plan,
    control: &Control<'_>,
    data: impl Read,
    clock: impl Fn() -> Result<u64>,
) -> Result<PathBuf> {
    active(control)?;
    ma_store::install_checked(root, &plan.asset, data, control, || {
        if matches!(approval, Approval::Automatic) {
            ensure!(
                plan.can_auto_update() && read_mode(root)? == UpdateMode::Automatic,
                "Automatic MA Client update not authorized"
            );
        }
        ensure!(
            clock()? < plan.expires,
            "MA Client release expired. Check again."
        );
        ensure!(
            preferences::load::<Checkpoint>(&root.join("stable.json"))? == plan.checkpoint,
            "MA Client release changed. Check again."
        );
        ensure!(
            ma_store::current(root, control)?.map(|a| a.0) == plan.prior,
            "Installed MA Client changed. Check again."
        );
        Ok(())
    })
}

pub fn install(plan: &Plan, control: &Control<'_>) -> Result<PathBuf> {
    download(plan, control, Approval::Explicit)
}

/// Only a signed upgrade can run unattended. Recheck the persisted mode
/// under the store lock before opening the download and before activation.
pub fn install_automatic(plan: &Plan, control: &Control<'_>) -> Result<PathBuf> {
    download(plan, control, Approval::Automatic)
}

fn download(plan: &Plan, control: &Control<'_>, approval: Approval) -> Result<PathBuf> {
    let rate = transfers::load(&crate::transfer_settings_path()?)?.bytes_per_second();
    let data = Download {
        plan,
        control,
        pace: Pace::new(rate)?,
        response: None,
    };
    apply(approval, &root()?, plan, control, data, now)
}
