//! Public donor workflow using only synthetic manifests and disposable trees.
use anyhow::Result;
use eq_install::{Control, Entry, Kind, Selection, State, manifest, repair, scan};
use std::{fs, path::Path, sync::atomic::AtomicBool};

const DEMO: &[u8] = include_bytes!("../../../manifests/demo.json");

fn control() -> Control<'static> {
    static CANCEL: AtomicBool = AtomicBool::new(false);
    Control {
        cancel: &CANCEL,
        progress: &|_, _| {},
    }
}

fn write(root: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(path, bytes)?;
    Ok(())
}

fn verified(target: &Path, selection: &Selection) -> Result<()> {
    let report = scan::inspect(target, selection, &control())?;
    assert_eq!(report.findings.len(), selection.files.len());
    assert!(report.findings.iter().all(|f| f.state == State::Verified));
    Ok(())
}

#[test]
fn empty_then_selective_expansion_repair_uses_the_requested_inventory() -> Result<()> {
    let donor = tempfile::tempdir()?;
    let target = tempfile::tempdir()?;
    let classic = manifest::resolve(DEMO, "classic", &[])?;
    let expansion = manifest::resolve(DEMO, "classic", &["luclin".into()])?;
    for name in [
        "classic.dat",
        "core.dat",
        "shared.dat",
        "maps/demo.txt",
        "eqclient.ini",
        "unlisted.dat",
    ] {
        write(donor.path(), name, name.as_bytes())?;
    }
    // A local version label or same-sized file from another release cannot
    // override the expected digest in the selected inventory.
    write(donor.path(), "manifest.json", b"untrusted")?;
    write(donor.path(), "luclin.dat", b"LUCLIN.DAT")?;
    let preview =
        |selection: &Selection| repair::preview(target.path(), donor.path(), selection, &control());
    let base = preview(&classic)?;
    assert_eq!(base.additions(), classic.files);
    assert_eq!(fs::read_dir(target.path())?.count(), 0);
    assert_eq!(repair::apply(&base, &control())?, 2);
    verified(target.path(), &classic)?;

    let partial = preview(&expansion)?;
    assert_eq!(
        partial.unresolved(),
        ["luclin.dat: missing, source SHA-256 differs"]
    );
    assert_eq!(partial.additions().len(), 1);
    assert_eq!(partial.additions()[0].path, "shared.dat");
    assert_eq!(repair::apply(&partial, &control())?, 1);
    assert!(!target.path().join("luclin.dat").exists());
    assert_eq!(fs::read(donor.path().join("luclin.dat"))?, b"LUCLIN.DAT");
    write(donor.path(), "luclin.dat", b"luclin.dat")?;
    let retry = preview(&expansion)?;
    assert_eq!(retry.additions().len(), 1);
    assert_eq!(retry.additions()[0].path, "luclin.dat");
    assert_eq!(repair::apply(&retry, &control())?, 1);
    verified(target.path(), &expansion)?;
    assert!(preview(&expansion)?.additions().is_empty());
    assert_eq!(fs::read_dir(donor.path())?.count(), 8);
    Ok(())
}

#[test]
fn lost_or_replaced_share_needs_a_fresh_preview_after_partial_progress() -> Result<()> {
    let root = tempfile::tempdir()?;
    let source = root.path().join("mounted share");
    let detached = root.path().join("detached");
    let target = tempfile::tempdir()?;
    let selected = manifest::resolve(DEMO, "classic", &[])?;
    for file in &selected.files {
        write(&source, &file.path, file.path.as_bytes())?;
    }
    let original = repair::preview(target.path(), &source, &selected, &control())?;
    let disconnect = |done, _| {
        if done == 1 {
            fs::rename(&source, &detached).unwrap();
        }
    };
    let interrupt = Control {
        progress: &disconnect,
        ..control()
    };
    assert!(repair::apply(&original, &interrupt).is_err());
    assert_eq!(fs::read(target.path().join("classic.dat"))?, b"classic.dat");
    assert!(!target.path().join("core.dat").exists());
    assert!(repair::preview(target.path(), &source, &selected, &control()).is_err());

    // Simulate a reconnect followed by another share mounting at the exact
    // same name and offering identical bytes after review.
    fs::rename(&detached, &source)?;
    let stale = repair::preview(target.path(), &source, &selected, &control())?;
    fs::rename(&source, &detached)?;
    write(&source, "core.dat", b"core.dat")?;
    assert!(repair::apply(&stale, &control()).is_err());
    assert!(!target.path().join("core.dat").exists());
    let retry = repair::preview(target.path(), &source, &selected, &control())?;
    assert_eq!(repair::apply(&retry, &control())?, 1);
    verified(target.path(), &selected)?;

    // A disconnect during the last progress callback must invalidate the
    // preview too, even when the available files have already been read.
    let empty = tempfile::tempdir()?;
    let detach_again = |done, total| {
        if done == total {
            fs::rename(&source, root.path().join("lost")).unwrap();
        }
    };
    let interrupted = Control {
        progress: &detach_again,
        ..control()
    };
    assert!(repair::preview(empty.path(), &source, &selected, &interrupted).is_err());
    assert_eq!(fs::read_dir(empty.path())?.count(), 0);
    Ok(())
}

#[test]
fn even_matching_settings_and_logs_are_not_imported() -> Result<()> {
    let donor = tempfile::tempdir()?;
    let target = tempfile::tempdir()?;
    let mut selected = manifest::resolve(DEMO, "classic", &[])?;
    let template = selected.files[0].clone();
    selected.files.clear();
    let private = [
        "EQHOST.TXT",
        "login-servers.txt",
        "EqLog_Example_Blue.txt",
        "logs/session.txt",
        "userdata/notes.txt",
        "settings.xml",
        "credentials.dat",
        "accounts.xml",
        "eqclient.ini",
    ];
    let stock = [
        "eqstr_us.txt",
        "spells_us.txt",
        "uifiles/default/EQUI_Inventory.xml",
        "zones/demo.s3d",
    ];
    for name in private.iter().chain(stock.iter()) {
        write(donor.path(), name, template.path.as_bytes())?;
        selected.files.push(Entry {
            path: (*name).into(),
            kind: Kind::Required,
            ..template.clone()
        });
    }
    let plan = repair::preview(target.path(), donor.path(), &selected, &control())?;
    // Login routing and player preferences need no repair, even when absent.
    assert_eq!(plan.unresolved().len(), private.len() - 3);
    for setting in ["EQHOST.TXT", "eqclient.ini", "login-servers.txt"] {
        assert!(plan.unresolved().iter().all(|s| !s.starts_with(setting)));
    }
    assert_eq!(repair::apply(&plan, &control())?, stock.len());
    for name in private {
        assert!(!target.path().join(name).exists());
        assert_eq!(fs::read(donor.path().join(name))?, template.path.as_bytes());
    }
    for name in stock {
        assert_eq!(
            fs::read(target.path().join(name))?,
            template.path.as_bytes()
        );
    }
    Ok(())
}

#[test]
fn contradictory_selection_never_authorizes_a_copy() -> Result<()> {
    let donor = tempfile::tempdir()?;
    let target = tempfile::tempdir()?;
    let mut selected = manifest::resolve(DEMO, "classic", &[])?;
    write(donor.path(), "classic.dat", b"classic.dat")?;
    selected.excluded.push("CLASSIC.DAT".into());
    assert!(repair::preview(target.path(), donor.path(), &selected, &control()).is_err());
    assert_eq!(fs::read_dir(target.path())?.count(), 0);
    Ok(())
}
