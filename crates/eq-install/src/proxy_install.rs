//! Verified, first-time installation of the pinned proxy release. The approved
//! destination must remain absent. No command is executed by this module.
use crate::titanium::fetch::Pace;
use crate::{Control, fingerprint, manifest::validate_path, space, transfers::Settings};
use anyhow::{Context, Result, ensure};
use reqwest::{
    StatusCode, Url,
    blocking::{Client, Response},
    header, redirect,
};
use same_file::Handle;
use std::{
    fs::{self, File},
    io::{BufReader, ErrorKind, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use zip::{CompressionMethod, ZipArchive};

#[cfg(test)]
mod tests;

const RELEASE: &str = "https://github.com/eq-p99-tools/p99-login-proxy/releases/download/v2.0.1";
const MEMBER: &str = "P99LoginProxy-2.0.1.exe";

#[derive(Clone, Debug)]
struct Asset {
    name: &'static str,
    size: u64,
    sha256: String,
}

#[derive(Clone, Debug)]
struct Release {
    package: Asset,
    executable: Asset,
    zipped: bool,
}

/// Stable filename inside the portable installation folder.
pub fn executable_name() -> &'static str {
    if cfg!(windows) {
        "P99LoginProxy.exe"
    } else {
        "P99LoginProxy.AppImage"
    }
}

fn release() -> Result<Release> {
    ensure!(
        cfg!(target_arch = "x86_64"),
        "The proxy requires x86-64 Windows or Linux"
    );
    if cfg!(windows) {
        Ok(Release {
            package: Asset {
                name: "P99LoginProxy-2.0.1.zip",
                size: 9_117_752,
                sha256: "5cfe27f2da0976dfb341ec575c8f9c5f61c6cee959bfca62dcbae9e59f782509".into(),
            },
            executable: Asset {
                name: executable_name(),
                size: 22_595_072,
                sha256: "488158fc0d956344174c362ee2d41096d9b14ee10e1854eff984fa9cd8ad88c6".into(),
            },
            zipped: true,
        })
    } else if cfg!(target_os = "linux") {
        let package = Asset {
            name: "P99LoginProxy-2.0.1-x86_64.AppImage",
            size: 87_271_928,
            sha256: "1d1c64a79c34c29a8dd0ce5a75910102f55707ee71abfa3b8d4a06be6b4e26f2".into(),
        };
        Ok(Release {
            executable: Asset {
                name: executable_name(),
                ..package.clone()
            },
            package,
            zipped: false,
        })
    } else {
        anyhow::bail!("The proxy requires x86-64 Windows or Linux")
    }
}

/// An immutable proposal to create a new portable installation.
#[derive(Clone, Debug)]
pub struct Plan {
    destination: PathBuf,
    parent: PathBuf,
    identity: Arc<Handle>,
    local: Option<PathBuf>,
    release: Release,
    budgets: Vec<space::VolumeBudget>,
}

impl Plan {
    pub fn budgets(&self) -> &[space::VolumeBudget] {
        &self.budgets
    }
    pub fn destination(&self) -> &Path {
        &self.destination
    }
    pub fn package_name(&self) -> &str {
        self.release.package.name
    }

    fn recheck(&self) -> Result<()> {
        space::existing_directory(&self.parent)?;
        ensure!(
            Handle::from_path(&self.parent)? == *self.identity,
            "Proxy destination parent changed"
        );
        match fs::symlink_metadata(&self.destination) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
            Ok(_) => anyhow::bail!("Choose a new proxy folder. Destination already exists."),
        }
    }

    fn budget(&self, include_package: bool) -> Result<Vec<space::VolumeBudget>> {
        let allocation = |bytes| space::Allocation {
            directory: self.parent.clone(),
            bytes,
            present: 0,
        };
        let mut cost = space::Plan {
            additions: vec![allocation(self.release.executable.size), allocation(0)],
            ..Default::default()
        };
        if include_package {
            cost.zip.push(allocation(self.release.package.size));
            cost.scratch.push(allocation(0));
        }
        space::check(&cost)
    }
}

fn check_local(path: &Path, package: &Asset) -> Result<()> {
    space::existing_directory(path.parent().context("Missing package directory")?)?;
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "Redirected proxy package"
        );
    }
    ensure!(
        meta.is_file() && meta.len() == package.size,
        "Expected a regular file matching {}",
        package.name
    );
    Ok(())
}

/// Only a missing directory permits a fresh automatic install. Leave partial
/// installs, other versions and any existing user settings untouched.
pub fn existing(destination: &Path, control: &Control<'_>) -> Result<Option<PathBuf>> {
    verified_copy(destination, &release()?.executable, control)
}

