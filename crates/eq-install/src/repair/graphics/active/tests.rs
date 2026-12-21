use super::*;
use serde_json::json;

const STOCK: &str = "titanium-graphics";
const SERVER: &str = "p99-v62-graphics";

fn control() -> Control<'static> {
    static STOP: AtomicBool = AtomicBool::new(false);
    Control {
        cancel: &STOP,
        progress: &|_, _| {},
    }
}

fn fixture() -> Result<Vec<u8>> {
    let file = |path: &str, owner: &str, bytes: &[u8]| {
        json!({
            "path":path,"component":owner,"kind":"required","size":bytes.len(),"sha256":sha256(bytes)
        })
    };
    let mut files = vec![
        file("a.s3d", "graphics-stock", b"aaa"),
        file("z.s3d", "graphics-stock", b"zzz"),
        file("a.s3d", "legacy-bright", b"bbb"),
        file("z.s3d", "legacy-dark", b"ddd"),
    ];
    for path in PROTECTED {
        files.push(file(path, "graphics-stock", b"old"));
        files.push(file(path, "p99-v62", b"new"));
    }
    let replacement = |id: &str| {
        json!({
            "id":id,"graphics":true,"requires":["graphics-stock"],"overrides":["graphics-stock"]
        })
    };
    Ok(serde_json::to_vec(&json!({
        "schema":1,"revision":"test","generation":"titanium",
        "profiles":[
            {"id":STOCK,"server":"eqemu","executable":"original","components":["graphics-stock"],"optional":["legacy-bright","legacy-dark"]},
            {"id":SERVER,"server":"p99","executable":"original","components":["graphics-stock","p99-v62"],"optional":["legacy-bright","legacy-dark"]}
        ],
        "components":[{"id":"graphics-stock"},{"id":"p99-v62"},replacement("legacy-bright"),replacement("legacy-dark")],
        "files":files
    }))?)
}

fn setup(profile: &str, pack: Option<&str>) -> Result<(tempfile::TempDir, Root, Vec<u8>)> {
    let directory = tempfile::tempdir()?;
    let root = Root::open(directory.path())?;
    let cache = root.path.join(CACHE);
    let manifest = fixture()?;
    let extras = pack
        .map(|name| format!("legacy-{name}"))
        .into_iter()
        .collect::<Vec<_>>();
    let changes = manifest::texture_changes(&manifest, profile, &extras)?;
    let record = Record::project(&manifest, profile, &changes)?;
    assert_eq!(record.files.len(), 5);
    assert_eq!(record.selected_pack.as_deref(), pack);
    assert_eq!(
        record.files.iter().filter(|r| r.active != r.stock).count(),
        usize::from(pack.is_some())
    );
    assert!(!managed(&root.path)?);
    fs::create_dir_all(cache.join("original"))?;
    File::create(cache.join("switch.lock"))?;
    for name in PROTECTED {
        fs::write(
            root.path.join(name),
            if profile == SERVER { b"new" } else { b"old" },
        )?;
    }
    fs::write(
        root.path.join("a.s3d"),
        if pack == Some("bright") {
            b"bbb"
        } else {
            b"aaa"
        },
    )?;
    fs::write(
        root.path.join("z.s3d"),
        if pack == Some("dark") { b"ddd" } else { b"zzz" },
    )?;
    fs::write(cache.join("original/a.s3d"), b"aaa")?;
    fs::write(cache.join("original/z.s3d"), b"zzz")?;
    let raw = record.encode()?;
    persist(&root, &raw, None, None)?;
    Ok((directory, root, manifest))
}

#[test]
fn both_profiles_bind_every_original_and_only_the_selected_pack() -> Result<()> {
    for profile in [STOCK, SERVER] {
        for pack in [None, Some("bright"), Some("dark")] {
            let (_dir, root, manifest) = setup(profile, pack)?;
            assert!(managed(&root.path)?);
            assert_eq!(detect(&root, &manifest, &control())?, profile);
            let raw = fs::read(root.path.join(RECORD))?;
            let guard = launch_guard(&root.path)?.unwrap();
            assert_eq!(
                validate_handoff(&root, &manifest, profile, &control())?,
                sha256(&raw)
            );
            let switch = File::options()
                .read(true)
                .write(true)
                .open(root.path.join(CACHE).join("switch.lock"))?;
            let busy = journal::lock_for_switch(&switch).unwrap_err();
            assert!(busy.to_string().contains("Close the game"));
            drop(guard);
            journal::lock_for_switch(&switch)?;
            assert!(launch_guard(&root.path).is_err());
            switch.unlock()?;
            let wrong = if profile == SERVER { STOCK } else { SERVER };
            assert!(validate_handoff(&root, &manifest, wrong, &control()).is_err());
            fs::write(root.path.join(PROTECTED[2]), b"mix")?;
            assert!(detect(&root, &manifest, &control()).is_err());
            assert!(validate_handoff(&root, &manifest, profile, &control()).is_err());
        }
    }
    Ok(())
}

