//! Non-owning process snapshots for clients that may outlive the launcher.
//! Never request arguments or environment data. Only candidate PIDs need
//! executable and working directory metadata.
use super::choice::client_name;
use anyhow::{Result, ensure};
use std::{ffi::OsStr, path::Path};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Client {
    Original,
    Native,
    Wine,
}

fn classify(name: &OsStr) -> Option<Client> {
    let name = name.to_str()?;
    if name.eq_ignore_ascii_case("eqgame.exe") {
        Some(Client::Original)
    } else if client_name(name) {
        Some(Client::Native)
    } else if cfg!(any(target_os = "linux", target_os = "macos"))
        && matches!(
            name,
            "wine" | "wine64" | "wine-preloader" | "wine64-preloader"
        )
    {
        Some(Client::Wine)
    } else {
        None
    }
}

fn candidate(name: &OsStr) -> bool {
    // Unix process names may truncate longer release filenames.
    classify(name).is_some()
        || (cfg!(any(target_os = "linux", target_os = "macos"))
            && name.to_str().is_some_and(|name| {
                let name = name.to_ascii_lowercase();
                name.starts_with("eq-client-") || name.starts_with("ma-client-")
            }))
}

enum Scope<'a> {
    Game(&'a Path),
    Store(&'a Path),
    AllNative,
}

impl Scope<'_> {
    fn blocked(&self, kind: Client, exe: Option<&Path>, cwd: Option<&Path>) -> bool {
        let same = |expected: &Path, current: Option<&Path>| {
            current.and_then(|dir| same_file::is_same_file(expected, dir).ok())
        };
        match self {
            Self::AllNative => kind == Client::Native,
            Self::Store(root) => {
                kind == Client::Native && same(root, exe.and_then(Path::parent)) != Some(false)
            }
            Self::Game(root) => match kind {
                // Wine's host executable is outside the game tree. Its cwd
                // identifies this installation, as does the native client's
                // working directory when launched with our --eq-dir contract.
                Client::Original
                    if exe.and_then(Path::file_name).and_then(classify)
                        == Some(Client::Original) =>
                {
                    same(root, exe.and_then(Path::parent)) != Some(false)
                }
                Client::Original | Client::Native => same(root, cwd) != Some(false),
                // An unrelated Wine application isn't proof of a game.
                Client::Wine => same(root, cwd) == Some(true),
            },
        }
    }
}

fn check(scope: Scope<'_>) -> Result<()> {
    let mut system = System::new()?;
    let names = ProcessRefreshKind::nothing().without_tasks();
    let count = system.refresh_processes_specifics(ProcessesToUpdate::All, true, names);
    ensure!(
        count > 0,
        "Could not check running games. Retry before continuing."
    );
    let ids: Vec<_> = system
        .processes()
        .iter()
        .filter(|(_, p)| candidate(p.name()))
        .map(|(pid, _)| *pid)
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let mut details = names.with_exe(UpdateKind::Always);
    if matches!(scope, Scope::Game(_)) {
        details = details.with_cwd(UpdateKind::Always);
    }
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&ids), true, details);
    for pid in ids {
        let Some(p) = system.process(pid) else {
            continue;
        };
        let named = classify(p.name());
        let executable = p.exe().and_then(Path::file_name).and_then(classify);
        let Some(client) = executable.filter(|kind| *kind != Client::Wine).or(named) else {
            continue;
        };
        ensure!(
            !scope.blocked(client, p.exe(), p.cwd()),
            "An EQ client appears to be running. Close it, then try again."
        );
    }
    Ok(())
}

/// Confirm that the installation is idle immediately before launching or
/// changing game files. No child handle from the original session is needed.
pub fn check_idle(root: &Path) -> Result<()> {
    let root = crate::space::existing_directory(root)?;
    check(Scope::Game(&root))
}

/// Check this managed store, leaving unrelated installations usable.
pub fn check_ma_store_idle(store: &Path) -> Result<()> {
    if !store.try_exists()? {
        return Ok(());
    }
    let root = crate::space::existing_directory(store)?;
    check(Scope::Store(&root))
}

/// Use only when the caller lacks a store path.
pub fn check_ma_idle() -> Result<()> {
    check(Scope::AllNative)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_and_missing_process_details_are_conservative() -> Result<()> {
        let root = tempfile::tempdir()?;
        let other = tempfile::tempdir()?;
        let store = tempfile::tempdir()?;
        let original = root.path().join("EQGAME.EXE");
        let native = store.path().join("ma-client-0.1.0.exe");
        let game = Scope::Game(root.path());
        assert!(game.blocked(Client::Original, Some(&original), Some(other.path())));
        assert!(!Scope::Game(other.path()).blocked(
            Client::Original,
            Some(&original),
            Some(other.path())
        ));
        assert!(game.blocked(Client::Native, Some(&native), Some(root.path())));
        assert!(!game.blocked(Client::Native, Some(&native), Some(other.path())));
        assert!(game.blocked(Client::Original, None, None));
        assert!(game.blocked(Client::Native, Some(&native), None));
        assert!(!game.blocked(Client::Wine, None, None));
        assert!(Scope::Store(store.path()).blocked(Client::Native, Some(&native), None));
        assert!(!Scope::Store(other.path()).blocked(Client::Native, Some(&native), None));
        assert!(!Scope::Store(store.path()).blocked(Client::Original, Some(&original), None));
        Ok(())
    }

    #[test]
    fn names_match_only_supported_executables() {
        for name in [
            "eq-client",
            "EQ-CLIENT.EXE",
            "ma-client-1.0.2.exe",
            "eq-client-v0.1.0-x86_64-unknown-linux-gnu",
            "eq-client-v0.2.0-x86_64-unknown-linux-gnu.AppImage",
            "eq-client-v0.1.0-x86_64-pc-windows-msvc.exe",
        ] {
            assert_eq!(classify(OsStr::new(name)), Some(Client::Native));
        }
        for name in [
            "eqgame-old.exe",
            "eq-client-helper.exe",
            "eq-launcher.exe",
            "ma-client-uninstaller",
            "wine-server",
        ] {
            assert_eq!(classify(OsStr::new(name)), None);
        }
    }
}
