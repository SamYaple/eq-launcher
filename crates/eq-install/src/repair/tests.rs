use super::*;
use crate::Kind;
use std::sync::atomic::AtomicBool;
use tempfile::TempDir;

const SHA_ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn selection(paths: &[&str]) -> Selection {
    Selection {
        revision: "demo".into(),
        generation: "synthetic".into(),
        files: paths
            .iter()
            .map(|path| Entry {
                path: (*path).into(),
                size: 3,
                sha256: SHA_ABC.into(),
                component: "classic".into(),
                kind: if path.starts_with("maps/") {
                    Kind::Map
                } else {
                    Kind::Required
                },
            })
            .collect(),
        excluded: vec!["later.zone".into()],
    }
}

fn control() -> Control<'static> {
    static CANCEL: AtomicBool = AtomicBool::new(false);
    Control {
        cancel: &CANCEL,
        progress: &|_, _| {},
    }
}

struct Fixture {
    _tmp: TempDir,
    donor: PathBuf,
    target: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let donor = tmp.path().join("source folder");
        let target = tmp.path().join("target folder");
        fs::create_dir(&donor).unwrap();
        fs::create_dir(&target).unwrap();
        Self {
            _tmp: tmp,
            donor,
            target,
        }
    }

    fn plan(&self, paths: &[&str]) -> Plan {
        preview(&self.target, &self.donor, &selection(paths), &control()).unwrap()
    }

    fn assert_empty(&self) {
        assert_eq!(fs::read_dir(&self.target).unwrap().count(), 0);
    }
}

#[test]
fn reject_mounts_on_the_destination_chain_even_on_the_same_device() {
    let f = Fixture::new();
    let target = Root::open(&f.target).unwrap();
    let maps = f.target.join("maps");
    fs::create_dir_all(maps.join("custom")).unwrap();
    let binding = Handle::from_path(&maps).unwrap();
    let id = |dir: &Handle| {
        // The synthetic mount shares the same filesystem as its parent.
        parse_mount_id(if dir == &binding {
            "pos:\t0\nflags:\t0100000\nmnt_id:\t86\nino:\t34\n"
        } else {
            "mnt_id:\t85\n"
        })
    };
    let files = selection(&["maps/custom/demo.txt", "other/demo.txt", "root.dat"]);
    assert!(check_mounts_with(&target, &files.files[0], id).is_err());
    assert!(check_mounts_with(&target, &files.files[1], id).is_ok());
    assert!(check_mounts_with(&target, &files.files[2], id).is_ok());
    assert!(check_mounts_with(&target, &files.files[0], |_| Ok(85)).is_ok());
    assert!(check_mounts_with(&target, &files.files[0], |_| parse_mount_id("ino: 4")).is_err());
    assert!(parse_mount_id("mnt_id: unknown").is_err());
    assert!(!f.target.join("other").exists());
}

#[test]
fn insufficient_space_prevents_even_the_first_addition() {
    let f = Fixture::new();
    fs::write(f.donor.join("one.dat"), b"abc").unwrap();
    fs::write(f.donor.join("two.dat"), b"abc").unwrap();
    let mut plan = f.plan(&["one.dat", "two.dat"]);
    assert!(plan.space_error().is_none());
    // Simulate a total that cannot fit without filling the host drive.
    plan.additions[1].size = u64::MAX;
    assert!(apply(&plan, &control()).is_err());
    f.assert_empty();

    plan.additions[1].size = 3;
    plan.space_error = Some("space unavailable".into());
    assert!(apply(&plan, &control()).is_err());
    f.assert_empty();
}

#[test]
fn empty_install_is_selective_and_idempotent() {
    let f = Fixture::new();
    fs::create_dir(f.donor.join("maps")).unwrap();
    for file in ["a.dat", "maps/b.dat", "eqclient.ini", "later.zone", "junk"] {
        fs::write(f.donor.join(file), b"abc").unwrap();
    }
    let plan = f.plan(&["a.dat", "maps/b.dat", "eqclient.ini"]);
    f.assert_empty();
    assert_eq!(plan.bytes(), 6);
    assert_eq!(plan.additions().len(), 2);
    assert!(plan.unresolved().is_empty());
    assert_eq!(apply(&plan, &control()).unwrap(), 2);
    assert_eq!(fs::read(f.target.join("maps/b.dat")).unwrap(), b"abc");
    assert_eq!(fs::read(f.target.join("a.dat")).unwrap(), b"abc");
    assert_eq!(fs::read_dir(&f.target).unwrap().count(), 2);
    assert_eq!(fs::read_dir(&f.donor).unwrap().count(), 5);
    assert!(f.plan(&["a.dat", "maps/b.dat"]).additions().is_empty());
}

