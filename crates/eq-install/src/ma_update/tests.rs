use super::*;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::atomic::AtomicBool;

fn explicit(
    root: &Path,
    plan: &Plan,
    control: &Control<'_>,
    data: impl Read,
    clock: impl Fn() -> Result<u64>,
) -> Result<PathBuf> {
    apply(Approval::Explicit, root, plan, control, data, clock)
}

#[test]
fn index_and_signature_share_budget_and_keep_independent_bounds() -> Result<()> {
    let stop = AtomicBool::new(false);
    let control = Control {
        cancel: &stop,
        progress: &|_, _| {},
    };
    let doc = [0; 4096];
    let signature = [1; 64];
    let start = std::time::Instant::now();
    let mut pace = Pace::new(Some(64_000))?;
    assert_eq!(
        read_metadata(&doc[..], doc.len(), &mut pace, &control)?,
        doc
    );
    assert_eq!(
        read_metadata(&signature[..], 64, &mut pace, &control)?,
        signature
    );
    assert!(start.elapsed() >= std::time::Duration::from_millis(65));
    assert!(read_metadata(&doc[..], 64, &mut pace, &control).is_err());
    stop.store(true, Ordering::Relaxed);
    assert!(read_metadata(&signature[..], 64, &mut pace, &control).is_err());
    Ok(())
}

#[test]
fn signed_check_review_install_update_offline_and_rollback() -> Result<()> {
    let folder = tempfile::tempdir()?;
    let root = folder.path().join("ma-client");
    let pair = Ed25519KeyPair::from_seed_unchecked(&[74; 32]).unwrap();
    let keys = [TrustedKey {
        id: "test",
        public_key: pair.public_key().as_ref().try_into()?,
    }];
    let cancelled = AtomicBool::new(false);
    let control = Control {
        cancel: &cancelled,
        progress: &|_, _| {},
    };
    let target = ma_store::host_target()?;
    let check = |version: u64, release: &str, bytes: &[u8], name: &str, valid: bool| {
        let doc = serde_json::to_vec(&json!({"schema":1,"key_id":"test","channel":"stable",
    "version":version,"issued_at":100,"expires_at":200,"release":release,"notes":"Synthetic build",
    "assets":[{"target":target,"name":name,"size":bytes.len(),"sha256":Sha256::digest(bytes).iter().map(|b|format!("{b:02x}")).collect::<String>()}]}))?;
        let mut sig = pair.sign(&doc).as_ref().to_vec();
        if !valid {
            sig[0] ^= 1
        }
        authenticate(&root, &control, &keys, 101, &doc, &sig)
    };
    let wrong_cpu = serde_json::to_vec(&json!({
        "schema":1, "key_id":"test", "channel":"stable", "version":1,
        "issued_at":100,"expires_at":200,"release":"0.1.0","notes":"Wrong architecture",
        "assets":[{"target":"aarch64-pc-windows-msvc",
            "name":"eq-client-v0.1.0-aarch64-pc-windows-msvc.exe",
            "size":3, "sha256":"0".repeat(64)}]
    }))?;
    assert!(
        authenticate(
            &root,
            &control,
            &keys,
            101,
            &wrong_cpu,
            pair.sign(&wrong_cpu).as_ref()
        )
        .is_err()
    );
    let first = filename("0.1.0", target);
    let second = filename("0.2.0", target);
    let initial = b"old";
    let update = b"new";
    assert!(check(1, "0.1.0", initial, &first, false).is_err());
    assert!(check(1, "0.1.0", initial, &second, true).is_err());
    assert!(!root.exists());
    let plan = check(1, "0.1.0", initial, &first, true)?;
    assert!(!plan.can_auto_update());
    assert_eq!(plan.url(), format!("{REPO}/download/v0.1.0/{first}"));
    assert!(explicit(&root, &plan, &control, &initial[..], || Ok(200)).is_err());
    assert!(explicit(&root, &plan, &control, &initial[..1], || Ok(110)).is_err());
    let old = explicit(&root, &plan, &control, &initial[..], || Ok(110))?;
    assert!(check(1, "0.1.0", initial, &first, true)?.is_current());
    let next = check(2, "0.2.0", update, &second, true)?;
    assert!(next.can_auto_update());
    assert!(check(1, "0.1.0", initial, &first, true).is_err());
    assert!(explicit(&root, &plan, &control, &initial[..], || Ok(110)).is_err());
    assert!(explicit(&root, &next, &control, &initial[..], || Ok(110)).is_err());
    assert_eq!(ma_store::current(&root, &control)?.unwrap().1, old);
    cancelled.store(true, Ordering::Relaxed);
    assert!(explicit(&root, &next, &control, &update[..], || Ok(110)).is_err());
    cancelled.store(false, Ordering::Relaxed);
    let unattended = || {
        apply(
            Approval::Automatic,
            &root,
            &next,
            &control,
            &update[..],
            || Ok(110),
        )
    };
    assert_eq!(read_mode(&root)?, UpdateMode::Manual);
    assert!(unattended().is_err());
    let preference = root.join("automatic.json");
    preferences::save(&preference, &Automatic::Mode(UpdateMode::Notify))?;
    assert_eq!(read_mode(&root)?, UpdateMode::Notify);
    assert!(unattended().is_err());
    assert_eq!(ma_store::current(&root, &control)?.unwrap().1, old);
    preferences::save(&preference, &Automatic::Legacy(true))?;
    let revoke = Control {
        cancel: &cancelled,
        progress: &|_, _| {
            preferences::save(&preference, &Automatic::Legacy(false)).unwrap();
        },
    };
    assert!(
        apply(
            Approval::Automatic,
            &root,
            &next,
            &revoke,
            &update[..],
            || Ok(110)
        )
        .is_err()
    );
    assert_eq!(read_mode(&root)?, UpdateMode::Manual);
    assert_eq!(ma_store::current(&root, &control)?.unwrap().1, old);
    preferences::save(&preference, &Automatic::Mode(UpdateMode::Automatic))?;
    let new = unattended()?;
    assert_eq!(ma_store::current(&root, &control)?.unwrap().1, new);
    assert_eq!(ma_store::rollback(&root, &control)?, old);
    assert_eq!(ma_store::current(&root, &control)?.unwrap().1, old);
    Ok(())
}

