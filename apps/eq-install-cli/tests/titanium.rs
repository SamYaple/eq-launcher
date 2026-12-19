//! Exercise the packaged command. Never confirm the network source or use
//! real game media. All local sources are intentionally tiny invalid files.
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const PRIVATE_NAME: &str = "synthetic-character.ini";
const PRIVATE_CONTENT: &str = "PRIVATE-FIXTURE-CONTENTS";

fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut files = BTreeMap::new();
    for item in fs::read_dir(dir).unwrap() {
        let path = item.unwrap().path();
        if path.is_dir() {
            files.insert(path.clone(), None);
            files.extend(snapshot(&path));
        } else {
            assert!(fs::metadata(&path).unwrap().len() < 1024);
            files.insert(path.clone(), Some(fs::read(path).unwrap()));
        }
    }
    files
}

fn run(target: &str, args: &[&str]) -> (i32, String, String) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let existing = dir.join("existing");
    fs::create_dir(&existing).unwrap();
    fs::create_dir(dir.join("empty")).unwrap();
    fs::write(existing.join(PRIVATE_NAME), PRIVATE_CONTENT).unwrap();
    for name in ["invalid.zip", "disc.iso"] {
        fs::write(dir.join(name), PRIVATE_CONTENT).unwrap();
    }
    let before = snapshot(&dir);
    let output = Command::new(env!("CARGO_BIN_EXE_eq-install-cli"))
        .current_dir(&dir)
        .env("LOCALAPPDATA", &dir)
        .env("XDG_CONFIG_HOME", &dir)
        .args(["install-titanium", "--target", target])
        .args(args)
        .output()
        .unwrap();
    assert!(
        snapshot(&dir) == before,
        "installer changed the fixture tree"
    );
    let out = String::from_utf8_lossy(&output.stdout).into_owned();
    let err = String::from_utf8_lossy(&output.stderr).into_owned();
    for text in [&out, &err] {
        assert!(!text.contains(PRIVATE_NAME) && !text.contains(PRIVATE_CONTENT));
        assert!(!text.contains("Downloading Titanium"));
    }
    (output.status.code().unwrap(), out, err)
}

#[test]
fn archive_source_requires_explicit_confirmation() {
    let (status, out, err) = run("new installation", &[]);
    // Low-space CI hosts must refuse even a preview of this large install.
    if status == 2 && err.contains("Insufficient disk space") {
        assert!(out.is_empty() && err.contains("shortfall"));
        return;
    }
    assert_eq!(status, 0);
    assert!(err.is_empty());
    for detail in [
        "https://archive.org/download/EverQuestTitanium/",
        "3632472747",
        "4867",
        "executables",
        "Peak space required",
        "Download limit  Unlimited",
        "Preview only",
        "--confirm",
    ] {
        assert!(out.contains(detail), "missing preview detail {detail}");
    }
}

#[test]
fn rate_override_is_previewed_without_downloading_or_persisting() {
    let (code, out, err) = run("fresh", &["--max-download-mb-per-sec", "60"]);
    if code == 2 && err.contains("Insufficient disk space") {
        return;
    }
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("Download limit  60 MB/s"));
    let (code, _, err) = run("fresh", &["--max-download-mb-per-sec", "10001"]);
    assert_eq!(code, 2);
    assert!(err.contains("Download limit"));
}

#[test]
fn confirmed_local_install_refuses_any_existing_destination_before_media_checks() {
    for target in ["existing", "empty", "invalid.zip"] {
        let (status, out, err) = run(target, &["--zip", "invalid.zip", "--confirm"]);
        assert_eq!(status, 2);
        assert!(out.is_empty());
        assert!(err.contains("Destination already exists"));
    }
}

#[test]
fn invalid_local_media_is_rejected_without_falling_back_to_download() {
    for (args, detail) in [
        (
            ["--zip", "invalid.zip", "--confirm"],
            "five-disc Titanium ZIP",
        ),
        (
            ["--zip", "missing.zip", "--confirm"],
            "Cannot open selected media",
        ),
        (
            ["--iso", "disc.iso", "--confirm"],
            "five matching Titanium ISO images",
        ),
    ] {
        let (status, out, err) = run("new", &args);
        assert_eq!(status, 2);
        assert!(out.is_empty());
        assert!(err.contains(detail), "expected local media error {detail}");
    }
}

#[test]
fn mutually_exclusive_sources_fail_at_argument_parsing() {
    let (status, out, err) = run("new", &["--zip", "invalid.zip", "--iso", "disc.iso"]);
    assert_eq!(status, 2);
    assert!(out.is_empty());
    assert!(err.contains("--zip") && err.contains("--iso") && err.contains("cannot be used"));
}