#[test]
fn unresolved_rows_distinguish_installed_files_from_source_failures() {
    let f = Fixture::new();
    fs::write(f.target.join("short.dat"), b"a").unwrap();
    fs::write(f.target.join("different.dat"), b"xyz").unwrap();
    fs::write(f.donor.join("small.dat"), b"ab").unwrap();
    fs::write(f.donor.join("wrong.dat"), b"xyz").unwrap();
    fs::create_dir(f.donor.join("directory.dat")).unwrap();
    fs::create_dir(f.target.join("folder.dat")).unwrap();
    let plan = f.plan(&[
        "short.dat",
        "different.dat",
        "small.dat",
        "wrong.dat",
        "absent.dat",
        "private.ini",
        "directory.dat",
        "folder.dat",
    ]);
    assert!(plan.additions().is_empty());
    assert_eq!(
        plan.unresolved(),
        [
            "short.dat: installed size differs, file preserved",
            "different.dat: installed SHA-256 differs, file preserved",
            "small.dat: missing, source size differs",
            "wrong.dat: missing, source SHA-256 differs",
            "absent.dat: missing from both installation and source",
            "private.ini: missing, protected path or unsupported file type",
            "directory.dat: missing, source path contains a link or conflicting file type",
            "folder.dat: installation path contains a link or conflicting file type",
        ]
    );
}

#[test]
fn partial_donor_preserves_maps_and_existing_corrupt_files() {
    let f = Fixture::new();
    fs::create_dir(f.target.join("maps")).unwrap();
    for file in ["maps/custom.dat", "existing.dat", "prefs.ini", "unknown"] {
        fs::write(f.target.join(file), b"own").unwrap();
    }
    fs::write(f.donor.join("wrong.dat"), b"bad").unwrap();
    fs::write(f.donor.join("good.dat"), b"abc").unwrap();
    let plan = f.plan(&[
        "good.dat",
        "wrong.dat",
        "missing.dat",
        "maps/custom.dat",
        "existing.dat",
    ]);
    assert_eq!(plan.unresolved().len(), 4);
    assert_eq!(apply(&plan, &control()).unwrap(), 1);
    assert!(!f.target.join("wrong.dat").exists());
    assert!(!f.target.join("missing.dat").exists());
    for file in ["maps/custom.dat", "existing.dat", "prefs.ini", "unknown"] {
        assert_eq!(fs::read(f.target.join(file)).unwrap(), b"own");
    }
}

#[test]
fn invalid_selection_and_overlapping_roots_fail_before_writes() {
    let f = Fixture::new();
    for paths in [
        &[][..],
        &["../bad"][..],
        &["a.dat", "A.dat"],
        &[".eq-launcher-X.part"],
    ] {
        assert!(preview(&f.target, &f.donor, &selection(paths), &control()).is_err());
    }
    let parent = f.target.parent().unwrap();
    for (a, b) in [
        (f.target.as_path(), f.target.as_path()),
        (parent, &f.target),
        (&f.target, parent),
    ] {
        assert!(preview(a, b, &selection(&["a.dat"]), &control()).is_err());
    }
    f.assert_empty();
}

#[test]
fn changed_donor_and_disconnected_share_are_safe_to_retry() {
    let f = Fixture::new();
    fs::write(f.donor.join("a.dat"), b"abc").unwrap();
    let plan = f.plan(&["a.dat"]);
    fs::write(f.donor.join("a.dat"), b"BAD").unwrap();
    assert!(apply(&plan, &control()).is_err());
    f.assert_empty();
    fs::rename(&f.donor, f.donor.with_file_name("offline")).unwrap();
    assert!(apply(&plan, &control()).is_err());
    f.assert_empty();
}

#[test]
fn concurrent_creation_and_swapped_root_are_refused() {
    let f = Fixture::new();
    fs::write(f.donor.join("a.dat"), b"abc").unwrap();
    let plan = f.plan(&["a.dat"]);
    fs::write(f.target.join("a.dat"), b"mine").unwrap();
    assert!(apply(&plan, &control()).is_err());
    assert_eq!(fs::read(f.target.join("a.dat")).unwrap(), b"mine");
    fs::rename(&f.target, f.target.with_file_name("previous")).unwrap();
    fs::create_dir(&f.target).unwrap();
    assert!(apply(&plan, &control()).is_err());
    f.assert_empty();
}

