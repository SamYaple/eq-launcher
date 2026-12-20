//! A renamed copy of this test harness acts as a long-running client. It
//! touches no game files, does not read any user settings, and waits for a single byte on stdin.
use anyhow::{Result, ensure};
use eq_install::{Control, ma_store, manifest, play, repair};
use std::{
    fs,
    io::{self, BufRead, Read, Write},
    process::{Command, Stdio},
    sync::atomic::AtomicBool,
};

#[test]
fn synthetic_process() -> Result<()> {
    let exe = std::env::current_exe()?;
    let name = exe.file_name().unwrap().to_string_lossy();
    if name == "eqgame.exe" || name == format!("ma-client-1.2.3{}", std::env::consts::EXE_SUFFIX) {
        println!("client ready");
        io::stdout().flush()?;
        io::stdin().read_exact(&mut [0])?;
    }
    Ok(())
}

#[test]
fn detached_clients_guard_only_their_installation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let game = temp.path().join("game");
    let other = temp.path().join("other");
    let donor = temp.path().join("donor");
    let store = temp.path().join("managed");
    for dir in [&game, &other, &donor, &store] {
        fs::create_dir(dir)?;
    }
    let control = Control {
        cancel: &AtomicBool::new(false),
        progress: &|_, _| {},
    };
    for path in ["classic.dat", "core.dat"] {
        fs::write(donor.join(path), path)?;
    }
    let selection = manifest::resolve(
        include_bytes!("../../../manifests/demo.json"),
        "classic",
        &[],
    )?;
    let plan = repair::preview(&game, &donor, &selection, &control)?;
    for native in [false, true] {
        let copy = if native {
            store.join(format!("ma-client-1.2.3{}", std::env::consts::EXE_SUFFIX))
        } else {
            game.join("eqgame.exe")
        };
        fs::copy(std::env::current_exe()?, &copy)?;
        let mut child = Command::new(copy)
            .args(["--exact", "synthetic_process", "--nocapture"])
            .current_dir(&game)
            .stdout(Stdio::piped())
            .stdin(Stdio::piped())
            .spawn()?;
        let mut output = io::BufReader::new(child.stdout.take().unwrap());
        let mut line = String::new();
        while !line.contains("client ready") {
            ensure!(
                output.read_line(&mut line)? > 0,
                "synthetic client exited early"
            );
        }

        // The guard has no handle or PID from any prior launch.
        assert!(
            play::check_idle(&game)
                .unwrap_err()
                .to_string()
                .contains("running")
        );
        play::check_idle(&other)?;
        #[cfg(windows)]
        {
            // Test both a duplicate original launch and a cross-client one.
            let preview = play::preview(&game, None)?;
            assert!(
                play::launch(&preview)
                    .unwrap_err()
                    .to_string()
                    .contains("running")
            );
        }
        assert!(
            repair::apply(&plan, &control)
                .unwrap_err()
                .to_string()
                .contains("running")
        );
        assert!(!game.join("core.dat").exists());
        if native {
            assert!(
                ma_store::rollback(&store, &control)
                    .unwrap_err()
                    .to_string()
                    .contains("running")
            );
        } else {
            play::check_ma_store_idle(&store)?;
        }
        play::check_ma_store_idle(&other)?;
        child.stdin.take().unwrap().write_all(&[1])?;
        assert!(child.wait()?.success());
        play::check_idle(&game)?;
        play::check_ma_store_idle(&store)?;
    }
    assert_eq!(repair::apply(&plan, &control)?, 2);
    Ok(())
}
