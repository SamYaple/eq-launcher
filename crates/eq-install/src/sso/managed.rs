//! Launch the verified, portable proxy without taking over its configuration.
use super::*;
use crate::{Control, proxy_install};
use std::sync::atomic::Ordering;

fn managed_command(exe: &Path, background: bool) -> Result<Command> {
    let dir = exe.parent().context("Missing proxy directory.")?;
    let mut cmd = crate::independent_command(exe);
    cmd.current_dir(dir);
    // A missing or empty file needs visible setup. Only inspect metadata as
    // a window preference. Credentials and routing belong to the proxy.
    if background
        && fs::symlink_metadata(dir.join("proxyconfig.ini"))
            .is_ok_and(|m| m.is_file() && !linked(&m) && m.len() > 0)
    {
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
    let dir = exe.parent().context("Missing proxy directory.")?;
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
    let mut cmd = managed_command(exe, background)?;
    ensure!(!control.cancel.load(Ordering::Relaxed), "Cancelled");
    cmd.spawn()
        .map(Some)
        .context("Cannot start P99 Login Proxy.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn first_launch_stays_visible_and_only_tray_requests_check_metadata() -> Result<()> {
        let root = tempfile::tempdir()?;
        let exe = root.path().join(proxy_install::executable_name());
        let config = root.path().join("proxyconfig.ini");
        let command = managed_command(&exe, true)?;
        assert_eq!(command.get_program(), exe);
        assert_eq!(command.get_current_dir(), Some(root.path()));
        assert_eq!(command.get_args().count(), 0);
        assert!(!config.exists());

        fs::write(&config, [])?;
        assert_eq!(managed_command(&exe, true)?.get_args().count(), 0);
        let opaque = b"\xff\x00";
        fs::write(&config, opaque)?;
        assert!(managed_command(&exe, true)?.get_args().eq(["--background"]));
        assert_eq!(managed_command(&exe, false)?.get_args().count(), 0);
        assert_eq!(fs::read(&config)?, opaque);
        Ok(())
    }

    #[test]
    fn missing_renamed_or_unverified_executables_are_never_approved() -> Result<()> {
        let root = tempfile::tempdir()?;
        let exe = root.path().join(proxy_install::executable_name());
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
