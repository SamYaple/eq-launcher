use super::*;

const BLOCK: u64 = 4096;
const GIB: u64 = 1024 * 1024 * 1024;

fn file(directory: &str, bytes: u64) -> Allocation {
    Allocation {
        directory: directory.into(),
        bytes,
        present: 0,
    }
}

fn disk(id: u64) -> Volume {
    Volume {
        id: Some(id),
        available: u64::MAX,
        unit: BLOCK,
    }
}

fn plan() -> Plan {
    Plan {
        zip: vec![file("downloads", 8 * GIB)],
        isos: vec![file("temp", 10 * GIB)],
        cabinets: vec![file("temp", 2 * GIB)],
        additions: vec![file("target", 3 * GIB)],
        backups: vec![file("target", GIB)],
        scratch: vec![file("temp", GIB)],
        remove_zip_after_verification: false,
    }
}

#[test]
fn zip_and_isos_must_coexist_even_with_early_cleanup() {
    let mut p = plan();
    let budget = check_with(&p, |_| Ok(disk(1))).unwrap();
    assert_eq!(budget.len(), 1);
    assert_eq!(budget[0].stage, Stage::Install);
    assert_eq!(budget[0].required, 25 * GIB + MARGIN);
    p.remove_zip_after_verification = true;
    let budget = check_with(&p, |_| Ok(disk(1))).unwrap();
    assert_eq!(budget[0].stage, Stage::ExtractIsos);
    assert_eq!(budget[0].required, 19 * GIB + MARGIN);
    p.additions[0].bytes = 10 * GIB;
    let budget = check_with(&p, |_| Ok(disk(1))).unwrap();
    assert_eq!(budget[0].stage, Stage::Install);
    assert_eq!(budget[0].required, 24 * GIB + MARGIN);
}

#[test]
fn separate_volumes_are_probed_once_per_directory() {
    let mut calls = 0;
    let budgets = check_with(&plan(), |dir| {
        calls += 1;
        Ok(disk(if dir == Path::new("downloads") {
            1
        } else if dir == Path::new("temp") {
            2
        } else {
            3
        }))
    })
    .unwrap();
    assert_eq!(calls, 3);
    assert_eq!(
        budgets
            .iter()
            .map(|b| (b.stage, b.required))
            .collect::<Vec<_>>(),
        [
            (Stage::Download, 8 * GIB + MARGIN),
            (Stage::StageCabinets, 13 * GIB + MARGIN),
            (Stage::Install, 4 * GIB + MARGIN),
        ]
    );
}

#[test]
fn aliases_use_shared_peak_and_smallest_available_count() {
    for alias in [None, Some(1)] {
        let budgets = check_with(&plan(), |dir| {
            Ok(if dir == Path::new("target") {
                Volume {
                    id: alias,
                    available: 30 * GIB,
                    unit: BLOCK,
                }
            } else {
                disk(1)
            })
        })
        .unwrap();
        assert_eq!(budgets.len(), 1);
        assert_eq!(budgets[0].directory, Path::new("target"));
        assert_eq!(budgets[0].available, 30 * GIB);
        assert_eq!(budgets[0].required, 25 * GIB + MARGIN);
    }
}

#[test]
fn insufficient_or_unknown_target_stops_the_plan_before_download() {
    let err = check_with(&plan(), |dir| {
        if dir == Path::new("target") {
            Ok(Volume {
                available: 4 * GIB,
                ..disk(2)
            })
        } else {
            Ok(disk(1))
        }
    })
    .unwrap_err()
    .to_string();
    for detail in [
        "target",
        "required 4.06 GiB",
        "available 4.00 GiB",
        "shortfall 64.00 MiB",
        "67108864 bytes",
    ] {
        assert!(err.contains(detail), "{err}");
    }
    for (directory, stage) in [
        ("downloads", "downloading"),
        ("temp", "extracting ISO images"),
        ("target", "installing files"),
    ] {
        let message = check_with(&plan(), |dir| {
            ensure!(dir != Path::new(directory), "unknown");
            Ok(disk(1))
        })
        .unwrap_err()
        .to_string();
        assert!(
            message.contains(stage) && message.contains(directory),
            "{message}"
        );
    }
    assert!(check_with(&plan(), |_| Ok(Volume { unit: 0, ..disk(1) })).is_err());
}

