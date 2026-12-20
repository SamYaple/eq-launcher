//! GitHub's latest stable release is authoritative for proxy self-updates.
//! The local receipt is trusted launcher state outside the proxy folder.
//! Never learn an executable hash from a self-reported version or sidecar.
use super::*;
use crate::{
    Fingerprint,
    preferences::{self, Preference},
};
use semver::Version;
use serde::{Deserialize, Serialize};

const REPO: &str = "https://github.com/eq-p99-tools/p99-login-proxy/releases";
const LIMIT: u64 = 128 << 20;
const SUMS_LIMIT: usize = 4096;

#[derive(Debug)]
struct Package {
    version: String,
    name: String,
    digest: String,
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

// Require the Windows and Linux entries at one stable version. Additional
// platforms may appear in any order but can never supply either download.
fn parse(sums: &[u8], windows: bool) -> Result<Package> {
    ensure!(sums.len() <= SUMS_LIMIT, "Oversized proxy checksums");
    let mut result = None;
    let mut shared_version = None;
    let mut seen = [false; 2];
    let mut names = std::collections::BTreeSet::new();
    for line in std::str::from_utf8(sums)?.lines() {
        let (hash, name) = line.split_once("  ").context("Expected a proxy checksum")?;
        ensure!(digest(hash), "Invalid proxy package checksum");
        ensure!(
            name.len() <= 160
                && !name.contains("..")
                && name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
                && names.insert(name.to_ascii_lowercase()),
            "Invalid or duplicate proxy asset"
        );
        let inner = name
            .strip_prefix("P99LoginProxy-")
            .context("Unexpected proxy asset")?;
        let (version, platform) = if let Some(version) = inner.strip_suffix("-x86_64.AppImage") {
            (version, Some(false))
        } else if let Some(mac) = inner
            .strip_suffix(".dmg")
            .or_else(|| inner.strip_suffix(".app.tar.gz"))
        {
            (mac.split('-').next().unwrap_or_default(), None)
        } else if let Some(zip) = inner.strip_suffix(".zip") {
            if let Some((version, extra)) = zip.split_once('-')
                && (extra.starts_with("macos") || extra.starts_with("darwin"))
            {
                (version, None)
            } else {
                (zip, Some(true))
            }
        } else {
            anyhow::bail!("Unexpected proxy asset")
        };
        crate::trust::validate_release(version, "stable")?;
        ensure!(
            Version::parse(version)? >= Version::parse(VERSION)?,
            "Older proxy release"
        );
        if let Some(zip) = platform {
            ensure!(!seen[zip as usize], "Duplicate proxy asset");
            seen[zip as usize] = true;
        }
        if platform == Some(windows) {
            result = Some(Package {
                version: version.into(),
                name: name.into(),
                digest: hash.into(),
            });
        }
        ensure!(
            shared_version
                .replace(version)
                .is_none_or(|previous| previous == version),
            "Mismatched proxy versions"
        );
    }
    ensure!(
        seen == [true, true],
        "Expected both official proxy checksums"
    );
    result.context("Missing platform package")
}

fn latest(rate: Option<u64>, control: &Control<'_>) -> Result<Option<Package>> {
    active(control)?;
    let mut source = match crate::github::request(
        &format!("{REPO}/latest/download/SHA256SUMS"),
        SUMS_LIMIT as u64,
        false,
    ) {
        Ok(response) => response,
        Err(e)
            if e.downcast_ref::<reqwest::Error>()
                .is_some_and(|e| e.is_connect() || e.is_timeout()) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    let mut buf = [0; SUMS_LIMIT + 1];
    let mut pace = Pace::new(rate)?;
    loop {
        let limit = pace.limit(control, buf.len() - bytes.len(), std::thread::sleep)?;
        let n = source.read(&mut buf[..limit])?;
        if n == 0 {
            break;
        }
        pace.charge(n, control)?;
        bytes.extend_from_slice(&buf[..n]);
        ensure!(bytes.len() <= SUMS_LIMIT, "Oversized proxy checksums");
    }
    parse(&bytes, cfg!(windows)).map(Some)
}

#[derive(Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    version: String,
    executable: Fingerprint,
}

impl Preference for Receipt {
    const MAX_BYTES: u64 = 1024;
    fn validate(&self) -> Result<()> {
        crate::trust::validate_release(&self.version, "stable")?;
        ensure!(
            Version::parse(&self.version)? > Version::parse(VERSION)?
                && (1..=LIMIT).contains(&self.executable.size)
                && digest(&self.executable.sha256),
            "Invalid proxy release receipt"
        );
        Ok(())
    }
}

fn receipt_path(config: &Path, exe: &Fingerprint) -> PathBuf {
    config
        .join("verified-proxies")
        .join(format!("{}.json", exe.sha256))
}

fn observed(destination: &Path, control: &Control<'_>) -> Result<Fingerprint> {
    active(control)?;
    space::existing_directory(destination)?;
    let exe = destination.join(executable_name());
    let size = fs::symlink_metadata(&exe)
        .context("Missing proxy executable. Existing files preserved.")?
        .len();
    ensure!((1..=LIMIT).contains(&size), "Unexpected proxy size");
    maintenance::regular(&exe, size)?;
    fingerprint(&exe, control)
}

fn verified_receipt(config: &Path, exe: &Fingerprint) -> Result<Receipt> {
    let receipt = preferences::load::<Receipt>(&receipt_path(config, exe))?
        .context("Unrecognized proxy executable. Verify this release online first.")?;
    ensure!(
        exe == &receipt.executable,
        "The proxy changed. Verify it online first."
    );
    Ok(receipt)
}

pub(super) fn cached(destination: &Path, config: &Path, control: &Control<'_>) -> Result<PathBuf> {
    verified_receipt(config, &observed(destination, control)?)?;
    Ok(destination.join(executable_name()))
}

/// Read-only scan. Missing files return None. Unknown executables fail before
/// any network request. A verified local version can still be shown when
/// GitHub's latest checksum list is unavailable or inconsistent.
pub fn check_version(
    root: &Path,
    control: &Control<'_>,
) -> Result<Option<(String, Option<String>)>> {
    check_with(root, control, &release()?, crate::config_dir, || {
        let settings = crate::transfers::load(&crate::transfer_settings_path()?)?;
        latest(settings.bytes_per_second(), control)
    })
}

fn check_with(
    root: &Path,
    control: &Control<'_>,
    pinned: &Release,
    config: impl FnOnce() -> Result<PathBuf>,
    fetch: impl FnOnce() -> Result<Option<Package>>,
) -> Result<Option<(String, Option<String>)>> {
    active(control)?;
    space::existing_directory(root)?;
    match fs::symlink_metadata(root.join(executable_name())) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        entry => {
            entry?;
        }
    }
    let local = observed(root, control)?;
    let installed =
        if local.size == pinned.executable.size && local.sha256 == pinned.executable.sha256 {
            VERSION.to_owned()
        } else {
            verified_receipt(&config()?, &local)?.version
        };
    active(control)?;
    // A failed metadata lookup must never turn a recognized installation
    // into an unknown one. Only trust the canonical platform assets.
    let version = Version::parse(&installed)?;
    let remote = fetch().ok().flatten().filter(|package| {
        if package.version == VERSION {
            return installed == VERSION
                && package.name == pinned.package.name
                && package.digest == pinned.package.sha256;
        }
        if package.version == installed {
            return pinned.zipped || package.digest == local.sha256;
        }
        Version::parse(&package.version).is_ok_and(|v| v > version)
    });
    active(control)?;
    ensure!(
        observed(root, control)? == local,
        "Proxy changed during the version check. Verify again."
    );
    Ok(Some((installed, remote.map(|package| package.version))))
}

