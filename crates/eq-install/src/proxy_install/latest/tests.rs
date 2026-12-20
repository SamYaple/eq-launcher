use super::*;
use crate::hash_file;
use std::io::Cursor;
use zip::{ZipWriter, write::SimpleFileOptions};

fn control() -> Control<'static> {
    static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    Control {
        cancel: &STOP,
        progress: &|_, _| {},
    }
}

#[test]
#[ignore = "Downloads GitHub's latest verified proxy into a private scratch tree. Does not run it."]
fn live_managed_proxy() -> Result<()> {
    let scratch = tempfile::tempdir()?;
    let destination = scratch.path().join("EQ");
    fs::create_dir(&destination)?;
    let ini = destination.join("proxyconfig.ini");
    fs::write(&ini, b"preserve")?;
    let package = latest(None, &control())?.context("No GitHub release checksums")?;
    let path = managed(&destination, 60, &control())?;
    ensure!(existing(&destination, &control())? == Some(path.clone()));
    ensure!(fs::read(&ini)? == b"preserve");
    ensure!(managed(&destination, 0, &control())? == path);
    eprintln!(
        "Verified {} from GitHub, {} bytes installed. No executable launched.",
        package.name,
        fs::metadata(path)?.len()
    );
    Ok(())
}

#[test]
fn read_only_version_check_skips_missing_and_unknown_files_and_keeps_offline_versions() -> Result<()>
{
    let tmp = tempfile::tempdir()?;
    let game = tmp.path().join("game");
    let config = tmp.path().join("profile");
    fs::create_dir(&game)?;
    let exe = game.join(executable_name());
    let no_request = || panic!("Unexpected release request");
    assert_eq!(check_version(&game, &control())?, None);
    fs::write(&exe, b"test")?;
    let mut pinned = release()?;
    assert!(
        check_with(
            &game,
            &control(),
            &pinned,
            || Ok(config.clone()),
            no_request
        )
        .is_err()
    );
    assert!(!config.exists());
    let local = observed(&game, &control())?;
    pinned.executable.size = local.size;
    pinned.executable.sha256 = local.sha256;
    let check = |reply| check_with(&game, &control(), &pinned, || Ok(config.clone()), || reply);
    let expected = |remote: Option<&str>| Some((VERSION.to_owned(), remote.map(str::to_owned)));
    assert_eq!(check(Ok(None))?, expected(None));
    assert_eq!(
        check(Err(anyhow::anyhow!("network failure")))?,
        expected(None)
    );
    let package = |hash: String| Package {
        version: VERSION.into(),
        name: pinned.package.name.into(),
        digest: hash,
    };
    assert_eq!(
        check(Ok(Some(package(pinned.package.sha256.clone()))))?,
        expected(Some(VERSION))
    );
    assert_eq!(check(Ok(Some(package("0".repeat(64)))))?, expected(None));
    let next = Package {
        version: "2.0.2".into(),
        name: "P99LoginProxy-2.0.2.zip".into(),
        digest: "a".repeat(64),
    };
    assert_eq!(check(Ok(Some(next)))?, expected(Some("2.0.2")));
    assert_eq!(fs::read(&exe)?, b"test");
    assert_eq!(fs::read_dir(&game)?.count(), 1);
    assert!(!config.exists());
    Ok(())
}

#[test]
fn receipt_version_check_detects_changes_and_cancellation() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let game = tmp.path().join("game");
    fs::create_dir(&game)?;
    let config = tmp.path().join("profile");
    let exe = game.join(executable_name());
    fs::write(&exe, b"updated")?;
    let receipt = Receipt {
        version: "2.0.2".into(),
        executable: observed(&game, &control())?,
    };
    let path = receipt_path(&config, &receipt.executable);
    preferences::save(&path, &receipt)?;
    let bytes = fs::read(&path)?;
    let get = || Ok(config.clone());
    let pinned = release()?;
    assert_eq!(
        check_with(&game, &control(), &pinned, get, || Ok(None))?,
        Some(("2.0.2".into(), None))
    );
    assert_eq!(
        check_with(&game, &control(), &pinned, get, || Ok(Some(Package {
            version: VERSION.into(),
            name: pinned.package.name.into(),
            digest: pinned.package.sha256.clone()
        })))?,
        Some(("2.0.2".into(), None))
    );
    let stop = std::sync::atomic::AtomicBool::new(false);
    let ctl = Control {
        cancel: &stop,
        ..control()
    };
    assert!(
        check_with(&game, &ctl, &pinned, get, || {
            stop.store(true, Ordering::Relaxed);
            Ok(None)
        })
        .is_err()
    );
    assert!(
        check_with(&game, &control(), &pinned, get, || {
            fs::write(&exe, b"changed")?;
            Ok(None)
        })
        .is_err()
    );
    assert_eq!(fs::read(&path)?, bytes);
    Ok(())
}

