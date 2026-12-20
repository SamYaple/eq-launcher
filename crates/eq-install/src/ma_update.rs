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
use reqwest::{StatusCode, blocking::Client, header, redirect};
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::Ordering,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[cfg(all(test, target_arch = "x86_64", any(windows, target_os = "linux")))]
mod tests;

const REPO: &str = "https://github.com/eq-p99-tools/eq-client/releases";
const INDEX: &str = "https://raw.githubusercontent.com/eq-p99-tools/eq-launcher-data/main/ma-client/ma-client-index";
// Executables have their own trust root, independent of game data signing.
const KEYS: &[TrustedKey<'static>] = &[TrustedKey {
    id: "ma-2026-12",
    public_key: [
        0xa7, 0x03, 0x43, 0x3b, 0xd6, 0xf2, 0x4b, 0x80, 0xf3, 0x3c, 0xb4, 0x9a, 0xd4, 0x99, 0x9b,
        0x12, 0x31, 0x11, 0xaa, 0xe1, 0x56, 0x5f, 0xea, 0xa1, 0x00, 0x7a, 0x6d, 0x42, 0x81, 0x6d,
        0x2d, 0xf7,
    ],
}];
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

#[derive(serde::Serialize, serde::Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct LastCheck {
    attempted_at: u64,
}

impl Preference for LastCheck {
    const MAX_BYTES: u64 = 128;

    fn validate(&self) -> Result<()> {
        ensure!(self.attempted_at > 0, "Invalid MA Client check timestamp");
        Ok(())
    }
}

/// Call immediately before a desktop check. Only launch-time checks are
/// suppressed. Record attempts, including failed requests, to avoid loops.
pub fn begin_check(launch: bool) -> Result<bool> {
    ma_store::host_target()?;
    begin_check_at(&root()?, launch, now()?)
}

fn begin_check_at(root: &Path, launch: bool, time: u64) -> Result<bool> {
    let _guard = ma_store::lock(root)?;
    let path = root.join("last-check.json");
    if launch
        && let Some(last) = preferences::load::<LastCheck>(&path)?
        && time
            .checked_sub(last.attempted_at)
            .is_some_and(|age| age < 86400)
    {
        return Ok(false);
    }
    preferences::save(&path, &LastCheck { attempted_at: time })?;
    Ok(true)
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
    pub fn is_first_install(&self) -> bool {
        self.prior.is_none()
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
        "Signed MA Client update service unavailable. Try again online."
    );
    let asset = Asset {
        release: pin.release.into(),
        target: pin.target.into(),
        sha256: pin.digest.into(),
        size: pin.size,
    };
    let plan = review(
        root,
        control,
        asset,
        format!(
            "Signed update service unavailable. Using the launcher's verified first-install pin.\n{}\nSource commit {}",
            pin.notes, pin.commit
        ),
        None,
        u64::MAX,
    )?;
    ensure!(
        plan.is_first_install(),
        "Cannot check for signed MA Client updates. Try again online."
    );
    Ok(plan)
}

