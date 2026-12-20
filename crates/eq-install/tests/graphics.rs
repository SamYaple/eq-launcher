//! Synthetic schema example only. No game data, archive parsing or rendering.
//! Each file contains an ASCII path without a trailing newline. Legacy packs
//! supply those same bytes at the original path instead of in a pack folder.
use eq_install::{Control, Kind, State, manifest, repair, scan};
use std::{fs, sync::atomic::AtomicBool};

const DEMO: &[u8] = include_bytes!("../../../manifests/graphics-demo.json");
const BASE: &str = "example.dds";
const BRIGHT: &str = "graphics/packs/bright/example.dds";
const TREE: &str = "graphics/packs/bright/forest.s3d/tree.bmp";
const DARK: &str = "graphics/packs/dark/example.dds";

fn control() -> Control<'static> {
    static CANCEL: AtomicBool = AtomicBool::new(false);
    Control {
        cancel: &CANCEL,
        progress: &|_, _| {},
    }
}

#[test]
fn classic_profiles_share_variant_bytes_and_keep_a_distinct_stock_texture() -> anyhow::Result<()> {
    let demo = include_bytes!("../../../manifests/demo.json");
    let ids = ["eq-classic-hd", "highres-4x-hd"];
    let native = manifest::resolve(demo, "classic", &ids.map(String::from))?;
    let stock = manifest::resolve(demo, "classic-original", &[])?;
    let base = stock.files.iter().find(|f| f.path == "demo.dds").unwrap();
    assert_eq!(base.component, "stock-texture");
    let tmp = tempfile::tempdir()?;
    let payload = tmp.path().join("demo.dds");
    fs::write(&payload, &base.path)?;
    assert_eq!(eq_install::hash_file(&payload, &control())?, base.sha256);
    for id in ids {
        let original = manifest::resolve(demo, "classic-original", &[format!("legacy-{id}")])?;
        let selected = original.files.iter().find(|f| f.path == base.path).unwrap();
        let cached = native.files.iter().find(|f| f.component == id).unwrap();
        assert_eq!(selected.component, format!("legacy-{id}"));
        assert_eq!(selected.kind, Kind::Required);
        assert_eq!(cached.kind, Kind::Skin);
        assert_eq!(cached.path, format!("graphics/packs/{id}/demo.dds"));
        assert_eq!(selected.size, cached.size);
        assert_eq!(selected.sha256, cached.sha256);
        assert_ne!(selected.sha256, base.sha256);
        fs::write(&payload, &cached.path)?;
        assert_eq!(eq_install::hash_file(&payload, &control())?, cached.sha256);
    }
    Ok(())
}

#[test]
fn native_packs_install_together_without_changing_base_files() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let donor = root.join("donor");
    let target = root.join("target");
    fs::create_dir(&target)?;
    fs::write(target.join(BASE), BASE)?;
    fs::write(target.join("forest.s3d"), "forest.s3d")?;
    for name in [BRIGHT, TREE, DARK] {
        let path = donor.join(name);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, name)?;
    }

    let both = manifest::resolve(DEMO, "native", &["dark".into(), "bright".into()])?;
    let plan = repair::preview(&target, &donor, &both, &control())?;
    assert!(plan.unresolved().is_empty());
    assert_eq!(
        plan.additions()
            .iter()
            .map(|entry| entry.path.as_str())
            .collect::<Vec<_>>(),
        [BRIGHT, TREE, DARK]
    );
    assert!(!target.join("graphics").exists());
    assert_eq!(repair::apply(&plan, &control())?, 3);
    let report = scan::inspect(&target, &both, &control())?;
    assert_eq!(
        report
            .findings
            .iter()
            .filter(|f| f.state == State::Verified)
            .count(),
        4
    );

    let dark = manifest::resolve(DEMO, "native", &["dark".into()])?;
    let report = scan::inspect(&target, &dark, &control())?;
    for name in [BRIGHT, TREE] {
        assert!(
            report
                .findings
                .iter()
                .any(|f| f.path == name && f.state == State::Excluded)
        );
    }
    assert!(
        repair::preview(&target, &donor, &dark, &control())?
            .additions()
            .is_empty()
    );
    for name in [BASE, "forest.s3d", BRIGHT, TREE, DARK] {
        assert_eq!(fs::read(target.join(name))?, name.as_bytes());
    }

    fs::write(target.join(BRIGHT), "custom.dds")?;
    let plan = repair::preview(&target, &donor, &both, &control())?;
    assert_eq!(plan.unresolved().len(), 1);
    assert_eq!(repair::apply(&plan, &control())?, 0);
    assert_eq!(fs::read(target.join(BRIGHT))?, b"custom.dds");
    Ok(())
}

#[test]
fn legacy_override_changes_expected_bytes_but_preserves_installed_file() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let donor = root.join("donor");
    let target = root.join("target");
    fs::create_dir(&donor)?;
    fs::create_dir(&target)?;
    fs::write(target.join(BASE), BASE)?;

    let stock = manifest::resolve(DEMO, "legacy", &[])?;
    let clean = scan::inspect(&target, &stock, &control())?;
    assert_eq!(clean.findings[0].state, State::Verified);

    for (id, payload) in [("legacy-bright", BRIGHT), ("legacy-dark", DARK)] {
        fs::write(donor.join(BASE), payload)?;
        let selected = manifest::resolve(DEMO, "legacy", &[id.into()])?;
        assert_eq!(selected.files.len(), 1);
        let expected = &selected.files[0];
        assert_eq!(expected.path, BASE);
        assert_eq!(expected.kind, Kind::Required);
        assert_eq!(expected.component, id);
        assert_ne!(stock.files[0].sha256, expected.sha256);
        let report = scan::inspect(&target, &selected, &control())?;
        assert_eq!(report.findings[0].state, State::SizeMismatch);
        let actual = report.findings[0].actual.as_ref().unwrap();
        assert_eq!(actual.sha256, stock.files[0].sha256);
        assert_eq!(
            scan::inspect(&donor, &selected, &control())?.findings[0].state,
            State::Verified
        );
        let plan = repair::preview(&target, &donor, &selected, &control())?;
        assert!(plan.additions().is_empty());
        assert_eq!(plan.unresolved().len(), 1);
        assert_eq!(repair::apply(&plan, &control())?, 0);
        assert_eq!(fs::read(target.join(BASE))?, BASE.as_bytes());
    }
    Ok(())
}

#[test]
fn legacy_conflicts_fail_in_either_order_and_packs_are_profile_specific() {
    for (first, second) in [
        ("legacy-bright", "legacy-dark"),
        ("legacy-dark", "legacy-bright"),
    ] {
        let error = manifest::resolve(DEMO, "legacy", &[first.into(), second.into()])
            .unwrap_err()
            .to_string();
        for detail in ["EQ Classic HD (demo)", "Highres 4X HD (demo)", BASE] {
            assert!(error.contains(detail), "{error}");
        }
    }
    assert!(manifest::resolve(DEMO, "legacy", &["bright".into()]).is_err());
    assert!(manifest::resolve(DEMO, "native", &["legacy-dark".into()]).is_err());
}