#[test]
fn resume_counts_only_new_allocations_without_crediting_old_zip_bytes() {
    let mut p = plan();
    p.remove_zip_after_verification = true;
    p.zip[0].present = 7 * GIB;
    p.additions[0].present = 2 * GIB;
    let budget = check_with(&p, |_| Ok(disk(1))).unwrap();
    assert_eq!(budget[0].required, 15 * GIB + MARGIN);
    for file in p.zip.iter_mut().chain(&mut p.isos) {
        file.present = file.bytes;
    }
    let budget = check_with(&p, |dir| {
        assert_ne!(dir, Path::new("downloads"));
        Ok(disk(1))
    })
    .unwrap();
    assert_eq!(budget[0].required, 5 * GIB + MARGIN);
    p.zip[0].present += 1;
    assert!(check_with(&p, |_| Ok(disk(1))).is_err());
}

#[test]
fn rounds_per_file_reserves_empty_files_and_rejects_overflow() {
    let mut p = Plan {
        additions: vec![file("target", 0), file("target", 1), file("target", 65537)],
        ..Plan::default()
    };
    let exact = MARGIN + 4 * 65536;
    let budget = check_with(&p, |_| {
        Ok(Volume {
            unit: 65536,
            available: exact,
            ..disk(1)
        })
    })
    .unwrap();
    assert_eq!(budget[0].required, exact);
    for bytes in [u64::MAX, u64::MAX - BLOCK + 1, u64::MAX - 2 * BLOCK + 1] {
        p.additions = vec![file("target", bytes)];
        assert!(check_with(&p, |_| Ok(disk(1))).is_err());
    }
    p.backups.push(file("target", 3 * BLOCK));
    assert!(check_with(&p, |_| Ok(disk(1))).is_err());
}

fn entry(path: &str) -> Entry {
    Entry {
        path: path.into(),
        size: 0,
        sha256: String::new(),
        component: "test".into(),
        kind: crate::Kind::Required,
    }
}

#[test]
fn local_preflight_does_not_create_or_modify_files() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    let missing = root.join("absent");
    assert!(check_additions(&missing, &[]).unwrap().is_empty());
    assert!(check_additions(&missing, &[entry("a")]).is_err());
    assert!(check_additions(&root, &[entry("../unsafe")]).is_err());
    let budgets = check_additions(
        &root,
        &[entry("a"), entry("nested/new/b"), entry("absent/c")],
    )
    .unwrap();
    assert_eq!(budgets.len(), 1);
    let unit = probe(&root).unwrap().unit.max(BLOCK);
    assert_eq!(budgets[0].required, MARGIN + 5 * unit);
    let shared = check_additions(&root, &[entry("a/b/c"), entry("a/d/e"), entry("a/b/f")]).unwrap();
    assert_eq!(shared[0].required, MARGIN + 6 * unit);
    assert!(!root.join("nested/new").exists());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
}

#[cfg(any(windows, unix))]
#[test]
fn reject_linked_destination_ancestors_and_subfolders() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    fs::create_dir_all(root.join("elsewhere/sub")).unwrap();
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd.exe")
            .current_dir(&root)
            .args(["/d", "/c", "mklink", "/J", "linked", "elsewhere"])
            .output()
            .unwrap()
            .status
            .success()
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(root.join("elsewhere"), root.join("linked")).unwrap();
    assert!(check_additions(&root, &[entry("linked/sub/a")]).is_err());
    assert!(check_additions(&root.join("linked/sub"), &[entry("a")]).is_err());
}