fn verified_copy(
    destination: &Path,
    asset: &Asset,
    control: &Control<'_>,
) -> Result<Option<PathBuf>> {
    match fs::symlink_metadata(destination) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.into()),
        Ok(_) => {}
    }
    let exe = destination.join(asset.name);
    check_local(&exe, asset)?;
    let observed = fingerprint(&exe, control)?;
    ensure!(
        observed.size == asset.size && observed.sha256 == asset.sha256,
        "The installed proxy does not match the pinned release"
    );
    Ok(Some(exe))
}

/// Check the location, local package size and space without writing or downloading.
/// The SHA-256 pin is enforced on a fresh private copy before opening the package.
pub fn preview(destination: &Path, local_package: Option<&Path>) -> Result<Plan> {
    prepare(destination, local_package, release()?)
}

fn prepare(destination: &Path, local: Option<&Path>, release: Release) -> Result<Plan> {
    validate_path(
        destination
            .file_name()
            .and_then(|s| s.to_str())
            .context("Choose a new proxy folder")?,
    )?;
    ensure!(
        !destination.components().any(|c| c == Component::ParentDir),
        "Invalid proxy destination"
    );
    let destination = std::path::absolute(destination)?;
    ensure!(
        !destination.ancestors().any(|p| p
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case(".git"))),
        "Cannot install under repository metadata"
    );
    let parent = space::existing_directory(
        destination
            .parent()
            .context("Choose an existing parent folder")?,
    )?;
    let local = local.map(std::path::absolute).transpose()?;
    if let Some(path) = &local {
        check_local(path, &release.package)?;
    }
    let mut plan = Plan {
        destination,
        identity: Arc::new(Handle::from_path(&parent)?),
        parent,
        local,
        release,
        budgets: vec![],
    };
    plan.recheck()?;
    plan.budgets = plan.budget(true)?;
    Ok(plan)
}

fn permitted(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some(
                "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            )
        )
}

fn request(asset: &Asset) -> Result<Response> {
    #[allow(
        deprecated,
        reason = "Use the same configured TLS provider as the other launcher downloads"
    )]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder()
        .https_only(true)
        .no_proxy()
        .referer(false)
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(25))
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() <= 5 && permitted(attempt.url()) {
                attempt.follow()
            } else {
                attempt.error("Refused proxy package redirect")
            }
        }))
        .build()?;
    let response = client
        .get(format!("{RELEASE}/{}", asset.name))
        .header(header::ACCEPT_ENCODING, "identity")
        .send()
        .map_err(|e| e.without_url())?;
    ensure!(
        response.status() == StatusCode::OK,
        "Proxy package download returned HTTP {}",
        response.status()
    );
    let headers = response.headers();
    ensure!(
        !headers.contains_key(header::CONTENT_RANGE)
            && headers
                .get(header::CONTENT_ENCODING)
                .is_none_or(|v| v == "identity"),
        "Unexpected proxy response encoding or range"
    );
    if let Some(length) = headers.get(header::CONTENT_LENGTH) {
        ensure!(
            length.to_str()?.parse::<u64>()? == asset.size,
            "Unexpected proxy package length"
        );
    }
    Ok(response)
}

fn active(control: &Control<'_>) -> Result<()> {
    ensure!(
        !control.cancel.load(Ordering::Relaxed),
        "Proxy installation cancelled"
    );
    Ok(())
}

fn copy_verified(
    mut source: impl Read,
    path: &Path,
    asset: &Asset,
    rate: Option<u64>,
    offset: usize,
    total: usize,
    control: &Control<'_>,
) -> Result<()> {
    active(control)?;
    let mut out = File::create_new(path)?;
    let mut pace = Pace::new(rate)?;
    let mut buffer = vec![0u8; 128 * 1024];
    let length = usize::try_from(asset.size)?;
    let mut done = 0;
    while done < length {
        let request = pace.limit(control, buffer.len().min(length - done), std::thread::sleep)?;
        let n = source.read(&mut buffer[..request])?;
        ensure!(n != 0, "Truncated proxy package or executable");
        pace.charge(n);
        out.write_all(&buffer[..n])?;
        done += n;
        (control.progress)(offset + done, total);
    }
    active(control)?;
    // A nonempty read at EOF also triggers the ZIP reader's CRC check.
    ensure!(
        source.read(&mut [0])? == 0,
        "Oversized proxy package or executable"
    );
    out.sync_all()?;
    drop(out);
    let observed = fingerprint(path, control)?;
    ensure!(
        observed.size == asset.size && observed.sha256 == asset.sha256,
        "Failed SHA-256 verification for {}",
        asset.name
    );
    Ok(())
}

