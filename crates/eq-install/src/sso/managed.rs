//! Launch the verified, portable proxy without taking over its configuration.
use super::*;
use crate::{Control, proxy_install};
use std::sync::atomic::Ordering;

fn managed_command(exe: &Path, background: bool, config: Option<&Path>) -> Result<Command> {
    let dir = directory(exe)?;
    let mut cmd = crate::independent_command(exe);
    cmd.current_dir(dir);
    // A missing or empty file needs visible setup. Only inspect metadata as
    // a window preference. Credentials and routing belong to the proxy.
    if background && config.is_some_and(|path| regular_file(path).is_ok_and(|m| m.len() > 0)) {
        cmd.arg("--background");
    }
    Ok(cmd)
}

fn verify(exe: &Path, control: &Control<'_>) -> Result<()> {
    ensure!(
        exe.file_name() == Some(std::ffi::OsStr::new(proxy_install::executable_name())),
        "Expected the installed P99 Login Proxy."
    );
    regular_file(exe)?;
    let dir = directory(exe)?;
    ensure!(
        proxy_install::existing(dir, control)?.as_deref() == Some(exe),
        "Cannot verify the installed P99 Login Proxy."
    );
    Ok(())
}

/// Spawn the verified proxy independently, or return `None` if a proxy was
/// already detected. A running process is a duplicate guard only. Neither
/// outcome guarantees login readiness. A configured proxy may itself launch
/// EverQuest even in the foreground. Keep and poll the child to reap its exit.
pub fn start_managed(exe: &Path, background: bool, control: &Control<'_>) -> Result<Option<Child>> {
    let _guard = START
        .lock()
        .map_err(|_| anyhow::anyhow!("Check the existing proxy window."))?;
    ensure!(!control.cancel.load(Ordering::Relaxed), "Cancelled");
    proxy_install::require_supported()?;
    if detected()? {
        return Ok(None);
    }
    verify(exe, control)?;
    let config = config_path(exe).ok();
    let mut cmd = managed_command(exe, background, config.as_deref())?;
    ensure!(!control.cancel.load(Ordering::Relaxed), "Cancelled");
    cmd.spawn()
        .map(Some)
        .context("Cannot start P99 Login Proxy.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn fixture(root: &Path) -> Result<PathBuf> {
        let exe = root.join(if cfg!(target_os = "macos") {
            MAC_EXE
        } else {
            proxy_install::executable_name()
        });
        fs::create_dir_all(exe.parent().unwrap())?;
        Ok(exe)
    }

    #[test]
    fn first_launch_stays_visible_and_only_tray_requests_check_metadata() -> Result<()> {
        let root = tempfile::tempdir()?;
        let base = root.path().canonicalize()?;
        let exe = fixture(&base)?;
        let config = if cfg!(target_os = "macos") {
            mac_config(&base.join("Home"))
        } else {
            config_path(&exe)?
        };
        fs::create_dir_all(config.parent().unwrap())?;
        let build = |background| managed_command(&exe, background, Some(&config));
        let command = build(true)?;
        assert_eq!(command.get_program(), exe);
        assert_eq!(command.get_current_dir(), Some(base.as_path()));
        assert_eq!(command.get_args().count(), 0);
        assert!(!config.exists());

        fs::write(&config, [])?;
        assert_eq!(build(true)?.get_args().count(), 0);
        let opaque = b"\xff\x00";
        fs::write(&config, opaque)?;
        assert!(build(true)?.get_args().eq(["--background"]));
        assert_eq!(build(false)?.get_args().count(), 0);
        assert_eq!(fs::read(&config)?, opaque);
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn bundle_config_does_not_hide_first_setup() -> Result<()> {
        let root = tempfile::tempdir()?;
        let base = root.path().canonicalize()?;
        let exe = fixture(&base)?;
        fs::write(exe.with_file_name("proxyconfig.ini"), "unrelated")?;
        fs::write(base.join("proxyconfig.ini"), "unrelated")?;
        let shared = mac_config(&base.join("Home"));
        assert_eq!(
            managed_command(&exe, true, Some(&shared))?
                .get_args()
                .count(),
            0
        );
        assert_eq!(managed_command(&exe, true, None)?.get_args().count(), 0);
        assert!(!shared.exists());
        assert!(managed_command(&base.join("P99LoginProxy"), true, None).is_err());
        Ok(())
    }

    #[test]
    fn missing_renamed_or_unverified_executables_are_never_approved() -> Result<()> {
        let root = tempfile::tempdir()?;
        let base = root.path().canonicalize()?;
        let exe = fixture(&base)?;
        let cancel = AtomicBool::new(false);
        let control = Control {
            cancel: &cancel,
            progress: &|_, _| {},
        };
        assert!(verify(&exe, &control).is_err());
        fs::write(&exe, b"synthetic")?;
        assert!(verify(&exe, &control).is_err());
        let renamed = root.path().join("Other.exe");
        fs::rename(&exe, &renamed)?;
        assert!(verify(&renamed, &control).is_err());
        cancel.store(true, Ordering::Relaxed);
        assert!(
            start_managed(&exe, true, &control)
                .unwrap_err()
                .to_string()
                .contains("Cancelled")
        );
        Ok(())
    }
}
