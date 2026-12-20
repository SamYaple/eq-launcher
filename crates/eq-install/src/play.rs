//! Managed clients must be the current verified release at preview and launch.
//! For manual clients the user trusts the initial selection, and the digest
//! guards against changes after preview. The installation and executable
//! directories must remain trusted during the final check and launch.
mod active;
pub mod choice;
pub use active::{check_idle, check_ma_idle, check_ma_store_idle};

use crate::{Control, hash_file, ma_store, space::existing_directory};
use anyhow::{Context, Result, ensure};
use same_file::Handle;
use std::{
    ffi::OsString,
    fs,
    path::{Component, Path, PathBuf},
    process::{Child, Command},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileSnapshot {
    path: PathBuf,
    handle: Arc<Handle>,
    digest: String,
    managed: bool,
}

// Compare directory identities to cover aliases and Windows case differences.
fn contains(directory: &Path, child: &Path) -> Result<bool> {
    let handle = Handle::from_path(directory)?;
    for ancestor in child.ancestors() {
        if handle == Handle::from_path(ancestor)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn managed_digest(
    store: &Path,
    game: &Path,
    parent: &Path,
    selected: &Handle,
    control: &Control<'_>,
) -> Result<Option<String>> {
    if !store.try_exists()? || !contains(store, parent)? {
        return Ok(None);
    }
    ensure!(
        !contains(game, store)? && !contains(game, parent)? && !contains(store, game)?,
        "Keep the managed MA Client separate from the EQ installation"
    );
    let (asset, path) =
        ma_store::current(store, control)?.context("No active managed MA Client release")?;
    ensure!(
        *selected == Handle::from_path(path)?,
        "Select the current managed MA Client release"
    );
    Ok(Some(asset.sha256))
}

fn check_path(path: &Path) -> Result<()> {
    ensure!(path.is_absolute(), "Choose an absolute path");
    for component in path.components() {
        ensure!(
            component != Component::ParentDir,
            "Choose a path without '..'"
        );
        #[cfg(windows)]
        match component {
            Component::Prefix(prefix) => {
                use std::path::Prefix::*;
                ensure!(
                    matches!(
                        prefix.kind(),
                        Disk(_) | UNC(..) | VerbatimDisk(_) | VerbatimUNC(..)
                    ),
                    "Unsupported device path"
                );
            }
            Component::Normal(name) => ensure!(
                !name.to_string_lossy().contains(':'),
                "Unsupported file stream"
            ),
            _ => {}
        }
    }
    Ok(())
}

impl FileSnapshot {
    fn read(path: &Path, executable: bool, native: Option<(&Path, &Path)>) -> Result<Self> {
        check_path(path)?;
        let parent = existing_directory(path.parent().context("Choose a file")?)?;
        let meta = fs::symlink_metadata(path).context("Could not locate the selected program")?;
        ensure!(
            meta.is_file() && meta.len() > 0,
            "Expected a nonempty regular file"
        );
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(
                meta.file_attributes() & 0x400 == 0,
                "Refusing a redirected file"
            );
            ensure!(
                !executable
                    || path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe")),
                "Choose an .exe file"
            );
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                !executable || meta.permissions().mode() & 0o111 != 0,
                "The selected program is not executable"
            );
        }
        let handle = Arc::new(Handle::from_path(path)?);
        let control = Control {
            cancel: &AtomicBool::new(false),
            progress: &|_, _| {},
        };
        // current() has already hashed the managed file. Bind that result
        // to our open handle rather than reading the whole binary twice.
        let (digest, managed) = if let Some((store, game)) = native
            && let Some(digest) = managed_digest(store, game, &parent, &handle, &control)?
        {
            (digest, true)
        } else {
            (hash_file(path, &control)?, false)
        };
        ensure!(
            *handle == Handle::from_path(path)?,
            "File replaced during verification"
        );
        Ok(Self {
            path: path.to_owned(),
            handle,
            digest,
            managed,
        })
    }

    fn recheck(&self, executable: bool, native: Option<(&Path, &Path)>) -> Result<()> {
        ensure!(
            *self == Self::read(&self.path, executable, native)?,
            "Program changed since preview"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NativeMode {
    #[default]
    P99,
    Proxy(std::net::SocketAddrV4),
    Offline,
}

/// A single launch attempt shared across clones. Drop to cancel.
#[derive(Debug, Clone)]
pub struct Plan {
    root: PathBuf,
    directory: Arc<Handle>,
    program: FileSnapshot,
    wine_game: Option<FileSnapshot>,
    args: Vec<OsString>,
    used: Arc<AtomicBool>,
    native: Option<NativeMode>,
    store: Option<PathBuf>,
}

impl Plan {
    pub fn native_mode(&self) -> Option<NativeMode> {
        self.native
    }
    fn command(&self) -> Command {
        let mut cmd = crate::independent_command(self.executable());
        cmd.args(self.args()).current_dir(self.root());
        for key in [
            "EQ_ACCOUNT",
            "EQ_PASSWORD",
            "EQ_CHARACTER",
            "EQ_SERVER",
            "EQ_PRESET",
            "EQ_LOGIN_HOST",
            "EQ_LOGIN_PORT",
            "EQ_PROTOCOL",
        ] {
            cmd.env_remove(key);
        }
        match self.native {
            Some(NativeMode::P99) => {
                cmd.env("EQ_PROTOCOL", "p99");
            }
            Some(NativeMode::Proxy(addr)) => {
                cmd.env("EQ_PROTOCOL", "p99")
                    .env("EQ_LOGIN_HOST", addr.ip().to_string())
                    .env("EQ_LOGIN_PORT", addr.port().to_string());
            }
            _ => {}
        }
        cmd
    }
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn executable(&self) -> &Path {
        &self.program.path
    }

    pub fn args(&self) -> &[OsString] {
        &self.args
    }
}

/// Prepare the original client (None) or a user-selected native client.
/// No process starts until the caller explicitly confirms with launch().
pub fn preview(root: &Path, native: Option<&Path>) -> Result<Plan> {
    let store = native
        .and_then(|_| crate::config_dir().ok())
        .map(|dir| dir.join("ma-client"));
    prepare(root, native, store, system_wine)
}

/// Use the interactive login screen. Never supply account credentials or --online.
pub fn preview_native(root: &Path, executable: &Path, mode: NativeMode) -> Result<Plan> {
    let mut plan = preview(root, Some(executable))?;
    match mode {
        NativeMode::Proxy(addr) => ensure!(
            addr.ip().is_loopback() && addr.port() != 0,
            "Expected a local proxy endpoint"
        ),
        NativeMode::Offline => plan.args.push("--offline".into()),
        NativeMode::P99 => {}
    }
    plan.native = Some(mode);
    Ok(plan)
}

#[cfg(target_os = "linux")]
fn system_wine() -> Result<PathBuf> {
    // Wine often uses a distribution-managed alternatives symlink. Resolve
    // it once and never search the game folder or the caller's PATH.
    ["/usr/bin/wine", "/usr/local/bin/wine"]
        .into_iter()
        .find_map(|candidate| fs::canonicalize(candidate).ok())
        .context("Install Wine in /usr/bin or /usr/local/bin to launch eqgame.exe")
}

#[cfg(not(target_os = "linux"))]
fn system_wine() -> Result<PathBuf> {
    anyhow::bail!("The original client requires Windows or Linux with Wine")
}

fn prepare(
    root: &Path,
    native: Option<&Path>,
    store: Option<PathBuf>,
    wine: impl FnOnce() -> Result<PathBuf>,
) -> Result<Plan> {
    check_path(root)?;
    let root = existing_directory(root).context("Choose an existing, unlinked EQ directory")?;
    let directory = Arc::new(Handle::from_path(&root)?);
    let (executable, wine_game, args) = if let Some(path) = native {
        (
            path.to_owned(),
            None,
            vec!["--eq-dir".into(), root.clone().into_os_string()],
        )
    } else {
        let game = root.join("eqgame.exe");
        if cfg!(windows) {
            (game, None, vec!["patchme".into()])
        } else {
            let snapshot = FileSnapshot::read(&game, false, None).context("Check eqgame.exe")?;
            (
                wine()?,
                Some(snapshot),
                vec![game.into_os_string(), "patchme".into()],
            )
        }
    };
    let program = FileSnapshot::read(
        &executable,
        true,
        store.as_deref().map(|dir| (dir, root.as_path())),
    )
    .context("Check the client executable")?;
    Ok(Plan {
        root,
        directory,
        program,
        wine_game,
        args,
        used: Arc::new(AtomicBool::new(false)),
        native: native.map(|_| NativeMode::default()),
        store,
    })
}

/// Consume the confirmation before verification so even a failed launch
/// requires a fresh preview. Pass arguments directly, never through a shell.
pub fn launch(plan: &Plan) -> Result<Child> {
    ensure!(
        !plan.used.swap(true, Ordering::Relaxed),
        "Launch already attempted"
    );
    if let Some(game) = &plan.wine_game {
        game.recheck(false, None)
            .context("Check eqgame.exe and preview again")?;
    }
    plan.program
        .recheck(true, plan.store.as_deref().map(|dir| (dir, plan.root())))
        .context("Check the executable and preview again")?;
    existing_directory(plan.root())?;
    ensure!(
        *plan.directory == Handle::from_path(plan.root())?,
        "EQ directory changed since preview"
    );
    check_idle(plan.root())?;
    plan.command()
        .spawn()
        .context("Could not start the selected client")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("EQ & game files");
        fs::create_dir(&root).unwrap();
        let client = temp.path().join("client with spaces.exe");
        fs::write(&client, b"not a real program").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&client, fs::Permissions::from_mode(0o700)).unwrap();
        }
        (temp, root, client)
    }

    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    mod managed {
        use super::*;

        fn install(store: &Path, client: &Path, release: &str) -> Result<PathBuf> {
            let control = Control {
                cancel: &AtomicBool::new(false),
                progress: &|_, _| {},
            };
            let asset = ma_store::Asset {
                release: release.into(),
                target: ma_store::host_target()?.into(),
                sha256: hash_file(client, &control)?,
                size: fs::metadata(client)?.len(),
            };
            ma_store::install(store, &asset, fs::File::open(client)?, &control)
        }

        fn select(game: &Path, store: &Path, path: &Path) -> Result<Plan> {
            prepare(game, Some(path), Some(store.to_owned()), system_wine)
        }

        #[test]
        fn offline_launch_running_guard_failed_upgrade_and_explicit_rollback() -> Result<()> {
            let (temp, game, client) = fixture();
            let store = &temp.path().join("managed");
            let original = game.join("eqgame.exe");
            fs::write(&original, b"original stays intact")?;
            let source = temp.path().join("recorder.rs");
            fs::write(
                &source,
                r#"
                use std::{env, fs, path::Path, time::Duration};
                fn main() {
                    let args: Vec<_> = env::args_os().skip(1).collect();
                    assert_eq!(args.len(), 3);
                    assert_eq!(args[0], "--eq-dir");
                    assert_eq!(Path::new(&args[1]).canonicalize().unwrap(),
                               env::current_dir().unwrap().canonicalize().unwrap());
                    assert_eq!(args[2], "--offline");
                    fs::write("started", b"offline").unwrap();
                    for _ in 0..1000 {
                        if Path::new("finish").exists() { return; }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    panic!("mock game timed out");
                }
            "#,
            )?;
            let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
            assert!(
                Command::new(rustc)
                    .arg(&source)
                    .arg("-o")
                    .arg(&client)
                    .status()?
                    .success()
            );
            let control = Control {
                cancel: &AtomicBool::new(false),
                progress: &|_, _| {},
            };
            let first = install(store, &client, "1.0.0")?;
            let start = || -> Result<Child> {
                let (_, current) = ma_store::current(store, &control)?.unwrap();
                let mut plan = select(&game, store, &current)?;
                assert!(plan.program.managed);
                plan.native = Some(NativeMode::Offline);
                plan.args.push("--offline".into());
                launch(&plan)
            };
            let mut running = start()?;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
            while !game.join("started").exists() {
                assert!(running.try_wait()?.is_none() && std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            fs::write(&client, b"verified bytes but not a working program")?;
            let error = install(store, &client, "1.0.1").unwrap_err();
            assert!(error.to_string().contains("running"));
            assert_eq!(ma_store::current(store, &control)?.unwrap().1, first);
            fs::write(game.join("finish"), [])?;
            assert!(running.wait()?.success());
            fs::remove_file(game.join("started"))?;
            let broken = install(store, &client, "1.0.1")?;
            assert!(start().unwrap_err().to_string().contains("Could not start"));
            assert!(!game.join("started").exists());
            assert_eq!(ma_store::current(store, &control)?.unwrap().1, broken);
            assert_eq!(ma_store::rollback(store, &control)?, first);
            assert!(!game.join("started").exists());
            assert!(start()?.wait()?.success());
            assert_eq!(fs::read(game.join("started"))?, b"offline");
            assert_eq!(fs::read(original)?, b"original stays intact");
            Ok(())
        }

        #[test]
        fn switching_release_invalidates_approval_even_for_identical_bytes() -> Result<()> {
            let (temp, root, client) = fixture();
            let store = &temp.path().join("ma-client");
            let old = install(store, &client, "1.0.0")?;
            let approved = select(&root, store, &old)?;
            let new = install(store, &client, "1.0.1")?;
            assert!(select(&root, store, &new)?.program.managed);
            assert!(select(&root, store, &old).is_err());
            let err = launch(&approved).unwrap_err();
            assert!(err.root_cause().to_string().contains("current managed"));
            assert!(
                launch(&approved)
                    .unwrap_err()
                    .to_string()
                    .contains("already attempted")
            );
            #[cfg(windows)]
            assert!(
                select(
                    &root,
                    store,
                    &temp.path().join("MA-CLIENT").join(old.file_name().unwrap())
                )
                .is_err()
            );
            Ok(())
        }

        #[test]
        fn refuses_corruption_on_both_checks_and_keeps_manual_clients_independent() -> Result<()> {
            let (temp, root, client) = fixture();
            let store = &temp.path().join("ma-client");
            let current = install(store, &client, "1.0.0")?;
            let approved = select(&root, store, &current)?;
            fs::write(&current, b"NOT A REAL PROGRAM")?;
            let err = launch(&approved).unwrap_err();
            assert!(err.root_cause().to_string().contains("SHA-256"));
            assert!(select(&root, store, &current).is_err());
            fs::remove_file(store.join("current.json"))?;
            assert!(select(&root, store, &current).is_err());
            assert!(!select(&root, store, &client)?.program.managed);
            Ok(())
        }

        #[test]
        fn blocks_untracked_nested_executables_and_overlap_with_game() -> Result<()> {
            let (temp, root, client) = fixture();
            let store = &temp.path().join("ma-client");
            let current = install(store, &client, "1.0.0")?;
            let nested = store.join("sub");
            fs::create_dir(&nested)?;
            let untracked = nested.join("client.exe");
            fs::copy(&client, &untracked)?;
            assert!(select(&root, store, &untracked).is_err());
            for game in [temp.path(), store, &nested] {
                assert!(select(game, store, &current).is_err());
            }
            Ok(())
        }
    }

    #[test]
    fn native_defaults_to_interactive_p99_and_pins_proxy_only_for_sso() {
        let (_temp, root, client) = fixture();
        let default = preview(&root, Some(&client)).unwrap();
        let get = |plan: &Plan, key: &str| {
            plan.command()
                .get_envs()
                .find(|(name, _)| *name == key)
                .and_then(|(_, v)| v.map(|s| s.to_string_lossy().into_owned()))
        };
        assert_eq!(get(&default, "EQ_PROTOCOL").as_deref(), Some("p99"));
        assert!(!default.args().iter().any(|a| a == "--online"));
        for key in [
            "EQ_ACCOUNT",
            "EQ_PASSWORD",
            "EQ_LOGIN_HOST",
            "EQ_LOGIN_PORT",
            "EQ_PRESET",
        ] {
            assert!(
                default
                    .command()
                    .get_envs()
                    .any(|(k, v)| k == key && v.is_none())
            );
        }
        let proxy = preview_native(
            &root,
            &client,
            NativeMode::Proxy("127.0.0.1:6998".parse().unwrap()),
        )
        .unwrap();
        assert_eq!(get(&proxy, "EQ_LOGIN_HOST").as_deref(), Some("127.0.0.1"));
        assert_eq!(get(&proxy, "EQ_LOGIN_PORT").as_deref(), Some("6998"));
        assert!(
            preview_native(
                &root,
                &client,
                NativeMode::Proxy("203.0.113.5:6998".parse().unwrap())
            )
            .is_err()
        );
        let offline = preview_native(&root, &client, NativeMode::Offline).unwrap();
        assert_eq!(offline.args().last().unwrap(), "--offline");
        assert!(get(&offline, "EQ_PROTOCOL").is_none());
    }

    #[test]
    fn only_explicit_regular_files_and_directories() {
        let (_temp, root, client) = fixture();
        assert!(preview(&root, Some(Path::new("client.exe"))).is_err());
        assert!(preview(&client, Some(&client)).is_err());
        assert!(preview(&root, Some(&root)).is_err());
        assert!(preview(&root, None).is_err());
        fs::write(&client, []).unwrap();
        assert!(preview(&root, Some(&client)).is_err());
        #[cfg(windows)]
        {
            let batch = client.with_extension("cmd");
            fs::write(&batch, b"dummy").unwrap();
            assert!(preview(&root, Some(&batch)).is_err());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let linked = client.with_extension("link");
            symlink(&client, &linked).unwrap();
            fs::write(&client, b"dummy").unwrap();
            assert!(preview(&root, Some(&linked)).is_err());
            let linked_root = root.with_extension("link");
            symlink(&root, &linked_root).unwrap();
            assert!(preview(&linked_root, Some(&client)).is_err());
        }
    }

    #[test]
    fn reject_replaced_working_directory() {
        let (_temp, root, client) = fixture();
        let plan = preview(&root, Some(&client)).unwrap();
        fs::rename(&root, root.with_extension("old")).unwrap();
        fs::create_dir(&root).unwrap();
        assert!(
            launch(&plan)
                .unwrap_err()
                .to_string()
                .contains("directory changed")
        );
    }

    #[test]
    fn reject_same_length_program_change() {
        let (_temp, root, client) = fixture();
        let plan = preview(&root, Some(&client)).unwrap();
        fs::write(&client, b"NOT A REAL PROGRAM").unwrap();
        let error = launch(&plan).unwrap_err();
        assert!(
            error
                .root_cause()
                .to_string()
                .contains("changed since preview")
        );
    }

    #[test]
    fn confirm_once_with_exact_working_directory_and_arguments() {
        let (temp, root, client) = fixture();
        let source = temp.path().join("recorder.rs");
        fs::write(
            &source,
            r#"
fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    std::fs::write("observed.txt", args.join("\n")).unwrap();
}
"#,
        )
        .unwrap();
        fs::remove_file(&client).unwrap();
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        assert!(
            Command::new(rustc)
                .arg(&source)
                .arg("-o")
                .arg(&client)
                .status()
                .unwrap()
                .success()
        );
        let observed = root.join("observed.txt");
        drop(preview(&root, Some(&client)).unwrap());
        assert!(!observed.exists());

        let native = preview(&root, Some(&client)).unwrap();
        assert_eq!(native.root(), root);
        assert_eq!(native.executable(), client);
        let duplicate = native.clone();
        assert!(launch(&native).unwrap().wait().unwrap().success());
        assert!(launch(&duplicate).is_err());
        assert_eq!(
            fs::read_to_string(&observed).unwrap(),
            format!("--eq-dir\n{}", root.display())
        );
        fs::remove_file(&observed).unwrap();

        let game = root.join("eqgame.exe");
        if cfg!(windows) {
            fs::copy(&client, &game).unwrap();
        } else {
            fs::write(&game, b"fixture").unwrap();
        }
        // The recorder substitutes for Wine on Linux. No real Wine or game
        // process is needed, even on a host where Wine is installed.
        let original = prepare(&root, None, None, || Ok(client.clone())).unwrap();
        assert!(launch(&original).unwrap().wait().unwrap().success());
        let expected = if cfg!(windows) {
            "patchme".to_string()
        } else {
            format!("{}\npatchme", game.display())
        };
        assert_eq!(fs::read_to_string(&observed).unwrap(), expected);

        let stale = prepare(&root, None, None, || Ok(client.clone())).unwrap();
        fs::remove_file(&observed).unwrap();
        fs::write(game, b"changed").unwrap();
        let error = launch(&stale).unwrap_err();
        assert!(
            error
                .root_cause()
                .to_string()
                .contains("changed since preview")
        );
        assert!(!observed.exists());
    }
}
