//! Managed clients must be the current verified release at preview and launch.
//! For manual clients the user trusts the initial selection, and the digest
//! guards against changes after preview. The installation and executable
//! directories must remain trusted during the final check and launch.
mod active;
mod graphics;
mod maps;
pub use graphics::{installed_graphics_pack, validate_graphics_pack_ids};
pub use maps::{installed_map_pack, validate_map_pack_ids};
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
    map_packs: Vec<String>,
    graphics_packs: Vec<String>,
    shared_graphics: bool,
    used: Arc<AtomicBool>,
    native: Option<NativeMode>,
    store: Option<PathBuf>,
}

impl Plan {
    fn check_directory(&self) -> Result<()> {
        existing_directory(self.root())?;
        ensure!(
            *self.directory == Handle::from_path(self.root())?,
            "EQ directory changed since preview"
        );
        Ok(())
    }

    /// Shared installations require a full verification of the active
    /// archives and their stock backups before an MA launch.
    pub fn verifies_graphics(&self) -> bool {
        self.shared_graphics
    }

    pub fn native_mode(&self) -> Option<NativeMode> {
        self.native
    }
    fn command(&self) -> Command {
        let mut cmd = crate::independent_command(self.executable());
        cmd.args(self.args()).current_dir(self.root());
        // Managed Linux builds are AppImages. The embedded runtime can
        // extract privately, including on desktops without FUSE.
        #[cfg(target_os = "linux")]
        if self.program.managed {
            cmd.env("APPIMAGE_EXTRACT_AND_RUN", "1");
        }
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
    preview_native_with_maps(root, executable, mode, &[])
}

/// Pass installed packs in the user's drawing order to MA Client.
pub fn preview_native_with_maps(
    root: &Path,
    executable: &Path,
    mode: NativeMode,
    map_packs: &[String],
) -> Result<Plan> {
    preview_native_with_packs(root, executable, mode, map_packs, &[])
}

/// MA draws maps in order and prefers the last eligible graphics pack.
pub fn preview_native_with_packs(
    root: &Path,
    executable: &Path,
    mode: NativeMode,
    map_packs: &[String],
    graphics_packs: &[String],
) -> Result<Plan> {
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
    maps::check(&plan.root, map_packs)?;
    for id in map_packs {
        plan.args.push("--map-pack".into());
        plan.args.push(id.into());
    }
    plan.map_packs = map_packs.to_vec();
    graphics::check(&plan.root, graphics_packs)?;
    for id in graphics_packs {
        plan.args.push("--graphics-pack".into());
        plan.args.push(id.into());
    }
    plan.graphics_packs = graphics_packs.to_vec();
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

#[cfg(target_os = "macos")]
fn system_wine() -> Result<PathBuf> {
    // A Finder launch need not inherit Homebrew's PATH. Resolve only fixed
    // Wine locations, then use the same executable snapshot as on Linux.
    [
        "/Applications/Wine Stable.app/Contents/Resources/wine/bin/wine",
        "/Applications/Wine Stable.app/Contents/Resources/wine/bin/wine64",
        "/opt/homebrew/bin/wine",
        "/usr/local/bin/wine",
        "/opt/homebrew/bin/wine64",
        "/usr/local/bin/wine64",
    ]
    .into_iter()
    .filter_map(|candidate| fs::canonicalize(candidate).ok())
    .find(|path| path.is_file())
    .context("Install Wine with 32-bit Windows app support in Applications or via Homebrew to launch eqgame.exe.")
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn system_wine() -> Result<PathBuf> {
    anyhow::bail!("Titanium requires Windows, Linux with Wine or macOS with Wine")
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
    let shared_graphics = native.is_some() && crate::repair::graphics::managed(&root)?;
    Ok(Plan {
        root,
        directory,
        program,
        wine_game,
        args,
        map_packs: Vec::new(),
        graphics_packs: Vec::new(),
        shared_graphics,
        used: Arc::new(AtomicBool::new(false)),
        native: native.map(|_| NativeMode::default()),
        store,
    })
}

/// Consume the confirmation before verification so even a failed launch
/// requires a fresh preview. Pass arguments directly, never through a shell.
pub fn launch(plan: &Plan) -> Result<Child> {
    launch_with_control(
        plan,
        &Control {
            cancel: &AtomicBool::new(false),
            progress: &|_, _| {},
        },
    )
}

/// Keep the verification lock through process creation. The native reader
/// rechecks both digests and takes its own lock before reading any archive.
pub fn launch_with_control(plan: &Plan, control: &Control<'_>) -> Result<Child> {
    use crate::repair::graphics as stock;
    ensure!(
        !plan.used.swap(true, Ordering::Relaxed),
        "Launch already attempted"
    );
    if let Some(game) = &plan.wine_game {
        game.recheck(false, None)
            .context("Check eqgame.exe and preview again")?;
    }
    let managed = plan.store.as_deref().filter(|_| plan.program.managed);
    let _store_lock = managed.map(ma_store::lock).transpose()?;
    plan.check_directory()?;
    let mut command = plan.command();
    // The on-disk switch lock does not exist on an independent root. Protect
    // the first launch against another launcher beginning the first switch.
    let _startup = if plan.shared_graphics {
        None
    } else {
        Some(stock::startup_lock(plan.root())?)
    };
    let _graphics = if plan.shared_graphics {
        let data = crate::trust::data::cached(control)
            .context("Refresh downloads to verify the original graphics for MA Client.")?;
        let profile = stock::installed_profile(plan.root(), &data, control)?;
        let (guard, digest) = stock::verified_guard(plan.root(), &data, &profile, control)?
            .context("Graphics changed. Review the Titanium graphics selection again.")?;
        command
            .arg("--graphics-profile")
            .arg(profile)
            .arg("--graphics-manifest-sha256")
            .arg(crate::trust::sha256(data.manifest()))
            .arg("--graphics-active-sha256")
            .arg(digest);
        Some(guard)
    } else {
        let guard = stock::launch_guard(plan.root())?;
        ensure!(
            plan.native.is_none() || !stock::managed(plan.root())?,
            "Graphics changed. Review the Titanium graphics selection again."
        );
        guard
    };
    maps::check(plan.root(), &plan.map_packs)?;
    graphics::check(plan.root(), &plan.graphics_packs)?;
    // The graphics scan can run for seconds. Revalidate the exact selected
    // executable and game directory after it, while still holding both locks.
    plan.program
        .recheck(true, plan.store.as_deref().map(|dir| (dir, plan.root())))
        .context("Check the executable and preview again")?;
    plan.check_directory()?;
    check_idle(plan.root())?;
    ensure!(!control.cancel.load(Ordering::Relaxed), "Launch cancelled");
    let child = command
        .spawn()
        .context("Could not start the selected client")?;
    if let Some(store) = managed {
        // A failed preference write must not lose the live child's handle.
        // The older fallback remains selected in that case.
        let _ = ma_store::record_start(store);
    }
    Ok(child)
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
        fs::write(&game, b"fixture").unwrap();
        let original = prepare(&root, None, None, || Ok(client.clone())).unwrap();
        if cfg!(windows) {
            // tests/independent_launch.rs runs the Windows recorder as
            // eqgame.exe in its own test binary. A short-lived process with
            // that name can trip concurrent repair tests' real idle checks.
            assert_eq!(original.executable(), game);
            assert_eq!(original.args(), [OsString::from("patchme")]);
        } else {
            // Substitute the recorder for Wine on Unix.
            assert!(launch(&original).unwrap().wait().unwrap().success());
            assert_eq!(
                fs::read_to_string(&observed).unwrap(),
                format!("{}\npatchme", game.display())
            );
            fs::remove_file(&observed).unwrap();
        }

        let stale = prepare(&root, None, None, || Ok(client.clone())).unwrap();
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
