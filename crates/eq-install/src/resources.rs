//! Signed resource metadata, separate from game data and the two update feeds.
//! Cached bytes are verified on every use. An unavailable feed cannot choose
//! a different package or turn a stale receipt into a new download.
use crate::{
    Control, Selection, github,
    preferences::{self, Preference},
    trust::{self, Checkpoint, Policy, TrustedKey},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::atomic::Ordering,
    time::{SystemTime, UNIX_EPOCH},
};

const INDEX: &str =
    "https://raw.githubusercontent.com/eq-p99-tools/eq-launcher-data/main/resources/index";
const KEYS: &[TrustedKey<'static>] = &[TrustedKey {
    id: "resources-2026-12",
    public_key: [
        53, 27, 190, 139, 99, 48, 132, 145, 130, 176, 57, 93, 157, 226, 145, 246, 197, 171, 93,
        149, 75, 95, 137, 237, 85, 84, 152, 160, 43, 43, 56, 70,
    ],
}];

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct Resource {
    pub url: String,
    pub size: u64,
    pub sha256: String,
    pub executable_sha256: Option<String>,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct Proxy {
    pub version: String,
    windows: Resource,
    linux: Resource,
    macos: Resource,
}
impl Proxy {
    pub fn current(&self) -> &Resource {
        if cfg!(windows) {
            &self.windows
        } else if cfg!(target_os = "macos") {
            &self.macos
        } else {
            &self.linux
        }
    }
}
#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Lite {
    stock_paths_sha256: String,
    omit: Vec<[usize; 2]>,
}

#[derive(Deserialize, Debug)]
#[serde(deny_unknown_fields)]
pub(crate) struct Resources {
    pub archive: Resource,
    pub proxy: Proxy,
    p99_lite: Lite,
}

fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl Resources {
    fn validate(&self) -> Result<()> {
        let archive = &self.archive;
        let url = reqwest::Url::parse(&archive.url)?;
        ensure!(
            url.scheme() == "https"
                && url.host_str() == Some("archive.org")
                && url.path().starts_with("/download/")
                && url.username().is_empty()
                && url.password().is_none()
                && url.port().is_none()
                && url.fragment().is_none()
                && url.query().is_none()
                && archive.executable_sha256.is_none()
                && digest(&archive.sha256)
                && archive.size > 0,
            "Invalid Titanium resource"
        );
        let proxy = &self.proxy;
        let v = &proxy.version;
        trust::validate_release(v, "preview")?;
        ensure!(
            semver::Version::parse(v)?.major == 2,
            "Unsupported proxy release"
        );
        for (file, suffix) in [
            (&proxy.windows, ".zip"),
            (&proxy.linux, "-x86_64.AppImage"),
            (&proxy.macos, "-universal.dmg"),
        ] {
            let expected = format!(
                "https://github.com/eq-p99-tools/p99-login-proxy/releases/download/v{v}/P99LoginProxy-{v}{suffix}"
            );
            ensure!(
                file.url == expected
                    && (1..=128 << 20).contains(&file.size)
                    && digest(&file.sha256)
                    && file.executable_sha256.as_deref().is_some_and(digest),
                "Invalid proxy resource for {suffix}"
            );
        }
        ensure!(
            proxy.linux.executable_sha256.as_ref() == Some(&proxy.linux.sha256),
            "Invalid AppImage digest"
        );
        let mut last = 0;
        ensure!(
            digest(&self.p99_lite.stock_paths_sha256),
            "Missing P99 inventory identity"
        );
        for &[from, to] in &self.p99_lite.omit {
            ensure!(
                from >= last && from < to && to <= crate::titanium::FILE_COUNT,
                "Invalid P99 inventory exclusions"
            );
            last = to;
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Record {
    checkpoint: Checkpoint,
    index: String,
    signature: Vec<u8>,
}
impl Preference for Record {
    const MAX_BYTES: u64 = 16384;
    fn validate(&self) -> Result<()> {
        ensure!(
            self.index.len() <= trust::MAX_INDEX_BYTES && self.signature.len() == 64,
            "Invalid resource cache"
        );
        Ok(())
    }
}
pub(crate) fn verify(
    doc: &[u8],
    sig: &[u8],
    previous: Option<&Checkpoint>,
) -> Result<(Resources, Checkpoint)> {
    let policy = Policy {
        keys: KEYS,
        channel: "stable",
        now: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        max_lifetime: 31 * 86400,
        previous,
    };
    let (resources, checkpoint) = trust::verify_resources(&policy, doc, sig)?;
    resources.validate()?;
    Ok((resources, checkpoint))
}
fn directory() -> Result<PathBuf> {
    Ok(crate::config_dir()?.join("resources"))
}
fn cached() -> Result<Resources> {
    let record = preferences::load::<Record>(&directory()?.join("stable.json"))?
        .context("No verified resources cached")?;
    let (resources, checkpoint) = verify(
        record.index.as_bytes(),
        &record.signature,
        Some(&record.checkpoint),
    )?;
    ensure!(
        record.checkpoint == checkpoint,
        "Mismatched resource checkpoint"
    );
    Ok(resources)
}
pub(crate) fn load(control: &Control<'_>) -> Result<Resources> {
    let Some(signed) = github::fetch_index(INDEX, control)? else {
        return cached().context("Cannot check the signed resource list. Reconnect and try again.");
    };
    let root = directory()?;
    let _lock = crate::ma_store::lock(&root)?;
    let path = root.join("stable.json");
    let prior = preferences::load::<Record>(&path)?;
    let (resources, checkpoint) = verify(
        &signed.doc,
        &signed.sig,
        prior.as_ref().map(|p| &p.checkpoint),
    )?;
    ensure!(!control.cancel.load(Ordering::Relaxed), "cancelled");
    if prior.as_ref().map(|r| &r.checkpoint) != Some(&checkpoint) {
        preferences::save(
            &path,
            &Record {
                checkpoint,
                index: String::from_utf8(signed.doc)?,
                signature: signed.sig,
            },
        )?;
    }
    Ok(resources)
}

/// Warm the small independent feed on the background file-list worker.
pub fn refresh(control: &Control<'_>) -> Result<()> {
    load(control).map(|_| ())
}

/// Narrow only a managed P99 health check. Keep all patch files and any
/// explicitly selected packs. Never change the installer or recovery receipt.
pub fn apply_p99_scope(selection: &mut Selection) {
    if selection.revision.starts_with("titanium-p99-v")
        && let Ok(resources) = cached()
    {
        resources.p99_lite.apply(selection);
    }
}
impl Lite {
    fn apply(&self, selection: &mut Selection) {
        if selection.generation != "titanium" || !selection.revision.starts_with("titanium-p99-v") {
            return;
        }
        let mut paths: Vec<_> = selection
            .files
            .iter()
            .filter(|f| f.component == "titanium")
            .map(|f| f.path.to_ascii_lowercase())
            .filter(|p| !p.starts_with("titanium.stock/"))
            .collect();
        paths.sort_unstable();
        let key = trust::sha256((paths.join("\n") + "\n").as_bytes());
        if key != self.stock_paths_sha256 || self.omit.iter().any(|r| r[1] > paths.len()) {
            return;
        }
        let omitted: HashSet<_> = self
            .omit
            .iter()
            .flat_map(|&[start, end]| paths[start..end].iter())
            .collect();
        selection.files.retain(|entry| {
            let path = entry.path.to_ascii_lowercase();
            if entry.component == "titanium"
                && (path.starts_with("titanium.stock/") || omitted.contains(&path))
            {
                selection.excluded.push(entry.path.clone());
                return false;
            }
            true
        });
        selection.excluded.sort_unstable();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_all_platforms_and_scope_before_accepting_resources() -> Result<()> {
        let file = |suffix: &str| Resource {
            url: format!(
                "https://github.com/eq-p99-tools/p99-login-proxy/releases/download/v2.9.0-rc.1/P99LoginProxy-2.9.0-rc.1{suffix}"
            ),
            size: 100,
            sha256: "a".repeat(64),
            executable_sha256: Some("a".repeat(64)),
        };
        let mut resources = Resources {
            archive: Resource {
                url: "https://archive.org/download/demo/discs.zip".into(),
                executable_sha256: None,
                ..file("")
            },
            proxy: Proxy {
                version: "2.9.0-rc.1".into(),
                windows: file(".zip"),
                linux: file("-x86_64.AppImage"),
                macos: file("-universal.dmg"),
            },
            p99_lite: Lite {
                stock_paths_sha256: "0".repeat(64),
                omit: vec![[0, 5], [8, 10]],
            },
        };
        resources.validate()?;
        resources.proxy.macos.url.push_str("?redirect");
        assert!(resources.validate().is_err());
        resources.proxy.macos = file("-universal.dmg");
        resources.proxy.linux.executable_sha256 = Some("b".repeat(64));
        assert!(resources.validate().is_err());
        resources.proxy.linux = file("-x86_64.AppImage");
        resources.proxy.windows.url = file(".exe").url;
        assert!(resources.validate().is_err());
        resources.proxy.windows = file(".zip");
        resources.validate()?;
        resources.p99_lite.omit.push([9, 11]);
        assert!(resources.validate().is_err());
        resources.p99_lite.omit.clear();
        resources.archive.url = "https://archive.org.example/download/demo/discs.zip".into();
        assert!(resources.validate().is_err());
        Ok(())
    }

    #[test]
    fn scope_only_omits_known_stock_and_never_server_files() {
        let file = |s: &str, c: &str| crate::Entry {
            path: s.into(),
            component: c.into(),
            size: 1,
            kind: crate::Kind::Required,
            sha256: "a".repeat(64),
        };
        let mut selection = Selection {
            revision: "titanium-p99-v62".into(),
            generation: "titanium".into(),
            files: vec![
                file("z", "titanium"),
                file("keep", "p99-v62"),
                file("a", "titanium"),
                file("Titanium.stock/x.original", "titanium"),
            ],
            excluded: vec![],
        };
        let rule = Lite {
            stock_paths_sha256: trust::sha256(b"a\nz\n"),
            omit: vec![[1, 2]],
        };
        let mut unknown = selection.clone();
        unknown.revision = "titanium".into();
        rule.apply(&mut unknown);
        assert_eq!(unknown.files.len(), 4);
        let mut unknown = selection.clone();
        unknown.files[0].path = "changed".into();
        rule.apply(&mut unknown);
        assert_eq!(unknown.files.len(), 4);
        rule.apply(&mut selection);
        assert_eq!(selection.files.len(), 2);
        assert_eq!(selection.files[0].path, "keep");
        assert_eq!(selection.files[1].path, "a");
    }
    #[test]
    #[ignore = "operator-supplied signed resource manifest and disposable installation inventory"]
    fn check_signed_resources() -> Result<()> {
        let path = PathBuf::from(
            std::env::var_os("RESOURCE_TRIAL").context("missing signed resource directory")?,
        );
        let doc = std::fs::read(path.join("index.json"))?;
        let sig = std::fs::read(path.join("index.sig"))?;
        let (r, _) = verify(&doc, &sig, None)?;
        let mut wrong = doc.clone();
        wrong.push(b' ');
        assert!(verify(&wrong, &sig, None).is_err());
        let inventory =
            std::fs::read(std::env::var_os("INVENTORY_TRIAL").context("missing inventory")?)?;
        crate::titanium::profile::inspect(&inventory)?;
        let mut selection = crate::manifest::resolve(&inventory, "titanium", &[])?;
        let server = |s: &Selection| {
            s.files
                .iter()
                .filter(|f| f.component.starts_with("p99-v"))
                .count()
        };
        let before = server(&selection);
        r.p99_lite.apply(&mut selection);
        assert_eq!(server(&selection), before);
        assert!(!selection.excluded.is_empty());
        println!(
            "{} active, {} server, {} excluded",
            selection.files.len(),
            before,
            selection.excluded.len()
        );
        Ok(())
    }
}