fn budget(parent: &Path, package: u64, executable: u64, config: Option<&Path>) -> Result<()> {
    let cost = |bytes| space::Allocation {
        directory: parent.to_path_buf(),
        bytes,
        present: 0,
    };
    let mut plan = space::Plan {
        zip: vec![cost(package)],
        additions: vec![cost(executable)],
        scratch: vec![cost(0); 2],
        ..Default::default()
    };
    if let Some(config) = config {
        let mut existing = config;
        while !existing.try_exists()? {
            existing = existing.parent().context("Missing proxy settings volume")?;
        }
        for bytes in [0, 0, Receipt::MAX_BYTES] {
            plan.additions.push(space::Allocation {
                directory: existing.to_path_buf(),
                bytes,
                present: 0,
            });
        }
    }
    space::check(&plan)?;
    Ok(())
}

fn extract(
    package: &Path,
    exe: &Path,
    version: &str,
    windows: bool,
    control: &Control<'_>,
) -> Result<()> {
    if !windows {
        fs::rename(package, exe)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(exe, fs::Permissions::from_mode(0o755))?;
        }
        return Ok(());
    }
    let name = format!("P99LoginProxy-{version}.exe");
    let mut archive = windows_member(File::open(package)?, &name)?;
    let mut member = archive.by_index(0)?;
    ensure!(
        member.name_raw() == name.as_bytes()
            && member.header_start() == 0
            && member.is_file()
            && !member.encrypted()
            && member
                .unix_mode()
                .is_none_or(|mode| matches!(mode & 0o170000, 0 | 0o100000))
            && matches!(
                member.compression(),
                CompressionMethod::Stored | CompressionMethod::Deflated
            )
            && (1..=LIMIT).contains(&member.size()),
        "Unexpected proxy ZIP executable"
    );
    let mut out = File::create_new(exe)?;
    let mut buf = vec![0; 128 * 1024];
    let mut remaining = member.size();
    while remaining > 0 {
        active(control)?;
        let n = buf.len().min(remaining as usize);
        member.read_exact(&mut buf[..n])?;
        out.write_all(&buf[..n])?;
        remaining -= n as u64;
    }
    ensure!(
        member.read(&mut [0])? == 0,
        "Unexpected proxy executable size"
    );
    out.sync_all()?;
    Ok(())
}

