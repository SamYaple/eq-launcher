use super::*;
use eq_install::{Control, manifest, repair, scan};
use std::fs;

#[test]
fn unavailable_allowances_block_replacements_only() -> Result<()> {
    let unavailable = || Err(anyhow::anyhow!("No user settings directory"));
    assert!(repair_config(unavailable(), true).is_err());
    assert_eq!(repair_config(unavailable(), false)?, None);
    let path = PathBuf::from("settings/allowed-files.json");
    for replace in [false, true] {
        assert_eq!(
            repair_config(Ok(path.clone()), replace)?,
            Some(path.clone())
        );
    }
    Ok(())
}

#[test]
fn allow_some_all_restart_revoke_and_detect_new_edits() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("install");
    let donor = temp.path().join("donor");
    let config = temp.path().join("settings/allowed-files.json");
    fs::create_dir_all(root.join("maps"))?;
    fs::create_dir(&donor)?;
    for name in ["core.dat", "classic.dat", "maps/demo.txt"] {
        fs::write(root.join(name), "custom")?;
    }
    fs::write(root.join("local.ini"), "private")?;
    let selection = manifest::resolve(
        include_bytes!("../../../../manifests/demo.json"),
        "classic",
        &["maps".into(), "luclin".into()],
    )?;
    let control = Control {
        cancel: &false.into(),
        progress: &|_, _| {},
    };
    let reload = || Review::load(Ok(config.clone()), &root, selection.clone());
    let scan = || scan::inspect(&root, &selection, &control);
    let preview =
        || repair::preview_with_exceptions(&root, &donor, &selection, &control, Some(&config));
    let report = scan()?;
    let mut review = reload();
    let allowed = |r: &Review, report: &Report| {
        report
            .findings
            .iter()
            .filter(|f| r.category(f) == Tab::Allowed)
            .count()
    };
    assert!(!config.exists());
    for (i, f) in report.findings.iter().enumerate() {
        if f.path == "core.dat" || f.path == "classic.dat" {
            review.indices.insert(i);
        }
    }
    review.update(&report, false)?;
    assert_eq!(allowed(&reload(), &report), 2);
    review.update(&report, true)?;
    let mut restarted = reload();
    assert_eq!(allowed(&restarted, &report), 3);
    assert_eq!(preview()?.unresolved().len(), 2);
    let reverse =
        repair::preview_with_exceptions(&donor, &root, &selection, &control, Some(&config))?;
    assert!(reverse.additions().is_empty());
    restarted.tab = Tab::Allowed;
    restarted.indices.insert(
        report
            .findings
            .iter()
            .position(|f| f.path == "maps/demo.txt")
            .unwrap(),
    );
    restarted.update(&report, false)?;
    assert_eq!(allowed(&reload(), &report), 2);
    fs::write(root.join("core.dat"), "CUSTOM")?;
    let next = scan()?;
    assert_eq!(allowed(&reload(), &next), 1);
    assert_eq!(preview()?.unresolved().len(), 4);
    assert_eq!(fs::read_to_string(root.join("local.ini"))?, "private");
    Ok(())
}