#[test]
fn cancellation_and_restart_recheck_verified_files() {
    let f = Fixture::new();
    for file in ["one.dat", "two.dat"] {
        fs::write(f.donor.join(file), b"abc").unwrap();
    }
    let selected = ["one.dat", "two.dat"];
    let plan = f.plan(&selected);
    let cancel = AtomicBool::new(false);
    let stop = Control {
        cancel: &cancel,
        progress: &|done, _| {
            if done == 1 {
                cancel.store(true, Ordering::Relaxed);
            }
        },
    };
    assert!(apply(&plan, &stop).is_err());
    assert_eq!(fs::read(f.target.join("one.dat")).unwrap(), b"abc");
    assert!(!f.target.join("two.dat").exists());
    assert!(preview(&f.target, &f.donor, &selection(&selected), &stop).is_err());

    // Simulate a crash during the next file. Residual scratch files are
    // never treated as evidence that a selected file was already repaired.
    let residue = f.target.join(".eq-launcher-aborted.part");
    fs::write(&residue, b"ab").unwrap();
    let retry = f.plan(&selected);
    assert_eq!(retry.bytes(), 3);
    assert_eq!(apply(&retry, &control()).unwrap(), 1);
    assert_eq!(fs::read(residue).unwrap(), b"ab");
    assert!(f.plan(&selected).additions().is_empty());
}

#[test]
fn copy_is_bounded_and_propagates_storage_errors() {
    struct Full;
    impl Write for Full {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(ErrorKind::StorageFull.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let err = copy_exact(&b"abc"[..], Full, 3, &control()).unwrap_err();
    assert_eq!(
        err.downcast_ref::<std::io::Error>().unwrap().kind(),
        ErrorKind::StorageFull
    );
    let mut data = vec![];
    assert!(copy_exact(&b"abcde"[..], &mut data, 3, &control()).is_err());
    assert_eq!(&data, b"abc");
    assert!(copy_exact(&b"ab"[..], std::io::sink(), 3, &control()).is_err());
}

#[cfg(windows)]
#[test]
fn exclusive_lock_is_reported_without_publishing() {
    use std::os::windows::fs::OpenOptionsExt;
    let f = Fixture::new();
    let a = f.donor.join("a.dat");
    fs::write(&a, b"abc").unwrap();
    let plan = f.plan(&["a.dat"]);
    let _lock = File::options().read(true).share_mode(0).open(a).unwrap();
    assert!(f.plan(&["a.dat"]).unresolved()[0].contains("source file is unreadable"));
    assert!(apply(&plan, &control()).is_err());
    f.assert_empty();
}

#[cfg(any(unix, windows))]
#[test]
fn linked_directories_are_rejected_even_after_preview() {
    let f = Fixture::new();
    let source = f.donor.join("maps");
    let destination = f.target.join("maps");
    let outside = f.target.with_file_name("outside");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&outside).unwrap();
    fs::write(source.join("a.dat"), b"abc").unwrap();
    let plan = f.plan(&["maps/a.dat"]);
    assert_eq!(plan.additions().len(), 1);

    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &destination).unwrap();
    #[cfg(windows)]
    assert!(std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path $env:JUNCTION_PATH -Target $env:JUNCTION_TARGET | Out-Null"])
        .env("JUNCTION_PATH", &destination)
        .env("JUNCTION_TARGET", &outside)
        .status().unwrap().success());

    assert_eq!(f.plan(&["maps/a.dat"]).unresolved().len(), 1);
    assert!(apply(&plan, &control()).is_err());
    assert!(!outside.join("a.dat").exists());
    assert!(preview(&destination, &f.donor, &selection(&["a.dat"]), &control()).is_err());
    fs::create_dir(outside.join("nested")).unwrap();
    let nested = destination.join("nested");
    assert!(preview(&nested, &f.donor, &selection(&["a.dat"]), &control()).is_err());
    assert!(preview(&f.donor, &nested, &selection(&["a.dat"]), &control()).is_err());
    assert_eq!(
        preview(&f.donor, &f.target, &selection(&["maps/b.dat"]), &control())
            .unwrap()
            .unresolved()
            .len(),
        1
    );
}

