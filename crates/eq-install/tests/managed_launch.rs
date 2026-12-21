//! Run the synthetic client outside the library test process. A recorder
//! starting or exiting during another test's process snapshot can correctly
//! trip the guard against a client whose working directory is unavailable.
#![cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
use anyhow::Result;
use eq_install::{
    Control, hash_file, ma_store, ma_update,
    play::{NativeMode, launch, preview_native},
};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::atomic::AtomicBool,
};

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

#[test]
fn offline_launch_running_guard_failed_upgrade_and_explicit_rollback() -> Result<()> {
    let temp = tempfile::tempdir()?;
    if env::var_os("EQ_TEST_MANAGED_CHILD").is_none() {
        let status = Command::new(env::current_exe()?)
            .env("EQ_TEST_MANAGED_CHILD", "1")
            .env("LOCALAPPDATA", temp.path())
            .env("XDG_CONFIG_HOME", temp.path())
            .current_dir(temp.path())
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let config = eq_install::config_dir()?;
    assert_eq!(config, env::current_dir()?.join("eq-launcher"));
    assert!(!config.exists());
    let store = &config.join("ma-client");
    let game = temp.path().join("EQ & game files");
    fs::create_dir(&game)?;
    let client = temp.path().join(format!("mock{}", env::consts::EXE_SUFFIX));
    let original = game.join("eqgame.exe");
    fs::write(&original, b"original stays intact")?;
    let source = temp.path().join("recorder.rs");
    fs::write(
        &source,
        r#"
        use std::{env, fs, path::Path, time::Duration};
        fn main() {
            let args: Vec<_> = env::args_os().skip(1).collect();
            assert_eq!(args.len(), 3, "only EQ directory and offline mode");
            #[cfg(target_os="linux")]
            assert_eq!(env::var("APPIMAGE_EXTRACT_AND_RUN").unwrap(), "1");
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
    // Windows may still list the recorder in process snapshots after its
    // exit handle signals. Wait for both real guards before the next step.
    let wait_until_idle = || -> Result<()> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let result = eq_install::play::check_ma_store_idle(store)
                .and_then(|_| eq_install::play::check_idle(&game));
            if result.is_ok() || std::time::Instant::now() >= deadline {
                return result;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
    };
    wait_until_idle()?;
    let first = install(store, &client, "1.0.0")?;
    let start = || -> Result<Child> {
        let (_, current) = ma_store::current(store, &control)?.unwrap();
        let plan = preview_native(&game, &current, NativeMode::Offline)?;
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
    drop(running);
    wait_until_idle()?;
    fs::remove_file(game.join("started"))?;
    let broken = install(store, &client, "1.0.1")?;
    assert!(start().unwrap_err().to_string().contains("Could not start"));
    wait_until_idle()?;
    assert!(!game.join("started").exists());
    assert_eq!(ma_store::current(store, &control)?.unwrap().1, broken);
    install(store, &client, "1.0.2")?;
    assert_eq!(ma_update::previous()?.unwrap().release, "1.0.0");
    assert_eq!(ma_update::rollback(&control)?, first);
    assert!(!game.join("started").exists());
    assert!(start()?.wait()?.success());
    assert_eq!(fs::read(game.join("started"))?, b"offline");
    wait_until_idle()?;
    // MA discovers installed packs. Launching takes no pack options and
    // requires neither a catalog nor a repair when the user edits files.
    let plain = || preview_native(&game, &first, NativeMode::Offline);
    let shared = plain()?;
    let path = game.join("graphics/packs/eq-classic-hd");
    fs::create_dir_all(&path)?;
    fs::create_dir_all(game.join("maps/packs/goods"))?;
    fs::write(game.join("maps/packs/goods/commons.txt"), b"my map")?;
    let cache = game.join(".eq-launcher-graphics");
    fs::create_dir(&cache)?;
    fs::write(cache.join("active.json"), b"stale")?;
    fs::write(game.join("qeynos.s3d"), b"my textures")?;
    fs::write(path.join("example.s3d"), b"edited pack")?;
    fs::remove_file(game.join("started"))?;
    assert!(launch(&shared)?.wait()?.success());
    wait_until_idle()?;
    assert_eq!(fs::read(game.join("started"))?, b"offline");
    let lock = fs::File::create(cache.join("switch.lock"))?;
    lock.try_lock()?;
    fs::remove_file(game.join("started"))?;
    assert!(launch(&plain()?).is_err());
    assert!(!game.join("started").exists());
    drop(lock);
    assert!(launch(&plain()?)?.wait()?.success());
    wait_until_idle()?;
    assert_eq!(fs::read(game.join("qeynos.s3d"))?, b"my textures");
    assert_eq!(fs::read(path.join("example.s3d"))?, b"edited pack");
    assert_eq!(fs::read(original)?, b"original stays intact");
    Ok(())
}