#[test]
fn metadata_alone_never_authorizes_an_original_or_an_overlay() -> Result<()> {
    let (_dir, root, manifest) = setup(SERVER, Some("bright"))?;
    let current = root.path.join(RECORD);
    let raw = fs::read(&current)?;
    let guard = || validate_handoff(&root, &manifest, SERVER, &control());
    for field in [
        "manifest_sha256",
        "profile",
        "selected_pack",
        "files",
        "path",
        "active",
    ] {
        let mut value: serde_json::Value = serde_json::from_slice(&raw)?;
        match field {
            "files" => {
                value["files"].as_array_mut().unwrap().pop();
            }
            "path" => value["files"][0]["path"] = json!("../escape.s3d"),
            "active" => value["files"][0]["active"]["sha256"] = json!(sha256(b"xxx")),
            _ => value[field] = json!("unexpected"),
        }
        fs::write(&current, serde_json::to_vec(&value)?)?;
        assert!(guard().is_err());
    }
    fs::write(&current, &raw)?;
    fs::write(root.path.join("a.s3d"), b"xxx")?;
    assert!(guard().is_err());
    fs::write(root.path.join("a.s3d"), b"bbb")?;
    let backup = root.path.join(CACHE).join("original/a.s3d");
    fs::write(&backup, b"xxx")?;
    assert!(guard().is_err());
    fs::remove_file(&backup)?;
    assert!(guard().is_err());
    fs::write(&backup, b"aaa")?;
    assert!(guard().is_ok());
    fs::hard_link(&backup, root.path.join("alias"))?;
    assert!(guard().is_err());
    Ok(())
}

#[test]
fn publication_does_not_replace_a_changed_record_or_skip_recovery() -> Result<()> {
    let (_dir, root, manifest) = setup(STOCK, None)?;
    let raw = fs::read(root.path.join(RECORD))?;
    assert!(persist(&root, &raw, None, None).is_err());
    let previous = Some(&raw);
    persist(&root, &raw, previous, None)?;
    fs::write(root.path.join(CACHE).join("switch.json"), b"?")?;
    assert!(launch_guard(&root.path).is_err());
    assert!(validate_handoff(&root, &manifest, STOCK, &control()).is_err());
    assert!(persist(&root, &raw, previous, None).is_err());
    assert_eq!(fs::read(root.path.join(RECORD))?, raw);
    Ok(())
}

#[test]
fn missing_lock_requires_approval_even_when_the_record_is_current() -> Result<()> {
    let (_dir, root, manifest) = setup(STOCK, None)?;
    let raw = read_record(&root)?.unwrap();
    let lock = root.path.join(CACHE).join("switch.lock");
    assert!(metadata_change(&root, Some(&raw), &raw)?.is_none());
    fs::remove_file(&lock)?;
    assert!(managed(&root.path)?);
    assert!(launch_guard(&root.path)?.is_none());
    assert!(validate_handoff(&root, &manifest, STOCK, &control()).is_err());
    assert!(
        metadata_change(&root, Some(&raw), &raw)?
            .unwrap()
            .contains("lock")
    );
    assert!(
        metadata_change(&root, None, &raw)?
            .unwrap()
            .contains("lock")
    );
    assert!(!lock.exists());
    assert_eq!(fs::read(root.path.join(RECORD))?, raw);
    Ok(())
}

#[test]
fn unsafe_cache_directory_cannot_downgrade_to_independent_mode() -> Result<()> {
    let dir = tempfile::tempdir()?;
    fs::create_dir(dir.path().join("Original"))?;
    assert!(!managed(dir.path())?);
    fs::write(dir.path().join(CACHE), b"x")?;
    assert!(managed(dir.path()).is_err());
    fs::remove_file(dir.path().join(CACHE))?;
    fs::create_dir(dir.path().join(CACHE.to_ascii_uppercase()))?;
    assert!(managed(dir.path()).is_err());
    Ok(())
}