#[test]
fn independently_reviewed_bootstrap_requires_exact_name_and_digest() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let control = Control {
        cancel: &AtomicBool::new(false),
        progress: &|_, _| {},
    };
    let mut pin = Pin {
        target: ma_store::host_target()?,
        release: "0.1.0",
        size: 3,
        name: "bad.exe",
        notes: "Test release",
        commit: "0123456789012345678901234567890123456789",
        digest: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
    };
    assert!(bootstrap(dir.path(), &control, &pin).is_err());
    pin.name = if cfg!(windows) {
        "eq-client-v0.1.0-x86_64-pc-windows-msvc.exe"
    } else {
        "eq-client-v0.1.0-x86_64-unknown-linux-gnu"
    };
    pin.target = "aarch64-pc-windows-msvc";
    assert!(bootstrap(dir.path(), &control, &pin).is_err());
    pin.target = ma_store::host_target()?;
    let plan = bootstrap(dir.path(), &control, &pin)?;
    assert!(plan.notes().contains(pin.notes));
    preferences::save(&dir.path().join("automatic.json"), &Automatic::Legacy(true))?;
    assert!(
        apply(
            Approval::Automatic,
            dir.path(),
            &plan,
            &control,
            &b"abc"[..],
            now
        )
        .is_err()
    );
    assert!(ma_store::current(dir.path(), &control)?.is_none());
    assert!(!plan.can_auto_update());
    assert!(explicit(dir.path(), &plan, &control, &b"bad"[..], now).is_err());
    let path = explicit(dir.path(), &plan, &control, &b"abc"[..], now)?;
    assert_eq!(std::fs::read(path)?, b"abc");
    Ok(())
}
