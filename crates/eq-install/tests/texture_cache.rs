//! Original-client texture switching with synthetic ASCII assets only.
use anyhow::Result;
use eq_install::{
    Control, State, manifest,
    repair::{self, graphics},
    scan,
};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
};

const DEMO: &[u8] = include_bytes!("../../../manifests/graphics-demo.json");
const BACKUP: &str = ".eq-launcher-graphics/original/example.dds";
const STOCK: &str = "example.dds";
const BRIGHT: &str = "graphics/packs/bright/example.dds";
const DARK: &str = "graphics/packs/dark/example.dds";

fn control() -> Control<'static> {
    static CANCEL: AtomicBool = AtomicBool::new(false);
    Control {
        cancel: &CANCEL,
        progress: &|_, _| {},
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    target: PathBuf,
    donor: PathBuf,
}

impl Fixture {
    fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let target = root.join("target");
        let donor = root.join("source");
        fs::create_dir(&target)?;
        fs::create_dir(&donor)?;
        fs::write(target.join(STOCK), STOCK)?;
        fs::write(donor.join(STOCK), BRIGHT)?;
        Ok(Self {
            _temp: temp,
            target,
            donor,
        })
    }

    fn preview(&self, pack: Option<&str>, donor: bool) -> Result<graphics::Plan> {
        let extras: Vec<_> = pack.into_iter().map(str::to_owned).collect();
        let changes = manifest::texture_changes(DEMO, "legacy", &extras)?;
        graphics::preview(
            &self.target,
            donor.then_some(self.donor.as_path()),
            &changes,
            &control(),
        )
    }

    fn switch(&self, pack: Option<&str>, donor: bool, expected: &str) -> Result<()> {
        let plan = self.preview(pack, donor)?;
        assert_eq!(plan.changes().len(), 1);
        assert_eq!(graphics::apply(&plan, &control())?, 1);
        assert_eq!(fs::read(self.target.join(STOCK))?, expected.as_bytes());
        Ok(())
    }

    fn assert_stock_only(&self) -> Result<()> {
        assert_eq!(fs::read(self.target.join(STOCK))?, STOCK.as_bytes());
        assert_eq!(fs::read_dir(&self.target)?.count(), 1);
        Ok(())
    }
}

#[test]
fn switch_variants_and_restore_stock_without_the_original_donor() -> Result<()> {
    let f = Fixture::new()?;
    let plan = f.preview(Some("legacy-bright"), true)?;
    assert_eq!(plan.changes().len(), 1);
    f.assert_stock_only()?;
    assert_eq!(graphics::apply(&plan, &control())?, 1);
    assert_eq!(fs::read(f.target.join(STOCK))?, BRIGHT.as_bytes());
    assert_eq!(fs::read(f.donor.join(STOCK))?, BRIGHT.as_bytes());
    assert_eq!(fs::read(f.target.join(BACKUP))?, STOCK.as_bytes());
    assert_eq!(fs::read(f.target.join(BRIGHT))?, BRIGHT.as_bytes());

    // Exercise the per-component donor layout separately from the flat source.
    let dark = f.donor.join(DARK);
    fs::create_dir_all(dark.parent().unwrap())?;
    fs::write(&dark, DARK)?;
    fs::rename(f.donor.join(STOCK), f.donor.join("bright.saved"))?;
    f.switch(Some("legacy-dark"), true, DARK)?;
    assert_eq!(fs::read(&dark)?, DARK.as_bytes());
    fs::rename(&f.donor, f.donor.with_file_name("offline"))?;

    f.switch(None, false, STOCK)?;
    f.switch(Some("legacy-bright"), false, BRIGHT)?;
    f.switch(Some("legacy-dark"), false, DARK)?;
    let repeated = f.preview(Some("legacy-dark"), false)?;
    assert!(repeated.changes().is_empty());
    f.switch(None, false, STOCK)?;
    assert_eq!(fs::read(f.target.join(BACKUP))?, STOCK.as_bytes());

    // Legacy saved both textures in the same folders checked by the native client.
    let native = manifest::resolve(DEMO, "native", &["bright".into(), "dark".into()])?;
    let report = scan::inspect(&f.target, &native, &control())?;
    for path in [STOCK, BRIGHT, DARK] {
        assert!(
            report
                .findings
                .iter()
                .any(|file| file.path == path && file.state == State::Verified),
            "unverified {path}"
        );
    }
    Ok(())
}

