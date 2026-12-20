//! Coordinate an existing, user-trusted portable P99 Login Proxy.
//!
//! Never infer readiness from process status, elapsed time or an occupied port.
//! Only the player can confirm an existing proxy is ready for this installation.
//! This module never starts a game, edits a setting or retries a failed spawn.
//! As with local repairs, use trusted directories without concurrent writers.
//! The proxy reopens its own configuration after the final launcher check.

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata},
    io::{BufRead, BufReader, Read},
    path::{Component, Path, PathBuf},
    process::{Child, Command, Stdio},
};

#[cfg(test)]
mod tests;

/// A fingerprint for detecting changes after approval. Neither a filename nor
/// a local digest authenticates the publisher or proves release compatibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Executable {
    path: PathBuf,
    digest: [u8; 32],
}

impl Executable {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Read-only launch advice. No account data, tokens, or INI text retained.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub matches_target: bool,
    pub proxy_enabled: bool,
    pub proxy_only: bool,
    pub launch_startup: bool,
    pub launch_admin: bool,
    exe: Executable,
    target: PathBuf,
    identity: std::sync::Arc<same_file::Handle>,
}

impl Settings {
    /// Configuration eligibility only. This cannot determine runtime readiness.
    pub fn check_sso(&self) -> Result<()> {
        ensure!(
            self.matches_target,
            "Set the primary EQ directory in P99 Login Proxy to the selected installation."
        );
        ensure!(
            self.proxy_enabled,
            "Enable P99 Login Proxy in its settings."
        );
        ensure!(!self.proxy_only, "Turn off proxy-only mode to use SSO.");
        Ok(())
    }
}

fn linked(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

fn local_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return false;
        }
    }
    path.is_absolute() && !path.components().any(|c| c == Component::ParentDir)
}

fn regular_file(path: &Path) -> Result<Metadata> {
    ensure!(local_path(path), "Choose an absolute local path.");
    for dir in path
        .ancestors()
        .skip(1)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
    {
        let meta = fs::symlink_metadata(dir)?;
        ensure!(
            meta.is_dir() && !linked(&meta),
            "Choose a directory without links or reparse points."
        );
    }
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file() && !linked(&meta),
        "Choose a regular file without links or reparse points."
    );
    Ok(meta)
}

/// Validate the user-selected program without launching it or requiring a
/// configuration file. First-time setup must work without an existing INI.
pub fn validate(exe: &Path) -> Result<Executable> {
    let stem = exe
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let extension = if cfg!(windows) { "exe" } else { "AppImage" };
    ensure!(
        (stem == "p99loginproxy"
            || stem.starts_with("p99loginproxy-")
            || stem.starts_with("p99loginproxy_"))
            && stem
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
            && exe
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(extension)),
        "Choose the installed P99LoginProxy executable for this platform."
    );
    let meta =
        regular_file(exe).context("Cannot access the selected P99 Login Proxy executable.")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        ensure!(
            meta.permissions().mode() & 0o111 != 0,
            "The proxy AppImage needs execute permission."
        );
    }
    const MAX_SIZE: u64 = 512 * 1024 * 1024;
    ensure!(
        meta.len() <= MAX_SIZE,
        "Unexpectedly large P99 Login Proxy executable."
    );
    let mut input = File::open(exe)?.take(MAX_SIZE + 1);
    let mut header = [0; 4];
    input
        .read_exact(&mut header)
        .context("Incomplete P99 Login Proxy executable.")?;
    let magic: &[u8] = if cfg!(windows) { b"MZ" } else { b"\x7fELF" };
    ensure!(
        header.starts_with(magic),
        "Unexpected P99 Login Proxy executable format."
    );
    let mut hash = Sha256::new();
    hash.update(header);
    let mut buffer = vec![0; 128 * 1024];
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    ensure!(
        MAX_SIZE + 1 - input.limit() == meta.len(),
        "Proxy executable changed during inspection."
    );
    Ok(Executable {
        path: exe.to_owned(),
        digest: hash.finalize().into(),
    })
}

#[derive(Default)]
struct Options {
    directory: Option<PathBuf>,
    enabled: Option<bool>,
    proxy_only: Option<bool>,
    startup: Option<bool>,
    admin: Option<bool>,
}

const INVALID: &str = "Ambiguous proxyconfig.ini. Review and save the settings in P99 Login Proxy.";

fn flag(dest: &mut Option<bool>, raw: &str) -> Result<()> {
    ensure!(dest.is_none(), INVALID);
    *dest = Some(match raw.to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" | "on" => true,
        "false" | "no" | "0" | "off" => false,
        _ => anyhow::bail!(INVALID),
    });
    Ok(())
}