#[test]
fn unsigned_manifest_cannot_install_programs_or_configure_git() {
    let f = Fixture::new();
    for ext in [
        "ExE", "DLL", "com", "bat", "cmd", "scr", "ps1", "lnk", "msi", "js", "sh", "desktop",
        "vbs", "jar", "url", "ini", "log",
    ] {
        let name = format!("abc.{ext}");
        fs::write(f.donor.join(&name), b"abc").unwrap();
        let plan = f.plan(&[&name]);
        assert!(plan.additions().is_empty(), "unexpected addition {name}");
        assert_eq!(plan.unresolved().len(), 1);
    }
    for name in [".git/config", "a/.Git/hook.txt"] {
        assert!(preview(&f.target, &f.donor, &selection(&[name]), &control()).is_err());
    }
    let metadata = f.donor.join(".git");
    fs::create_dir(&metadata).unwrap();
    assert!(preview(&metadata, &f.target, &selection(&["a.dat"]), &control()).is_err());
    fs::write(f.target.join("present.exe"), b"abc").unwrap();
    let existing = f.plan(&["present.exe"]);
    assert!(existing.unresolved().is_empty());
    assert!(existing.additions().is_empty());
}

#[test]
fn torrent_rechecks_space_before_next_layer_and_reserves_publication() -> Result<()> {
    let f = Fixture::new();
    let selected = selection(&["one.eqg", "two.s3d"]);
    let plan = torrent::preview(
        &f.target,
        &f.donor,
        &selected,
        &selected.files,
        &control(),
        None,
    )?;
    assert_eq!(plan.additions().len(), 2);
    let remaining = std::collections::HashSet::from(["two.s3d"]);
    let initial = plan.budgets()[0].required;
    crate::space::with_available(&[initial - 1, crate::space::MARGIN], || {
        plan.recheck_layer(&remaining).unwrap();
        assert!(
            plan.recheck_layer(&remaining)
                .unwrap_err()
                .to_string()
                .contains("shortfall")
        );
    });
    assert!(!f.target.join("one.eqg").exists());
    Ok(())
}

#[test]
fn torrent_authorizes_only_missing_eligible_data_then_reuses_local_approval() -> Result<()> {
    let f = Fixture::new();
    let staging = f.donor.join("prefs/cache");
    let mut selected = selection(&[
        "zones/one.eqg",
        "eqgame.exe",
        "broken.dat",
        "maps/custom/private.txt",
        "skin.dds",
        "EQhost.TXT",
        "userdata/notes.txt",
        "present.s3d",
        "not-listed.dat",
    ]);
    selected.files[4].kind = Kind::Skin;
    fs::write(f.target.join("broken.dat"), b"own")?;
    fs::write(f.target.join("present.s3d"), b"abc")?;
    let mut available = selected.files[..8].to_vec();
    available.push(selection(&["extra.dat"]).files.remove(0));
    let plan = torrent::preview(&f.target, &staging, &selected, &available, &control(), None)?;
    assert_eq!(plan.additions(), &selected.files[..1]);
    assert_eq!(plan.bytes(), 3);
    assert_eq!(plan.unresolved().len(), 6);
    assert!(plan.unresolved().iter().all(|s| !s.contains("EQhost")));
    assert!(plan.space_error().is_none());
    assert_eq!(plan.budgets().len(), 1);
    // Two files, two relative parent directories, two missing staging
    // ancestors and the private temporary folder on a shared volume.
    assert!(plan.budgets()[0].required >= crate::space::MARGIN + 7 * 4096);
    plan.recheck()?;
    assert!(!f.donor.join("prefs").exists());
    assert!(!f.target.join("zones").exists());

    let stage = plan.create_stage()?;
    let content = stage.path().join("payload");
    fs::create_dir_all(content.join("zones"))?;
    fs::write(content.join("zones/one.eqg"), b"abc")?;
    fs::write(content.join("extra.dat"), b"abc")?;
    let approved = torrent::staged(&plan, &content, &control())?;
    assert!(!f.target.join("zones").exists());
    assert_eq!(approved.additions(), plan.additions());
    assert_eq!(apply(&approved, &control())?, 1);
    assert_eq!(fs::read(f.target.join("zones/one.eqg"))?, b"abc");
    assert_eq!(fs::read(f.target.join("broken.dat"))?, b"own");
    assert!(!f.target.join("extra.dat").exists());
    assert!(plan.recheck().is_err());
    Ok(())
}