fn windows_member(mut file: File) -> Result<ZipArchive<BufReader<File>>> {
    // The pinned ZIP is a single-member ZIP32 archive without a comment.
    // Check the raw count because ZipArchive can coalesce identical names.
    file.seek(SeekFrom::End(-22))?;
    let mut footer = [0; 22];
    file.read_exact(&mut footer)?;
    ensure!(
        &footer[..12] == b"PK\x05\x06\0\0\0\0\x01\0\x01\0" && footer[20..] == [0; 2],
        "Expected exactly one proxy ZIP member"
    );
    let mut header = [0; 30];
    file.rewind()?;
    file.read_exact(&mut header)?;
    let mut name = [0; MEMBER.len()];
    file.read_exact(&mut name)?;
    ensure!(
        &header[..4] == b"PK\x03\x04"
            && u16::from_le_bytes([header[26], header[27]]) as usize == name.len()
            && name == MEMBER.as_bytes(),
        "Invalid local proxy ZIP header"
    );
    file.rewind()?;
    let archive = ZipArchive::new(BufReader::new(file))?;
    ensure!(
        archive.len() == 1 && archive.offset() == 0,
        "Expected one proxy ZIP entry"
    );
    Ok(archive)
}

fn unpack(
    package: &Path,
    executable: &Path,
    release: &Release,
    total: usize,
    control: &Control<'_>,
) -> Result<()> {
    let file = File::open(package)?;
    let offset = usize::try_from(release.package.size)?;
    let payload = &release.executable;
    if release.zipped {
        let mut archive = windows_member(file)?;
        let member = archive.by_index(0)?;
        ensure!(
            member.name_raw() == MEMBER.as_bytes()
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
                && member.size() == payload.size,
            "Unexpected proxy ZIP executable"
        );
        copy_verified(member, executable, payload, None, offset, total, control)?;
    } else {
        copy_verified(file, executable, payload, None, offset, total, control)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(executable, fs::Permissions::from_mode(0o755))?;
        }
    }
    Ok(())
}

fn publish(payload: &Path, destination: &Path) -> Result<()> {
    #[cfg(target_os = "linux")]
    rustix::fs::renameat_with(
        rustix::fs::CWD,
        payload,
        rustix::fs::CWD,
        destination,
        rustix::fs::RenameFlags::NOREPLACE,
    )?;
    #[cfg(windows)]
    tempfile::TempPath::try_from_path(payload)?.persist_noclobber(destination)?;
    #[cfg(not(any(windows, target_os = "linux")))]
    anyhow::bail!("Proxy installation requires Windows or Linux");
    Ok(())
}

// Only publish the expected executable. In particular, do not carry along
// config or libraries added to the staged directory during the transfer.
fn check_payload(payload: &Path, executable: &Asset) -> Result<()> {
    space::existing_directory(payload)?;
    let mut files = fs::read_dir(payload)?;
    let file = files.next().context("Missing proxy executable")??;
    ensure!(
        file.file_name() == executable.name && files.next().is_none(),
        "Unexpected staged proxy files"
    );
    check_local(&file.path(), executable)
}

/// Install the approved package in a new folder. Only downloads are rate-limited.
/// The returned executable is never launched here.
pub fn install(
    plan: &Plan,
    max_download_mb_per_sec: u32,
    control: &Control<'_>,
) -> Result<PathBuf> {
    active(control)?;
    let settings = Settings {
        max_download_mb_per_sec,
        ..Settings::default()
    };
    settings.validate()?;
    plan.recheck()?;
    plan.budget(true)?;
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let temp = builder
        .prefix(".eq-launcher-proxy-")
        .tempdir_in(&plan.parent)?;
    let package = temp.path().join("package");
    let asset = &plan.release.package;
    let total = usize::try_from(asset.size + plan.release.executable.size)?;
    (control.progress)(0, total);
    active(control)?;
    if let Some(path) = &plan.local {
        check_local(path, asset)?;
        copy_verified(File::open(path)?, &package, asset, None, 0, total, control)?;
    } else {
        copy_verified(
            request(asset)?,
            &package,
            asset,
            settings.bytes_per_second(),
            0,
            total,
            control,
        )?;
    }
    active(control)?;
    plan.recheck()?;
    plan.budget(false)?;
    let payload = temp.path().join("payload");
    fs::create_dir(&payload)?;
    let name = plan.release.executable.name;
    unpack(&package, &payload.join(name), &plan.release, total, control)?;
    check_payload(&payload, &plan.release.executable)?;
    plan.recheck()?;
    active(control)?;
    publish(&payload, &plan.destination)?;
    Ok(plan.destination.join(name))
}
