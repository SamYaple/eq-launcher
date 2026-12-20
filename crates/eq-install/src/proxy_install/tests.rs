//! Fixtures are inert byte strings. No network access or program execution.
use super::*;
use crate::hash_file;
use std::{io::Cursor, sync::atomic::AtomicBool};
use zip::{ZipWriter, write::SimpleFileOptions};

const DATA: &[u8] = b"abc";
const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn control() -> Control<'static> {
    static CANCEL: AtomicBool = AtomicBool::new(false);
    Control {
        cancel: &CANCEL,
        progress: &|_, _| {},
    }
}

fn zip(names: &[&str]) -> Result<Vec<u8>> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for name in names {
        writer.start_file(
            *name,
            SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
        )?;
        writer.write_all(DATA)?;
    }
    Ok(writer.finish()?.into_inner())
}

fn fixture(dir: &Path, bytes: &[u8], zipped: bool) -> Result<Plan> {
    let local = dir.join("local.package");
    fs::write(&local, bytes)?;
    let synthetic = Release {
        package: Asset {
            name: "fixture",
            size: bytes.len() as u64,
            sha256: hash_file(&local, &control())?,
        },
        executable: Asset {
            name: if zipped {
                "P99LoginProxy.exe"
            } else {
                "P99LoginProxy.AppImage"
            },
            size: DATA.len() as u64,
            sha256: HASH.into(),
        },
        zipped,
    };
    prepare(&dir.join("Portable Proxy"), Some(&local), synthetic)
}

#[test]
fn space_loss_before_transfer_or_unpack_never_publishes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let plan = fixture(&dir.path().canonicalize()?, &zip(&[MEMBER])?, true)?;
    for samples in [&[0][..], &[u64::MAX, 0]] {
        let error = space::with_available(samples, || install(&plan, 0, &control())).unwrap_err();
        assert!(error.to_string().contains("shortfall"));
        assert!(!plan.destination().exists());
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        assert!(plan.local.as_ref().unwrap().is_file());
    }
    Ok(())
}

#[test]
fn reuse_only_an_intact_pinned_executable() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut plan = fixture(&dir.path().canonicalize()?, DATA, false)?;
    plan.release.executable.name = executable_name();
    let root = plan.destination();
    let check = || maintenance::known(root, &maintenance::approved(&plan.release), &control());
    assert_eq!(check()?, None);
    let exe = install(&plan, 0, &control())?;
    let settings = root.join("proxyconfig.ini");
    fs::write(&settings, b"keep")?;
    assert_eq!(check()?.as_ref(), Some(&exe));
    fs::write(&exe, b"xyz")?;
    assert!(check().is_err());
    assert_eq!(fs::read(&exe)?, b"xyz");
    fs::remove_file(&exe)?;
    assert!(check().is_err());
    assert_eq!(fs::read(settings)?, b"keep");
    Ok(())
}

#[test]
fn fresh_install_has_only_the_expected_file_and_no_reinstall() -> Result<()> {
    for (bytes, zipped) in [(zip(&[MEMBER])?, true), (DATA.to_vec(), false)] {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let plan = fixture(&root, &bytes, zipped)?;
        assert!(!plan.destination().exists());
        assert_eq!(plan.budgets().len(), 1);
        let exe = install(&plan, 0, &control())?;
        assert!(exe.is_absolute());
        assert_eq!(exe, plan.destination().join(plan.release.executable.name));
        assert_eq!(fs::read(&exe)?, DATA);
        #[cfg(unix)]
        if !zipped {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(fs::metadata(&exe)?.permissions().mode() & 0o111, 0);
        }
        assert_eq!(fs::read_dir(plan.destination())?.count(), 1);
        assert_eq!(fs::read(root.join("local.package"))?, bytes);
        assert!(install(&plan, 0, &control()).is_err());
        assert_eq!(fs::read(&exe)?, DATA);
        assert_eq!(fs::read_dir(&root)?.count(), 2);
    }
    Ok(())
}

#[test]
fn malformed_zip_layouts_fail_after_package_verification() -> Result<()> {
    for bytes in [
        zip(&["nested/P99LoginProxy-2.0.1.exe"])?,
        zip(&["../other.exe"])?,
        zip(&[MEMBER, "extra.txt"])?,
        vec![0; 50],
    ] {
        let dir = tempfile::tempdir()?;
        let plan = fixture(dir.path(), &bytes, true)?;
        assert!(install(&plan, 0, &control()).is_err());
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    }
    Ok(())
}

#[test]
fn revalidates_package_and_payload_independently() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut plan = fixture(dir.path(), &zip(&[MEMBER])?, true)?;
    let local = plan.local.as_ref().unwrap();
    let original = fs::read(local)?;
    for size in [original.len() - 1, original.len(), original.len() + 1] {
        fs::write(local, vec![0; size])?;
        assert!(install(&plan, 0, &control()).is_err());
    }
    fs::write(local, &original)?;
    plan.release.executable.sha256 = "0".repeat(64);
    assert!(install(&plan, 0, &control()).is_err());
    assert!(!plan.destination.exists());
    assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    Ok(())
}

#[test]
fn cancellation_and_invalid_limits_never_publish() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let plan = fixture(dir.path(), &zip(&[MEMBER])?, true)?;
    assert!(install(&plan, crate::transfers::MAX_MB_PER_SEC + 1, &control()).is_err());
    for threshold in [0, plan.release.package.size as usize, usize::MAX] {
        let stop = AtomicBool::new(false);
        let ctl = Control {
            cancel: &stop,
            progress: &|done, total| {
                if done >= threshold.min(total) {
                    stop.store(true, Ordering::Relaxed)
                }
            },
        };
        assert!(install(&plan, 0, &ctl).is_err());
        assert!(stop.load(Ordering::Relaxed));
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
    }
    Ok(())
}

#[test]
fn concurrent_destination_creation_never_replaced() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let plan = fixture(dir.path(), DATA, false)?;
    let ctl = Control {
        progress: &|done, total| {
            if done == total {
                fs::create_dir(plan.destination()).unwrap();
            }
        },
        ..control()
    };
    assert!(install(&plan, 0, &ctl).is_err());
    assert_eq!(fs::read_dir(plan.destination())?.count(), 0);
    let payload = dir.path().join("staged");
    fs::create_dir(&payload)?;
    assert!(publish(&payload, plan.destination()).is_err());
    assert!(payload.exists());
    Ok(())
}

#[test]
fn refuses_extra_files_in_staging() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let payload = dir.path().join("payload");
    fs::create_dir(&payload)?;
    let plan = fixture(dir.path(), DATA, false)?;
    let exe = &plan.release.executable;
    fs::write(payload.join(exe.name), DATA)?;
    check_payload(&payload, exe)?;
    fs::write(payload.join("other.txt"), DATA)?;
    assert!(check_payload(&payload, exe).is_err());
    Ok(())
}

#[test]
fn refuse_untrusted_redirects_and_unsafe_destinations() -> Result<()> {
    for url in [
        "http://github.com/x",
        "https://github.com.invalid/x",
        "https://user@github.com/x",
        "https://github.com:8888/x",
    ] {
        assert!(!permitted(&Url::parse(url)?));
    }
    assert!(permitted(&Url::parse(
        "https://release-assets.githubusercontent.com/x"
    )?));
    let dir = tempfile::tempdir()?;
    let plan = fixture(dir.path(), DATA, false)?;
    for path in [".git", "sub/../proxy", "con", "local.package"] {
        assert!(prepare(&dir.path().join(path), None, plan.release.clone()).is_err());
    }
    Ok(())
}