// The proxy detects EQ beside its own executable. Bind publication to the
// selected existing game directory and never replace a pre-existing file.
struct Destination<'a> {
    folder: &'a Path,
    identity: Handle,
    previous: Option<Fingerprint>,
}

impl<'a> Destination<'a> {
    fn open(folder: &'a Path, control: &Control<'_>) -> Result<Self> {
        active(control)?;
        ensure!(
            folder.is_absolute()
                && folder.file_name().is_some()
                && !folder.components().any(|c| c == Component::ParentDir)
                && !folder.ancestors().any(|p| p
                    .file_name()
                    .is_some_and(|n| n.eq_ignore_ascii_case(".git"))),
            "Choose an existing game directory"
        );
        let identity = Handle::from_path(space::existing_directory(folder)?)?;
        let previous = match fs::symlink_metadata(folder.join(executable_name())) {
            Ok(_) => Some(observed(folder, control)?),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        Ok(Self {
            folder,
            identity,
            previous,
        })
    }

    fn finish(
        &self,
        payload: &Path,
        verified: &Fingerprint,
        control: &Control<'_>,
    ) -> Result<PathBuf> {
        active(control)?;
        ensure!(
            Handle::from_path(space::existing_directory(self.folder)?)? == self.identity,
            "Game directory changed"
        );
        let exe = self.folder.join(executable_name());
        if let Some(before) = &self.previous {
            ensure!(
                before == verified && observed(self.folder, control)? == *before,
                "Existing proxy differs from the latest official release. Files preserved."
            );
        } else {
            tempfile::TempPath::try_from_path(payload.join(executable_name()))?
                .persist_noclobber(&exe)?;
        }
        Ok(exe)
    }
}

fn qualify<R: Read>(
    dest: &Destination<'_>,
    config: &Path,
    package: &Package,
    rate: Option<u64>,
    control: &Control<'_>,
    fetch: impl FnOnce() -> Result<(u64, R)>,
) -> Result<PathBuf> {
    let pinned = release()?;
    let current = package.version == VERSION;
    if current {
        ensure!(
            package.name == pinned.package.name && package.digest == pinned.package.sha256,
            "GitHub checksums conflict with the launcher's proxy pin"
        );
        ensure!(
            dest.previous.is_none(),
            "Existing proxy does not match the official release. Files preserved."
        );
    }
    let config_volume = (!current).then_some(config);
    let output = if current {
        pinned.executable.size
    } else {
        LIMIT
    };
    let archive = if current { pinned.package.size } else { LIMIT };
    active(control)?;
    budget(dest.folder, archive, output, config_volume)?;
    let work = tempfile::Builder::new()
        .prefix(".eq-launcher-verified-proxy-")
        .tempdir_in(dest.folder)?;
    let raw = work.path().join("package");
    let (size, body) = fetch()?;
    ensure!(
        (1..=archive).contains(&size) && (!current || size == archive),
        "Invalid proxy archive size"
    );
    let asset = Asset {
        name: "GitHub proxy package",
        size,
        sha256: package.digest.clone(),
    };
    copy_verified(body, &raw, &asset, rate, 0, size as usize, control)?;
    budget(dest.folder, 0, output, config_volume)?;
    let payload = work.path().join("payload");
    fs::create_dir(&payload)?;
    extract(
        &raw,
        &payload.join(executable_name()),
        &package.version,
        package.name.ends_with(".zip"),
        control,
    )?;
    let verified = observed(&payload, control)?;
    if current {
        ensure!(
            verified.size == pinned.executable.size && verified.sha256 == pinned.executable.sha256,
            "Proxy executable conflicts with the launcher pin"
        );
    }
    check_payload(
        &payload,
        &Asset {
            name: executable_name(),
            size: verified.size,
            sha256: verified.sha256.clone(),
        },
    )?;
    budget(dest.folder, 0, 0, config_volume)?;
    let exe = dest.finish(&payload, &verified, control)?;
    ensure!(
        observed(dest.folder, control)? == verified,
        "Proxy changed during verification"
    );
    if !current {
        let path = receipt_path(config, &verified);
        preferences::save(
            &path,
            &Receipt {
                version: package.version.clone(),
                executable: verified,
            },
        )?;
    }
    Ok(exe)
}

/// Worker-only setup in an existing EQ folder. The proxy manages its own
/// updates. Verify a changed executable once against the latest GitHub package.
/// Never execute a download or inspect proxy settings.
pub fn managed(
    destination: &Path,
    max_download_mb_per_sec: u32,
    control: &Control<'_>,
) -> Result<PathBuf> {
    require_supported()?;
    let dest = Destination::open(destination, control)?;
    if dest.previous.is_some()
        && let Ok(Some(exe)) = existing(destination, control)
    {
        return Ok(exe);
    }
    let settings = Settings {
        max_download_mb_per_sec,
        ..Settings::default()
    };
    settings.validate()?;
    let rate = settings.bytes_per_second();
    budget(dest.folder, 0, 0, None)?;
    let package = match latest(rate, control)? {
        Some(package) => package,
        None => {
            ensure!(
                dest.previous.is_none(),
                "Cannot verify the changed proxy. Try again online."
            );
            let pinned = release()?.package;
            Package {
                version: VERSION.into(),
                name: pinned.name.into(),
                digest: pinned.sha256,
            }
        }
    };
    qualify(
        &dest,
        &crate::config_dir()?,
        &package,
        rate,
        control,
        || {
            let url = format!("{REPO}/download/v{}/{}", package.version, package.name);
            let response = crate::github::request(&url, LIMIT, false)?;
            let size = response
                .content_length()
                .context("Missing proxy package length")?;
            Ok((size, response))
        },
    )
}

#[cfg(all(test, target_arch = "x86_64", any(windows, target_os = "linux")))]
mod tests;
