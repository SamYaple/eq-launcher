//! Review an optional server package before changing an installation.
mod download;
pub use download::latest;
mod archive;
pub mod update;
use super::{
    Allocation, Control, Entry, File, Path, PathBuf, Read, Result, active, ensure, fs, manifest,
    space,
};
use crate::{Kind, transfers::Settings};
use anyhow::Context;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fmt::Write, sync::Arc};

const SIZE: u64 = 33_569_567;
const HASH: &str = "9d9a427663b04f93d6ac82e674aaef09ca225f1da587c3625f966866c4af7fac";
const LIMIT: u64 = 64 * 1024 * 1024;
const EXCLUDE: [&str; 5] = [
    "arena.eqg",
    "arena_environmentemitters.txt",
    "lavastorm.eqg",
    "nektulos.eqg",
    "nektulos_environmentemitters.txt",
];

#[derive(Clone)]
pub struct Package {
    version: u32,
    bytes: Arc<[u8]>,
    items: Arc<[archive::Item]>,
    source: String,
    digest: String,
    warning: Option<String>,
}

impl std::fmt::Debug for Package {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Package")
            .field("version", &self.version)
            .field("sha256", &self.digest)
            .finish()
    }
}

impl Package {
    pub fn version(&self) -> u32 {
        self.version
    }
    pub fn source(&self) -> &str {
        &self.source
    }
    pub fn digest(&self) -> &str {
        &self.digest
    }
    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }
    pub fn files(&self) -> impl ExactSizeIterator<Item = &str> {
        self.items.iter().map(|i| i.path.as_str())
    }

    fn review(
        version: u32,
        bytes: Vec<u8>,
        source: String,
        warning: Option<String>,
    ) -> Result<Self> {
        ensure!(
            version >= 62 && bytes.len() <= LIMIT as usize,
            "Unsupported P99 files"
        );
        let mut digest = String::with_capacity(64);
        for byte in Sha256::digest(&bytes) {
            write!(digest, "{byte:02x}")?;
        }
        if version == 62 {
            ensure!(
                bytes.len() == SIZE as usize && digest == HASH,
                "This ZIP does not match the verified v62 copy."
            );
        }
        let items = archive::inspect(&bytes)?;
        ensure!(
            items
                .iter()
                .any(|i| i.path.eq_ignore_ascii_case("dsetup.dll"))
                && items
                    .iter()
                    .any(|i| i.path.eq_ignore_ascii_case("spells_us.txt")),
            "Incomplete P99 server package"
        );
        Ok(Self {
            version,
            bytes: bytes.into(),
            items: items.into(),
            source,
            digest,
            warning,
        })
    }

    pub fn local(path: &Path) -> Result<Self> {
        let version = version_of(path).context("Expected P99FilesV<number>.zip")?;
        ensure!(super::local_size(path)? <= LIMIT, "Oversized P99 package");
        let mut bytes = vec![];
        File::open(path)?.take(LIMIT + 1).read_to_end(&mut bytes)?;
        Self::review(version, bytes, path.display().to_string(), None)
    }
}

fn version_of(path: &Path) -> Option<u32> {
    let name = path.file_name()?.to_str()?.to_ascii_lowercase();
    let n = name.strip_prefix("p99filesv")?.strip_suffix(".zip")?;
    let v = n.parse::<u32>().ok()?;
    (v >= 62 && v.to_string() == n).then_some(v)
}

fn cached(directory: &Path) -> Result<Option<(u32, PathBuf)>> {
    let mut candidates = BTreeMap::new();
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if let Some(version) = version_of(&path) {
            ensure!(
                candidates.insert(version, path).is_none(),
                "Duplicate P99 ZIP versions in working directory"
            );
        }
    }
    Ok(candidates.pop_last())
}

fn reserve(plan: &mut space::Plan, parent: &Path, total: u64, count: usize) {
    let file = |bytes| Allocation {
        directory: parent.to_owned(),
        bytes,
        present: 0,
    };
    plan.additions.push(file(total));
    plan.additions
        .extend(std::iter::repeat_n(file(0), count + 128));
}

pub(super) fn budget(plan: &mut space::Plan, parent: &Path, package: &Package) {
    reserve(
        plan,
        parent,
        package.items.iter().map(|item| item.size).sum(),
        package.items.len(),
    );
}

/// The ZIP is held in memory through approval. No temporary ZIP is written.
pub fn check(
    directory: &Path,
    installed: Option<u32>,
    settings: Settings,
    control: &Control<'_>,
) -> Result<Option<Package>> {
    let cwd = std::env::current_dir()?;
    let cache = cached(&cwd)?;
    active(control)?;
    let latest = download::latest_with_settings(settings, control);
    active(control)?;
    let (version, warning) = match latest {
        Ok(v) => {
            ensure!(v >= 62, "The advertised P99 files are too old.");
            if installed.is_some_and(|current| current >= v) {
                return Ok(None);
            }
            (v, None)
        }
        Err(err) => {
            let Some((v, _)) = cache.as_ref() else {
                return Err(err);
            };
            if installed.is_some_and(|current| current >= *v) {
                return Err(err);
            }
            (*v,Some("Could not confirm the latest website version. Review the local ZIP before continuing.".into()))
        }
    };
    if let Some((v, path)) = cache
        && version == v
    {
        let mut package = Package::local(&path)?;
        package.warning = warning;
        return Ok(Some(package));
    }
    let mut plan = space::Plan::default();
    reserve(&mut plan, directory, 256 * 1024 * 1024, 5000);
    space::check(&plan)?;
    let bytes = download::fetch(version, settings, control)?;
    Ok(Some(Package::review(
        version,
        bytes,
        format!("https://www.project1999.com/files/P99FilesV{version}.zip"),
        warning,
    )?))
}

