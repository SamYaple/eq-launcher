//! Launch the verified, portable proxy without taking over its configuration.
use super::*;
use crate::{Control, proxy_install};
use std::sync::atomic::Ordering;

fn managed_command(exe: &Path, background: bool) -> Result<Command> {
    let dir = directory(exe)?;
    let mut cmd = crate::independent_command(exe);
    cmd.current_dir(dir);
    if background {
        // Only this launcher can write to the proxy's private control pipe.
        // Closing the launcher only sends EOF, which is not a quit request.
        cmd.arg("--background")
            .env("P99_LOGIN_PROXY_CONTROL", "stdin-v1")
            .stdin(std::process::Stdio::piped());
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
    fn tray_start_never_depends_on_configuration() -> Result<()> {
        let root = tempfile::tempdir()?;
        let base = root.path().canonicalize()?;
        let exe = fixture(&base)?;
        let config = if cfg!(target_os = "macos") {
            mac_config(&base.join("Home"))
        } else {
            config_path(&exe)?
        };
        fs::create_dir_all(config.parent().unwrap())?;
        let build = |background| managed_command(&exe, background);
        let command = build(true)?;
        assert_eq!(command.get_program(), exe);
        assert_eq!(command.get_current_dir(), Some(base.as_path()));
        assert!(command.get_args().eq(["--background"]));
        assert!(command.get_envs().any(|(name, value)| {
            name == "P99_LOGIN_PROXY_CONTROL" && value == Some(std::ffi::OsStr::new("stdin-v1"))
        }));
        assert!(!config.exists());

        fs::write(&config, [])?;
        assert!(build(true)?.get_args().eq(["--background"]));
        let opaque = b"\xff\x00";
        fs::write(&config, opaque)?;
        assert!(build(true)?.get_args().eq(["--background"]));
        assert_eq!(build(false)?.get_args().count(), 0);
        assert!(
            !build(false)?
                .get_envs()
                .any(|(name, _)| name == "P99_LOGIN_PROXY_CONTROL")
        );
        assert_eq!(fs::read(&config)?, opaque);
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn bundle_config_does_not_affect_tray_request() -> Result<()> {
        let root = tempfile::tempdir()?;
        let base = root.path().canonicalize()?;
        let exe = fixture(&base)?;
        fs::write(exe.with_file_name("proxyconfig.ini"), "unrelated")?;
        fs::write(base.join("proxyconfig.ini"), "unrelated")?;
        let shared = mac_config(&base.join("Home"));
        assert!(managed_command(&exe, true)?.get_args().eq(["--background"]));
        assert!(!shared.exists());
        assert!(managed_command(&base.join("P99LoginProxy"), true).is_err());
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