fn authenticate(
    root: &Path,
    control: &Control<'_>,
    keys: &[TrustedKey<'_>],
    time: u64,
    doc: &[u8],
    sig: &[u8],
    pin: Option<&Pin>,
) -> Result<Plan> {
    active(control)?;
    let path = root.join("stable.json");
    let previous = preferences::load(&path)?;
    let (asset, index) = verified_asset(previous.as_ref(), keys, time, doc, sig, pin)?;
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

fn verified_asset(
    previous: Option<&Checkpoint>,
    keys: &[TrustedKey<'_>],
    time: u64,
    doc: &[u8],
    sig: &[u8],
    pin: Option<&Pin>,
) -> Result<(Asset, trust::VerifiedClient)> {
    let policy = trust::Policy {
        keys,
        channel: "stable",
        now: time,
        max_lifetime: 31 * 86400,
        previous,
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
    if let Some(pin) = pin {
        let release = semver::Version::parse(&asset.release)?;
        let minimum = semver::Version::parse(pin.release)?;
        ensure!(
            release > minimum
                || (release == minimum && asset.sha256 == pin.digest && asset.size == pin.size),
            "Signed MA Client conflicts with the pinned release"
        );
    }
    Ok((asset, index))
}

// The raw GitHub endpoint serves two tiny, fixed files. Do not allow
// redirects or relax the release-asset download policy in github::request.
fn metadata(
    client: &Client,
    name: &str,
    max: usize,
    pace: &mut Pace,
    control: &Control<'_>,
) -> Result<Option<Vec<u8>>> {
    active(control)?;
    let response = match client
        .get(format!("{INDEX}.{name}"))
        .header(header::ACCEPT_ENCODING, "identity")
        .send()
    {
        Ok(response) => response,
        Err(error) if error.is_connect() || error.is_timeout() => return Ok(None),
        Err(error) => return Err(error.without_url().into()),
    };
    let status = response.status();
    if status.is_server_error()
        || matches!(
            status,
            StatusCode::NOT_FOUND | StatusCode::TOO_MANY_REQUESTS
        )
    {
        return Ok(None);
    }
    ensure!(
        status == StatusCode::OK,
        "MA Client index returned HTTP {status}"
    );
    let headers = response.headers();
    ensure!(
        !headers.contains_key(header::CONTENT_RANGE)
            && headers
                .get(header::CONTENT_ENCODING)
                .is_none_or(|v| v == "identity"),
        "Unexpected MA Client metadata encoding or range"
    );
    if let Some(length) = headers.get(header::CONTENT_LENGTH) {
        ensure!(
            length.to_str()?.parse::<usize>()? <= max,
            "Oversized MA Client metadata"
        );
    }
    let data = read_metadata(response, max, pace, control)?;
    ensure!(!data.is_empty(), "Empty MA Client metadata");
    Ok(Some(data))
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

struct SignedIndex {
    doc: Vec<u8>,
    sig: Vec<u8>,
}

fn fetch_index(control: &Control<'_>) -> Result<Option<SignedIndex>> {
    active(control)?;
    let rate = transfers::load(&crate::transfer_settings_path()?)?.bytes_per_second();
    let mut pace = Pace::new(rate)?;
    #[allow(deprecated, reason = "Use the launcher's existing TLS provider")]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder()
        .https_only(true)
        .no_proxy()
        .referer(false)
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .redirect(redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build()?;
    let Some(doc) = metadata(&client, "json", trust::MAX_INDEX_BYTES, &mut pace, control)? else {
        active(control)?;
        return Ok(None);
    };
    let sig = metadata(&client, "sig", 64, &mut pace, control)?
        .context("MA Client signature unavailable. Try again online.")?;
    Ok(Some(SignedIndex { doc, sig }))
}

pub fn check(control: &Control<'_>) -> Result<Plan> {
    active(control)?;
    let target = ma_store::host_target()?;
    let root = root()?;
    let pin = PINS.iter().find(|p| p.target == target);
    let Some(SignedIndex { doc, sig }) = fetch_index(control)? else {
        return bootstrap(
            &root,
            control,
            pin.context("No signed MA Client index available. Check your connection or choose a local executable.")?,
        );
    };
    authenticate(&root, control, KEYS, now()?, &doc, &sig, pin)
}

// Verify files only observes the signed index. In particular it cannot create
// a checkpoint, consume a launch check or fall back to a bootstrap release.
fn latest(control: &Control<'_>) -> Result<Asset> {
    let target = ma_store::host_target()?;
    let pin = PINS.iter().find(|p| p.target == target);
    let index = fetch_index(control)?.context("Signed MA Client index unavailable")?;
    let previous = preferences::load(&root()?.join("stable.json"))?;
    let (asset, _) = verified_asset(previous.as_ref(), KEYS, now()?, &index.doc, &index.sig, pin)?;
    Ok(asset)
}

// Keep the original file open across the metadata request to detect a
// concurrent replacement without hashing the whole client a second time.
fn snapshot(path: &Path) -> Result<(same_file::Handle, u64, SystemTime)> {
    let meta = std::fs::symlink_metadata(path).context("Missing MA Client file")?;
    ensure!(meta.is_file(), "Expected a regular MA Client file");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "Redirected MA Client file"
        );
    }
    Ok((
        same_file::Handle::from_path(path)?,
        meta.len(),
        meta.modified()?,
    ))
}

/// Verified managed version and, when available, the signed stable version.
/// No managed installation means no network request.
pub fn check_version(control: &Control<'_>) -> Result<Option<(String, Option<String>)>> {
    managed_version(&root()?, control, || latest(control))
}

fn managed_version(
    root: &Path,
    control: &Control<'_>,
    lookup: impl FnOnce() -> Result<Asset>,
) -> Result<Option<(String, Option<String>)>> {
    let Some((installed, path)) = ma_store::current(root, control)? else {
        return Ok(None);
    };
    if let Some(pin) = PINS
        .iter()
        .find(|pin| pin.target == installed.target && pin.release == installed.release)
    {
        ensure!(
            pin.size == installed.size && pin.digest == installed.sha256,
            "Installed MA Client differs from the pinned release"
        );
    }
    let pointer = root.join("current.json");
    let state = snapshot(&pointer)?;
    let file = snapshot(&path)?;
    active(control)?;
    let remote = lookup().ok();
    active(control)?;
    ensure!(
        snapshot(&pointer)? == state && snapshot(&path)? == file,
        "MA Client changed during verification"
    );
    if let Some(asset) = &remote {
        ensure!(
            asset.release != installed.release || asset == &installed,
            "Installed MA Client differs from the signed release"
        );
        if semver::Version::parse(&asset.release)? < semver::Version::parse(&installed.release)? {
            return Ok(Some((installed.release, None)));
        }
    }
    Ok(Some((installed.release, remote.map(|asset| asset.release))))
}

/// Identify a manual executable by host, byte count and SHA-256 alone.
/// A missing or unknown selection is an error. Never run it to probe a version.
pub fn check_local_version(
    path: &Path,
    control: &Control<'_>,
) -> Result<Option<(String, Option<String>)>> {
    local_version(path, control, PINS, || latest(control)).map(Some)
}

fn local_version(
    path: &Path,
    control: &Control<'_>,
    pins: &[Pin],
    lookup: impl FnOnce() -> Result<Asset>,
) -> Result<(String, Option<String>)> {
    active(control)?;
    let target = ma_store::host_target()?;
    ensure!(
        path.is_absolute()
            && !path
                .components()
                .any(|c| c == std::path::Component::ParentDir),
        "Select an absolute MA Client path"
    );
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        ensure!(
            matches!(path.components().next(), Some(Component::Prefix(p))
                if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
                && !path.components().any(
                    |c| matches!(c, Component::Normal(s) if s.to_string_lossy().contains(':'))
                ),
            "Select a local MA Client file"
        );
    }
    crate::space::existing_directory(path.parent().context("Choose an MA Client file")?)?;
    let file = snapshot(path)?;
    ensure!(
        (1..=trust::MAX_CLIENT_BYTES).contains(&file.1),
        "Invalid MA Client size"
    );
    let digest = crate::fingerprint(path, control)?;
    active(control)?;
    let remote = lookup().ok();
    active(control)?;
    ensure!(
        snapshot(path)? == file,
        "MA Client changed during verification"
    );
    let release = remote
        .as_ref()
        .filter(|asset| {
            asset.target == target && asset.size == digest.size && asset.sha256 == digest.sha256
        })
        .map(|asset| asset.release.as_str())
        .or_else(|| {
            pins.iter()
                .find(|pin| {
                    pin.target == target && pin.size == digest.size && pin.digest == digest.sha256
                })
                .map(|pin| pin.release)
        })
        .context("Unrecognized MA Client executable")?
        .to_owned();
    Ok((release, remote.map(|asset| asset.release)))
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