// Match v2.0.1 proxy-core/src/proxyconfig_ini.rs for the portable writer's
// DEFAULT section and implicit defaults, preserving literal Windows paths.
// Reject ambiguous forms rather than guessing how two INI readers differ.
// Never include raw input in diagnostics, even when parsing fails.
fn read_options(path: &Path) -> Result<Options> {
    const MAX_SIZE: u64 = 1024 * 1024;
    ensure!(
        regular_file(path)?.len() <= MAX_SIZE,
        "Proxy configuration exceeds 1 MiB."
    );
    let mut input = BufReader::new(File::open(path)?.take(MAX_SIZE + 1));
    let mut options = Options::default();
    let mut in_default = true;
    let mut explicit = false;
    let mut implicit = false;
    let mut buffer = String::new();
    loop {
        buffer.clear();
        if input.read_line(&mut buffer)? == 0 {
            break;
        }
        let line = buffer.trim();
        ensure!(!line.contains(['\0', '\r']), INVALID);
        if line.is_empty() || line.starts_with([';', '#']) {
            continue;
        }
        if line.starts_with('[') {
            ensure!(line.ends_with(']'), INVALID);
            let section = &line[1..line.len() - 1];
            ensure!(
                !section.trim().is_empty() && !section.contains(['[', ']']),
                INVALID
            );
            in_default = section.trim().eq_ignore_ascii_case("DEFAULT");
            if in_default {
                ensure!(section == "DEFAULT" && !explicit && !implicit, INVALID);
                explicit = true;
            }
            continue;
        }
        if !in_default {
            continue;
        }
        let (key, value) = line.split_once('=').context(INVALID)?;
        let key = key.trim();
        let value = value.trim();
        // A multiline quoted value could make later sections look like
        // assignments to only one reader. The portable writer uses plain text.
        ensure!(
            !key.contains(':') && !value.starts_with(['"', '\'']),
            INVALID
        );
        match key {
            "proxy_enabled" => flag(&mut options.enabled, value)?,
            "proxy_only" => flag(&mut options.proxy_only, value)?,
            "launch_startup" => flag(&mut options.startup, value)?,
            "launch_admin" => flag(&mut options.admin, value)?,
            "eq_directory" => {
                ensure!(options.directory.is_none(), INVALID);
                options.directory = Some(PathBuf::from(value));
            }
            _ => {
                ensure!(
                    ![
                        "proxy_enabled",
                        "proxy_only",
                        "launch_startup",
                        "launch_admin",
                        "eq_directory"
                    ]
                    .iter()
                    .any(|field| key.eq_ignore_ascii_case(field)),
                    INVALID
                );
                continue;
            }
        }
        implicit = !explicit;
    }
    ensure!(
        input.get_ref().limit() != 0,
        "Proxy configuration exceeds 1 MiB."
    );
    Ok(options)
}

/// Inspect only the primary installation and launch-related options. The
/// secondary directory cannot substitute for the active proxy installation.
pub fn inspect(exe: &Path, target: &Path) -> Result<Settings> {
    let exe = validate(exe)?;
    let options = read_options(&exe.path.with_file_name("proxyconfig.ini"))
        .context("Cannot verify proxyconfig.ini. Open P99 Login Proxy and save its settings.")?;
    ensure!(
        local_path(target) && target.is_dir(),
        "Choose an existing local EQ installation."
    );
    let matches_target = options.directory.is_some_and(|dir| {
        local_path(&dir) && same_file::is_same_file(&dir, target).unwrap_or(false)
    });
    Ok(Settings {
        matches_target,
        proxy_enabled: options.enabled.unwrap_or(true),
        proxy_only: options.proxy_only.unwrap_or(false),
        launch_startup: options.startup.unwrap_or(false),
        launch_admin: options.admin.unwrap_or(true),
        exe,
        target: target.canonicalize()?,
        identity: std::sync::Arc::new(same_file::Handle::from_path(target)?),
    })
}

fn command(exe: &Executable) -> Result<Command> {
    let mut cmd = Command::new(exe.path());
    cmd.current_dir(exe.path().parent().context("Missing proxy directory.")?)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    Ok(cmd)
}

fn foreground_command(approved: &Executable) -> Result<Command> {
    ensure!(
        &validate(approved.path())? == approved,
        "P99 Login Proxy has changed. Review it again."
    );
    command(approved)
}

/// Explicit manual handoff only. Warn before approval that the proxy can
/// launch its configured EQ game, even when this is intended only for setup.
pub fn open_settings(approved: &Executable) -> Result<Child> {
    foreground_command(approved)?
        .spawn()
        .context("Cannot open P99 Login Proxy.")
}

fn background_command(exe: &Path, target: &Path, expected: &Settings) -> Result<Command> {
    let current = inspect(exe, target)?;
    ensure!(
        &current == expected,
        "Proxy program, installation or settings changed. Review them again."
    );
    current.check_sso()?;
    if current.launch_startup {
        regular_file(&target.join("eqgame.exe"))
            .context("The proxy requires the original eqgame.exe in this installation.")?;
    }
    let mut cmd = command(&current.exe)?;
    cmd.arg("--background");
    Ok(cmd)
}

/// Call only after explicit approval for a stopped proxy. If launch_startup
/// is set, require the original client and hand off the entire Play request
/// to the proxy, even on error. Otherwise wait for user-confirmed readiness.
/// An existing instance can show its window and exit the second process.
pub fn start_background(exe: &Path, target: &Path, expected: &Settings) -> Result<Child> {
    background_command(exe, target, expected)?
        .spawn()
        .context("Cannot start P99 Login Proxy.")
}
