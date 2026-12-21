//! The outer test owns the temporary files. A second test process acts as
//! the launcher, drops its Child handles, and exits before any recorder can
//! acknowledge the outer test's signal. No client, proxy, Wine or network.
#![cfg(any(windows, target_os = "linux"))]
use anyhow::{Result, ensure};
use eq_install::{play, sso};
use std::{
    env, fs,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const FIXTURE: &str = "EQ_TEST_RECORDER_DIRECTORY";
const GAME: &str = "Game files";
const MA_GAME: &str = "Second game files";
const PROXY: &str = "Proxy files";
const ROLES: &[&str] = &[
    "native",
    #[cfg(windows)]
    "original",
    "tray",
    "settings",
];

// Only the recorder can write an acknowledgement. It also exits on a hard
// deadline if the test runner or the launcher fails during the handoff.
const RECORDER: &str = r#"
#![cfg_attr(windows, windows_subsystem = "windows")]
use std::{env, fs, io::Write, thread, time::{Duration, Instant}};
fn main() {
    let exe = env::current_exe().unwrap().canonicalize().unwrap();
    let cwd = env::current_dir().unwrap().canonicalize().unwrap();
    assert_eq!(exe.parent(), Some(cwd.as_path()));
    let root = cwd.parent().unwrap();
    let args: Vec<_> = env::args_os().skip(1).collect();
    let role = match args.as_slice() {
        [] if cwd.ends_with("Proxy files") => "settings",
        [flag] if flag == "--background" && cwd.ends_with("Proxy files") => "tray",
        [flag] if flag == "patchme" && exe.ends_with("eqgame.exe") => "original",
        [flag, game, mode] if flag == "--eq-dir" && game == cwd.as_os_str()
            && mode == "--offline" => "native",
        _ => panic!("unexpected recorder invocation"),
    };
    let pid = std::process::id().to_string();
    let _ = writeln!(std::io::stdout(), "recorder-output-{role}");
    let _ = writeln!(std::io::stderr(), "recorder-output-{role}");
    fs::write(root.join(format!("{role}.ready")), &pid).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !root.join("respond").exists() {
        if Instant::now() >= deadline || !root.is_dir() {
            return;
        }
        thread::sleep(Duration::from_millis(15));
    }
    fs::write(root.join(format!("{role}.alive")), pid).unwrap();
}
"#;

fn proxy_name() -> &'static str {
    if cfg!(windows) {
        "P99LoginProxy.exe"
    } else {
        "P99LoginProxy.AppImage"
    }
}

fn until(limit: Duration, mut ready: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    while !ready() {
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
    true
}

fn launch(root: &Path) -> Result<()> {
    ensure!(
        env::current_dir()?.canonicalize()? == root
            && fs::read_to_string(root.join("recorder.rs"))? == RECORDER,
        "unexpected recorder fixture"
    );
    let game = root.join(GAME);
    let proxy = root.join(PROXY).join(proxy_name());
    let other = root.join(MA_GAME);
    let native = play::preview_native(
        &other,
        &other.join("Rust client.exe"),
        play::NativeMode::Offline,
    )?;
    let settings = sso::inspect(&proxy, &game)?;
    let mut children = [
        play::launch(&native)?,
        #[cfg(windows)]
        play::launch(&play::preview(&game, None)?)?,
        sso::start_background(&proxy, &game, &settings)?,
        // A running proxy may be asked to show its settings explicitly.
        // Starting a second background process must be rejected.
        sso::open_settings(&sso::validate(&proxy)?)?,
    ];
    ensure!(
        until(Duration::from_secs(8), || {
            ROLES.iter().zip(&children).all(|(role, child)| {
                fs::read_to_string(root.join(format!("{role}.ready"))).ok()
                    == Some(child.id().to_string())
            })
        }),
        "recorder startup failed"
    );
    for child in &mut children {
        ensure!(
            child.try_wait()?.is_none(),
            "recorder exited before the launcher"
        );
    }
    Ok(())
}

#[test]
fn children_survive_launcher_exit() -> Result<()> {
    if let Some(root) = env::var_os(FIXTURE) {
        return launch(Path::new(&root));
    }
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let game = root.join(GAME);
    let proxy = root.join(PROXY);
    fs::create_dir(&game)?;
    // Simultaneous clients must use distinct installations.
    let other = root.join(MA_GAME);
    fs::create_dir(&other)?;
    fs::create_dir(&proxy)?;
    let source = root.join("recorder.rs");
    let native = other.join("Rust client.exe");
    fs::write(&source, RECORDER)?;
    let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    ensure!(
        Command::new(rustc)
            .arg(&source)
            .arg("-o")
            .arg(&native)
            .status()?
            .success(),
        "could not compile recorder"
    );
    #[cfg(windows)]
    fs::copy(&native, game.join("eqgame.exe"))?;
    fs::copy(&native, proxy.join(proxy_name()))?;
    fs::write(
        proxy.join("proxyconfig.ini"),
        format!(
            "[DEFAULT]\neq_directory={}\nproxy_enabled=true\nproxy_only=false\nlaunch_startup=false\nlisten_port={}\n",
            game.display(),
            std::net::UdpSocket::bind("127.0.0.1:0")?
                .local_addr()?
                .port()
        ),
    )?;

    let mut command = Command::new(env::current_exe()?);
    // Isolate the per-installation launch lock from the developer's profile.
    command
        .env_clear()
        .env(FIXTURE, &root)
        .env("LOCALAPPDATA", &root)
        .env("XDG_CONFIG_HOME", &root)
        .env("HOME", &root);
    #[cfg(windows)]
    if let Some(system) = env::var_os("SystemRoot") {
        command.env("SystemRoot", system);
    }
    // Use files so the test never waits for an inherited pipe to reach EOF.
    let log = root.join("launcher.log");
    let output = fs::File::create_new(&log)?;
    let mut launcher = command
        .args(["--exact", "children_survive_launcher_exit"])
        .current_dir(&root)
        .stdin(Stdio::null())
        .stdout(output.try_clone()?)
        .stderr(output)
        .spawn()?;
    let exited = until(Duration::from_secs(12), || {
        matches!(launcher.try_wait(), Ok(Some(_)))
    });
    if !exited {
        let _ = launcher.kill();
        let _ = launcher.wait();
    }
    let status = launcher.wait()?;
    drop(command);
    // No recorder can reply until after the launcher has actually exited.
    fs::write(root.join("respond"), b"")?;
    let alive = until(Duration::from_secs(4), || {
        ROLES.iter().all(|role| {
            let ready = fs::read(root.join(format!("{role}.ready"))).unwrap_or_default();
            !ready.is_empty() && fs::read(root.join(format!("{role}.alive"))).ok() == Some(ready)
        })
    });
    ensure!(exited, "launcher timeout");
    let output = fs::read_to_string(log)?;
    ensure!(status.success(), "launcher failed: {output}");
    ensure!(alive, "expected a post-exit response from each recorder");
    ensure!(
        !output.contains("recorder-output-"),
        "recorder inherited launcher stdio"
    );

    // On Windows a running executable can briefly remain locked after the
    // acknowledgement. Wait for deletion before cleaning up the fixture.
    #[cfg(windows)]
    for path in [native, game.join("eqgame.exe"), proxy.join(proxy_name())] {
        ensure!(
            until(Duration::from_secs(3), || fs::remove_file(&path).is_ok()),
            "recorder did not release its executable"
        );
    }
    temp.close()?;
    Ok(())
}