fn save_stock(root: &Path, file: &mut Entry) -> Result<()> {
    let backup = format!("Titanium.stock/{}.original", file.path);
    manifest::validate_path(&backup)?;
    let dest = root.join(&backup);
    fs::create_dir_all(dest.parent().context("Missing backup parent")?)?;
    super::absent(&dest)?;
    fs::rename(root.join(&file.path), dest)?;
    file.path = backup;
    Ok(())
}

// Only an unpublished scratch installation reaches this path.
pub(super) fn apply(
    pkg: &Package,
    root: &Path,
    files: &mut Vec<Entry>,
    control: &Control<'_>,
) -> Result<()> {
    let mut plan = space::Plan::default();
    budget(&mut plan, root, pkg);
    plan.additions.push(Allocation {
        directory: root.to_owned(),
        bytes: super::INVENTORY_RESERVE,
        present: 0,
    });
    space::check(&plan)?;
    let temp = tempfile::tempdir_in(root.parent().context("Missing staging directory")?)?;
    archive::extract(&pkg.bytes, temp.path(), &pkg.items, control)?;
    let mut stock: BTreeMap<_, _> = files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.path.to_ascii_lowercase(), i))
        .collect();
    for key in EXCLUDE {
        active(control)?;
        let index = stock
            .remove(key)
            .context("Missing expected Titanium zone file")?;
        save_stock(root, &mut files[index])?;
    }
    for item in pkg.items.iter() {
        active(control)?;
        let key = item.path.to_ascii_lowercase();
        ensure!(
            !EXCLUDE.contains(&key.as_str()),
            "Conflicting P99 zone asset"
        );
        if let Some(index) = stock.remove(&key) {
            save_stock(root, &mut files[index])?;
        }
        let path = root.join(&item.path);
        fs::create_dir_all(path.parent().context("Missing destination parent")?)?;
        super::absent(&path)?;
        fs::rename(temp.path().join(&item.path), path)?;
        files.push(Entry {
            path: item.path.clone(),
            sha256: item.sha256.clone(),
            size: item.size,
            component: format!("p99-v{}", pkg.version),
            kind: if key.starts_with("uifiles/") {
                Kind::Skin
            } else {
                Kind::Required
            },
        });
    }
    Ok(())
}

#[test]
fn payload_recheck_includes_the_reviewed_server_patch() -> Result<()> {
    use super::{Remaining, Source, preview};
    let dir = tempfile::tempdir()?;
    let package = Package {
        version: 63,
        bytes: Arc::from([]),
        items: Arc::from([archive::Item {
            path: "example.dat".into(),
            size: 17,
            sha256: "0".repeat(64),
        }]),
        source: "synthetic".into(),
        digest: String::new(),
        warning: None,
    };
    let dest = dir.path().join("new");
    let plain = space::with_available(&[u64::MAX], || preview(&dest, Source::Archive))?;
    let available = space::with_available(&[u64::MAX], || {
        plain.stage_budget(dir.path(), Remaining::Payload)
    })?
    .required;
    let patched = space::with_available(&[u64::MAX], || plain.with_p99(package))?;
    let err = space::with_available(&[available], || {
        patched.stage_budget(dir.path(), Remaining::Payload)
    })
    .unwrap_err();
    assert!(err.to_string().contains("shortfall"));
    assert!(fs::read_dir(dir.path())?.next().is_none());
    Ok(())
}

#[test]
fn cwd_packages_are_exact_and_numeric() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for name in [
        "P99FilesV062.zip",
        "P99FilesV61.zip",
        "P99FilesV105.zip.bak",
        "P99FilesV62.zip",
        "p99filesv100.ZIP",
    ] {
        fs::write(dir.path().join(name), b"x")?;
    }
    let (v, path) = cached(dir.path())?.unwrap();
    assert_eq!(v, 100);
    assert!(Package::local(&path).is_err());
    Ok(())
}

#[test]
fn existing_backup_survives() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut file = Entry {
        path: "stock.dat".into(),
        size: 1,
        component: "titanium".into(),
        sha256: "0".repeat(64),
        kind: Kind::Required,
    };
    let orig = dir.path().join(&file.path);
    fs::write(&orig, b"a")?;
    let mut second = file.clone();
    save_stock(dir.path(), &mut file)?;
    fs::write(&orig, b"b")?;
    assert!(save_stock(dir.path(), &mut second).is_err());
    assert_eq!(fs::read(dir.path().join(file.path))?, b"a");
    assert_eq!(fs::read(orig)?, b"b");
    Ok(())
}