#[test]
fn torrent_invalid_catalog_and_unmatched_entries_cannot_start_staging() -> Result<()> {
    let f = Fixture::new();
    let selected = selection(&["a.dat"]);
    let preview =
        |files: &[Entry]| torrent::preview(&f.target, &f.donor, &selected, files, &control(), None);
    for names in [
        &["../a.dat"][..],
        &["a.dat", "A.DAT"],
        &["a.dat", "a.dat/x.dat"],
        &[".git/a.dat"],
    ] {
        assert!(preview(&selection(names).files).is_err());
    }
    let mut available = selected.files.clone();
    available[0].sha256.clear();
    assert!(preview(&available).is_err());
    available[0].sha256 = "0".repeat(64);
    assert!(preview(&available)?.create_stage().is_err());
    available[0].sha256 = SHA_ABC.into();
    available[0].size = 4;
    assert!(preview(&available)?.additions().is_empty());
    assert!(preview(&[])?.additions().is_empty());
    assert!(
        torrent::preview(
            &f.target,
            &f.target.join("cache"),
            &selected,
            &selected.files,
            &control(),
            None
        )
        .is_err()
    );
    let mut huge = selected.clone();
    huge.files[0].size = u64::MAX;
    let blocked = torrent::preview(&f.target, &f.donor, &huge, &huge.files, &control(), None)?;
    assert!(blocked.space_error().is_some() && blocked.create_stage().is_err());
    assert_eq!(fs::read_dir(&f.donor)?.count(), 0);
    f.assert_empty();
    Ok(())
}

#[test]
fn torrent_rejects_stale_targets_corrupt_stage_and_post_verification_edits() -> Result<()> {
    let f = Fixture::new();
    let selected = selection(&["a.dat", "b.dat"]);
    let plan = torrent::preview(
        &f.target,
        &f.donor,
        &selected,
        &selected.files,
        &control(),
        None,
    )?;
    let stage = plan.create_stage()?;
    let verify = || torrent::staged(&plan, stage.path(), &control());
    assert!(torrent::staged(&plan, &f.donor, &control()).is_err());
    fs::write(stage.path().join("a.dat"), b"abc")?;
    assert!(verify().is_err());
    fs::write(stage.path().join("b.dat"), b"bad")?;
    assert!(verify().is_err());
    f.assert_empty();
    fs::write(stage.path().join("b.dat"), b"abc")?;
    let approved = verify()?;
    fs::write(stage.path().join("a.dat"), b"bad")?;
    assert!(apply(&approved, &control()).is_err());
    f.assert_empty();
    fs::write(stage.path().join("a.dat"), b"abc")?;
    fs::write(f.target.join("b.dat"), b"own")?;
    assert!(verify().is_err());
    assert_eq!(fs::read(f.target.join("b.dat"))?, b"own");
    fs::rename(&f.target, f.target.with_file_name("old"))?;
    fs::create_dir(&f.target)?;
    assert!(verify().is_err());
    f.assert_empty();
    Ok(())
}

#[test]
fn torrent_honors_only_installed_exceptions_and_cancellation() -> Result<()> {
    let f = Fixture::new();
    let selected = selection(&["a.dat"]);
    let config = f.donor.join("rules.json");
    let target = f.target.join("a.dat");
    fs::write(&target, b"own")?;
    let difference = Finding {
        path: "a.dat".into(),
        state: State::HashMismatch,
        actual: Some(crate::fingerprint(&target, &control())?),
    };
    Rules::load(&config, &f.target, &selected)?.set(&[&difference], true)?;
    let inspect = |control: &Control<'_>| {
        torrent::preview(
            &f.target,
            &f.donor,
            &selected,
            &selected.files,
            control,
            Some(&config),
        )
    };
    let kept = inspect(&control())?;
    assert!(kept.additions().is_empty() && kept.unresolved().is_empty());
    fs::remove_file(&target)?;
    let plan = inspect(&control())?;
    let stage = plan.create_stage()?;
    fs::write(stage.path().join("a.dat"), b"own")?;
    assert!(torrent::staged(&plan, stage.path(), &control()).is_err());
    let cancelled = Control {
        cancel: &AtomicBool::new(true),
        progress: &|_, _| panic!("cancelled"),
    };
    assert!(inspect(&cancelled).is_err());
    assert!(torrent::staged(&plan, stage.path(), &cancelled).is_err());
    f.assert_empty();
    Ok(())
}