#[test]
fn release_checksums_are_exact_and_stable() -> Result<()> {
    let zip = format!("{}  P99LoginProxy-2.0.1.zip\n", "a".repeat(64));
    let linux = format!("{}  P99LoginProxy-2.0.1-x86_64.AppImage\n", "b".repeat(64));
    let mac = format!("{}  P99LoginProxy-2.0.1-universal.dmg\n", "c".repeat(64));
    let sums = format!("{zip}{linux}");
    let all = format!("{sums}{mac}");
    for list in [&sums, &all] {
        let win = parse(list.as_bytes(), true)?;
        assert_eq!(win.name, "P99LoginProxy-2.0.1.zip");
        assert_eq!(win.digest, "a".repeat(64));
        let app = parse(list.as_bytes(), false)?;
        assert_eq!(app.name, "P99LoginProxy-2.0.1-x86_64.AppImage");
        assert_eq!(app.digest, "b".repeat(64));
    }
    let next = all.replace("2.0.1", "2.0.2");
    assert_eq!(parse(next.as_bytes(), true)?.version, "2.0.2");
    for invalid in [
        sums.replace("2.0.1", "2.0.0"),
        sums.replace("2.0.1", "2.0.2-rc.1"),
        sums.replacen("2.0.1", "2.0.2", 1),
        sums.replace("P99LoginProxy", "../proxy"),
        sums.replace("aaa", "zzz"),
        format!("{zip}{mac}"),
        format!("{linux}{zip}"),
        format!("{zip}{zip}"),
        format!("{sums}{linux}"),
        format!("{mac}{sums}"),
        format!("{all}{mac}"),
        format!("{sums}{}", mac.replace("2.0.1", "2.0.2")),
        all.replace("universal.dmg", "macos-universal.dmg"),
        all.replace("universal.dmg", "darwin.zip"),
        all.replace("universal.dmg", "universal.app.tar.gz"),
        all.replace("ccc", "CCC"),
        all.replace("  P99", " P99"),
        format!("{sums}extra\n"),
    ] {
        for windows in [true, false] {
            assert!(parse(invalid.as_bytes(), windows).is_err(), "{invalid}");
        }
    }
    Ok(())
}

fn package(root: &Path, name: &str) -> Result<(Package, Vec<u8>)> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    zip.start_file(name, SimpleFileOptions::default())?;
    zip.write_all(b"synthetic")?;
    let bytes = zip.finish()?.into_inner();
    let path = root.join("test.zip");
    fs::write(&path, &bytes)?;
    Ok((
        Package {
            version: "2.0.2".into(),
            name: "P99LoginProxy-2.0.2.zip".into(),
            digest: hash_file(&path, &control())?,
        },
        bytes,
    ))
}

#[test]
fn missing_partial_and_changed_proxy_leave_settings_and_unknown_bytes_alone() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let config = tmp.path().join("profile");
    let folder = tmp.path().join("Selected game");
    let ini = folder.join("proxyconfig.ini");
    let (release, bytes) = package(tmp.path(), "P99LoginProxy-2.0.2.exe")?;
    let install = || {
        let dest = Destination::open(&folder, &control())?;
        qualify(&dest, &config, &release, None, &control(), || {
            Ok((bytes.len() as u64, bytes.as_slice()))
        })
    };
    assert!(install().is_err());
    assert!(!folder.exists());
    fs::create_dir(&folder)?;
    assert!(existing(&folder, &control())?.is_none());
    space::with_available(&[0], || assert!(install().is_err()));
    assert_eq!(fs::read_dir(&folder)?.count(), 0);
    let exe = install()?;
    assert_eq!(exe, folder.join(executable_name()));
    assert_eq!(cached(&folder, &config, &control())?, exe);
    fs::remove_file(&exe)?;
    fs::write(&ini, b"preserve")?;
    assert_eq!(install()?, exe);
    assert_eq!(fs::read(&exe)?, b"synthetic");
    let fresh_profile = tmp.path().join("unseen");
    assert!(cached(&folder, &fresh_profile, &control()).is_err());
    let dest = Destination::open(&folder, &control())?;
    qualify(&dest, &fresh_profile, &release, None, &control(), || {
        Ok((bytes.len() as u64, bytes.as_slice()))
    })?;
    assert_eq!(cached(&folder, &fresh_profile, &control())?, exe);
    fs::write(&exe, b"untrusted")?;
    assert!(cached(&folder, &config, &control()).is_err());
    assert!(install().is_err());
    assert_eq!(fs::read(&exe)?, b"untrusted");
    assert_eq!(fs::read(&ini)?, b"preserve");
    Ok(())
}

#[test]
fn never_publish_bad_member_hash_or_destination_race() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let folder = tmp.path().join("Selected game");
    fs::create_dir(&folder)?;
    let config = tmp.path().join("profile");
    let run = |pkg: &Package, bytes: &[u8], race: bool| {
        let dest = Destination::open(&folder, &control())?;
        qualify(&dest, &config, pkg, None, &control(), || {
            if race {
                fs::write(folder.join(executable_name()), b"winner")?;
            }
            Ok((bytes.len() as u64, bytes))
        })
    };
    let (wrong, bytes) = package(tmp.path(), "other.exe")?;
    assert!(run(&wrong, &bytes, false).is_err());
    let (good, bytes) = package(tmp.path(), "P99LoginProxy-2.0.2.exe")?;
    assert!(run(&wrong, &bytes, false).is_err());
    assert_eq!(fs::read_dir(&folder)?.count(), 0);
    assert!(run(&good, &bytes, true).is_err());
    assert_eq!(fs::read_dir(&folder)?.count(), 1);
    assert_eq!(fs::read(folder.join(executable_name()))?, b"winner");
    assert!(!config.exists());
    Ok(())
}
