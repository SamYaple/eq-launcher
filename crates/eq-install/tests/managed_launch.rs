//! Run the synthetic client outside the library test process. A recorder
//! starting or exiting during another test's process snapshot can correctly
//! trip the guard against a client whose working directory is unavailable.
#![cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
use anyhow::Result;
use eq_install::{
    Control, hash_file, ma_store, ma_update,
    play::{
        NativeMode, launch, launch_with_control, preview_native, preview_native_with_maps,
        preview_native_with_packs,
    },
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
            if args.len() != 3 {
                assert_eq!(&args[3..7], ["--map-pack", "goods", "--map-pack", "brewalls"]);
                if args.len() > 7 {
                    assert_eq!(&args[7..], ["--graphics-pack", "highres-4x-hd", "--graphics-pack", "eq-classic-hd"]);
                    fs::write("graphics-order", b"highres-4x-hd,eq-classic-hd").unwrap();
                }
                fs::write("ordered", b"goods,brewalls").unwrap();
            }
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
    let selected = ["goods".to_owned(), "brewalls".to_owned()];
    let with_maps =
        |path: &Path| preview_native_with_maps(&game, path, NativeMode::Offline, &selected);
    for id in &selected {
        let folder = game.join("maps/packs").join(id);
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("commons_4.txt"), id)?;
    }
    let plan = with_maps(&first)?;
    let missing = game.join("maps/packs/goods/commons_4.txt");
    fs::remove_file(&missing)?;
    assert!(launch(&plan).is_err(), "removed pack after preview");
    assert!(!game.join("ordered").exists());
    fs::write(missing, "goods")?;
    assert!(launch(&with_maps(&first)?)?.wait()?.success());
    assert_eq!(fs::read(game.join("ordered"))?, b"goods,brewalls");
    wait_until_idle()?;
    let textures = ["highres-4x-hd".into(), "eq-classic-hd".into()];
    let with_both =
        || preview_native_with_packs(&game, &first, NativeMode::Offline, &selected, &textures);
    assert!(with_both().is_err());
    for id in &textures {
        let folder = game.join("graphics/packs").join(id);
        fs::create_dir_all(&folder)?;
        fs::write(folder.join("example.s3d"), id)?;
    }
    let removed = with_both()?;
    let path = game.join("graphics/packs/eq-classic-hd");
    fs::rename(&path, game.join("unused"))?;
    assert!(launch(&removed).is_err());
    fs::rename(game.join("unused"), &path)?;
    let cancelled = with_both()?;
    assert!(!cancelled.verifies_graphics());
    let cancel = AtomicBool::new(true);
    assert!(
        launch_with_control(
            &cancelled,
            &Control {
                cancel: &cancel,
                progress: &|_, _| {}
            }
        )
        .is_err()
    );
    assert!(!game.join("graphics-order").exists());
    assert!(launch(&with_both()?)?.wait()?.success());
    assert_eq!(
        fs::read(game.join("graphics-order"))?,
        b"highres-4x-hd,eq-classic-hd"
    );
    wait_until_idle()?;
    // A switch that starts between preview and spawn cannot silently
    // downgrade the launch to an unverified, independent installation.
    let before_switch = with_both()?;
    fs::create_dir(game.join(".eq-launcher-graphics"))?;
    fs::remove_file(game.join("started"))?;
    assert!(launch(&before_switch).is_err());
    let shared = preview_native(&game, &first, NativeMode::Offline)?;
    assert!(shared.verifies_graphics());
    assert!(launch(&shared).is_err());
    assert!(!game.join("started").exists());
    assert_eq!(fs::read(original)?, b"original stays intact");
    Ok(())
}