#[test]
fn original_client_can_activate_a_pack_installed_for_native() -> Result<()> {
    let f = Fixture::new()?;
    let dark = f.donor.join(DARK);
    fs::create_dir_all(dark.parent().unwrap())?;
    fs::write(&dark, DARK)?;
    let native = manifest::resolve(DEMO, "native", &["dark".into()])?;
    let plan = repair::preview(&f.target, &f.donor, &native, &control())?;
    assert_eq!(repair::apply(&plan, &control())?, 1);
    assert_eq!(fs::read(f.target.join(STOCK))?, STOCK.as_bytes());
    assert!(!f.target.join(BACKUP).exists());
    f.switch(Some("legacy-dark"), false, DARK)?;
    f.switch(None, false, STOCK)?;
    assert_eq!(fs::read(f.target.join(DARK))?, DARK.as_bytes());
    Ok(())
}

#[test]
fn custom_bytes_and_changes_after_preview_are_preserved() -> Result<()> {
    let f = Fixture::new()?;
    let plan = f.preview(Some("legacy-bright"), true)?;
    let custom = "custom!.dds";
    assert_eq!(custom.len(), STOCK.len());
    fs::write(f.target.join(STOCK), custom)?;
    assert!(graphics::apply(&plan, &control()).is_err());
    assert!(f.preview(Some("legacy-bright"), true).is_err());
    assert!(f.preview(None, false).is_err());
    assert_eq!(fs::read(f.target.join(STOCK))?, custom.as_bytes());
    Ok(())
}

#[test]
fn changed_donor_is_not_installed_or_cached_as_a_valid_pack() -> Result<()> {
    let f = Fixture::new()?;
    let plan = f.preview(Some("legacy-bright"), true)?;
    fs::write(f.donor.join(STOCK), "x".repeat(BRIGHT.len()))?;
    assert!(graphics::apply(&plan, &control()).is_err());
    assert!(f.preview(Some("legacy-bright"), false).is_err());
    assert_eq!(fs::read(f.target.join(STOCK))?, STOCK.as_bytes());
    Ok(())
}

#[test]
fn corrupt_stock_backup_cannot_restore_over_a_good_variant() -> Result<()> {
    let f = Fixture::new()?;
    f.switch(Some("legacy-bright"), true, BRIGHT)?;
    let plan = f.preview(None, false)?;
    let backup = f.target.join(BACKUP);
    assert_eq!(fs::read(&backup)?, STOCK.as_bytes());
    fs::write(&backup, "x".repeat(STOCK.len()))?;
    assert!(graphics::apply(&plan, &control()).is_err());
    assert!(f.preview(None, false).is_err());
    assert_eq!(fs::read(f.target.join(STOCK))?, BRIGHT.as_bytes());
    Ok(())
}

#[test]
fn changed_native_pack_is_not_overwritten_even_with_a_valid_donor() -> Result<()> {
    let f = Fixture::new()?;
    f.switch(Some("legacy-bright"), true, BRIGHT)?;
    f.switch(None, false, STOCK)?;
    let plan = f.preview(Some("legacy-bright"), true)?;
    let custom = "x".repeat(BRIGHT.len());
    let native = f.target.join(BRIGHT);
    fs::write(&native, &custom)?;
    assert!(graphics::apply(&plan, &control()).is_err());
    assert!(f.preview(Some("legacy-bright"), true).is_err());
    assert_eq!(fs::read(native)?, custom.as_bytes());
    assert_eq!(fs::read(f.target.join(STOCK))?, STOCK.as_bytes());
    assert_eq!(fs::read(f.target.join(BACKUP))?, STOCK.as_bytes());
    Ok(())
}

#[test]
fn cancellation_before_or_after_the_swap_preserves_stock() -> Result<()> {
    let f = Fixture::new()?;
    let plan = f.preview(Some("legacy-bright"), true)?;
    let stop = AtomicBool::new(true);
    let cancelled = Control {
        cancel: &stop,
        progress: &|_, _| panic!("cancelled plan made progress"),
    };
    assert!(graphics::apply(&plan, &cancelled).is_err());
    f.assert_stock_only()?;

    stop.store(false, Ordering::Relaxed);
    let interrupted = Control {
        cancel: &stop,
        progress: &|done, _| {
            if done == 1 {
                stop.store(true, Ordering::Relaxed);
            }
        },
    };
    assert!(graphics::apply(&plan, &interrupted).is_err());
    assert!(stop.load(Ordering::Relaxed));
    assert_eq!(fs::read(f.target.join(STOCK))?, STOCK.as_bytes());
    Ok(())
}

#[test]
fn native_packs_never_generate_original_client_changes() -> Result<()> {
    let extras = ["bright".to_owned(), "dark".to_owned()];
    assert!(manifest::texture_changes(DEMO, "native", &extras)?.is_empty());
    Ok(())
}
