//! Launch only a local client explicitly trusted by the user. The digest
//! guards against changes after preview, not against a malicious initial
//! selection. As with any path-based spawn, the installation and executable
//! directories must remain trusted during the final check and launch.
use crate::{Control, hash_file, space::existing_directory};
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
    fn read(path: &Path, executable: bool) -> Result<Self> {
        check_path(path)?;
        existing_directory(path.parent().context("Choose a file")?)?;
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
        let digest = hash_file(
            path,
            &Control {
                cancel: &AtomicBool::new(false),
                progress: &|_, _| {},
            },
        )?;
        ensure!(
            *handle == Handle::from_path(path)?,
            "File replaced during verification"
        );
        Ok(Self {
            path: path.to_owned(),
            handle,
            digest,
        })
    }

    fn recheck(&self, executable: bool) -> Result<()> {
        ensure!(
            *self == Self::read(&self.path, executable)?,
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
    prepare(root, native, system_wine)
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
            let snapshot = FileSnapshot::read(&game, false).context("Check eqgame.exe")?;
            (
                wine()?,
                Some(snapshot),
                vec![game.into_os_string(), "patchme".into()],
            )
        }
    };
    let program = FileSnapshot::read(&executable, true).context("Check the client executable")?;
    Ok(Plan {
        root,
        directory,
        program,
        wine_game,
        args,
        used: Arc::new(AtomicBool::new(false)),
        native: native.map(|_| NativeMode::default()),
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
        game.recheck(false)
            .context("Check eqgame.exe and preview again")?;
    }
    plan.program
        .recheck(true)
        .context("Check the executable and preview again")?;
    existing_directory(plan.root())?;
    ensure!(
        *plan.directory == Handle::from_path(plan.root())?,
        "EQ directory changed since preview"
    );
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
        let original = prepare(&root, None, || Ok(client.clone())).unwrap();
        assert!(launch(&original).unwrap().wait().unwrap().success());
        let expected = if cfg!(windows) {
            "patchme".to_string()
        } else {
            format!("{}\npatchme", game.display())
        };
        assert_eq!(fs::read_to_string(&observed).unwrap(), expected);

        let stale = prepare(&root, None, || Ok(client.clone())).unwrap();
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
