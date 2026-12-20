//! Maintains only the proxy at the launcher's own fixed destination. Rollback
//! never trusts a local version label or a checksum read from a sidecar.
use super::*;

pub const VERSION: &str = "2.0.1";
pub const FOLDER: &str = "P99 Login Proxy";

pub fn managed_directory() -> Result<PathBuf> {
    Ok(crate::config_dir()?.join(FOLDER))
}

// When bumping the packaged release, retain compatible versions for each OS
// here in strictly ascending release order. Only executable pins are needed
// to recognize them or to restore a local backup. Never infer them from a
// filename, the latest GitHub tag, or a user-managed proxy.
const PREVIOUS: &[(&str, u64, &str)] = &[];

#[derive(Clone, Debug)]
pub(super) struct Pin {
    version: &'static str,
    exe: Asset,
}

pub(super) fn approved(latest: &Release) -> Vec<Pin> {
    let mut pins = PREVIOUS
        .iter()
        .map(|&(version, size, sha256)| Pin {
            version,
            exe: Asset {
                name: executable_name(),
                size,
                sha256: sha256.into(),
            },
        })
        .collect::<Vec<_>>();
    pins.push(Pin {
        version: VERSION,
        exe: latest.executable.clone(),
    });
    pins
}

pub(super) fn regular(path: &Path, size: u64) -> Result<()> {
    check_local_size(path, executable_name(), size)?;
    #[cfg(windows)]
    let links = winapi_util::file::information(&File::open(path)?)?.number_of_links();
    #[cfg(unix)]
    let links = std::os::unix::fs::MetadataExt::nlink(&path.metadata()?);
    #[cfg(any(windows, unix))]
    ensure!(links == 1, "Refusing a linked proxy executable");
    Ok(())
}

fn verify(path: &Path, asset: &Asset, control: &Control<'_>) -> Result<()> {
    active(control)?;
    regular(path, asset.size)?;
    let observed = fingerprint(path, control)?;
    ensure!(
        observed.size == asset.size && observed.sha256 == asset.sha256,
        "Proxy executable or backup failed verification"
    );
    Ok(())
}

fn identify(dir: &Path, pins: &[Pin], control: &Control<'_>) -> Result<usize> {
    let path = dir.join(executable_name());
    let size = fs::symlink_metadata(&path)
        .context("No launcher-managed proxy found")?
        .len();
    ensure!(
        pins.iter().any(|p| p.exe.size == size),
        "Unrecognized proxy version. Your files were preserved."
    );
    regular(&path, size)?;
    let observed = fingerprint(&path, control)?;
    pins.iter()
        .position(|p| p.exe.size == observed.size && p.exe.sha256 == observed.sha256)
        .context("Unrecognized proxy version. Your files were preserved.")
}

pub(super) fn known(dir: &Path, pins: &[Pin], control: &Control<'_>) -> Result<Option<PathBuf>> {
    match fs::symlink_metadata(dir) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        other => {
            other?;
        }
    }
    identify(dir, pins, control)?;
    Ok(Some(dir.join(executable_name())))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Operation {
    Update,
    Rollback,
}

#[derive(Debug)]
pub struct Change {
    root: PathBuf,
    directory: Handle,
    original: Handle,
    from: Pin,
    to: Pin,
    package: Option<Release>,
    budgets: Vec<space::VolumeBudget>,
}

fn backup(root: &Path, pin: &Pin) -> PathBuf {
    root.join(format!(".eq-launcher-proxy-{}.backup", pin.exe.sha256))
}

fn idle() -> Result<()> {
    ensure!(
        crate::sso::running()?.is_none(),
        "Quit P99 Login Proxy, including its tray icon, before changing versions."
    );
    Ok(())
}

impl Change {
    pub fn destination(&self) -> &Path {
        &self.root
    }
    pub fn current(&self) -> &str {
        self.from.version
    }
    pub fn desired(&self) -> &str {
        self.to.version
    }
    pub fn download_bytes(&self) -> u64 {
        self.package.as_ref().map_or(0, |r| r.package.size)
    }
    pub fn budgets(&self) -> &[space::VolumeBudget] {
        &self.budgets
    }

    fn recheck(&self, control: &Control<'_>) -> Result<()> {
        active(control)?;
        space::existing_directory(&self.root)?;
        ensure!(
            Handle::from_path(&self.root)? == self.directory,
            "Managed proxy directory changed"
        );
        let path = self.root.join(executable_name());
        verify(&path, &self.from.exe, control)?;
        ensure!(
            Handle::from_path(&path)? == self.original,
            "Managed proxy changed"
        );
        if self.package.is_none() {
            verify(&backup(&self.root, &self.to), &self.to.exe, control)?;
        }
        Ok(())
    }

    fn budget(&self, include_payload: bool) -> Result<Vec<space::VolumeBudget>> {
        let allocation = |bytes| space::Allocation {
            directory: self.root.clone(),
            bytes,
            present: 0,
        };
        let mut cost = space::Plan {
            backups: vec![allocation(self.from.exe.size)],
            scratch: vec![allocation(0); 4],
            ..Default::default()
        };
        if include_payload {
            cost.additions.push(allocation(self.to.exe.size));
            if let Some(r) = &self.package {
                cost.zip.push(allocation(r.package.size));
            }
        }
        space::check(&cost)
    }
}

/// Inspect a known portable copy. This never fetches or writes anything.
pub fn preview_change(op: Operation, control: &Control<'_>) -> Result<Change> {
    let latest = release()?;
    let root = managed_directory()?;
    let change = prepare_change(&root, op, &approved(&latest), latest, control)?;
    idle()?;
    Ok(change)
}

fn prepare_change(
    root: &Path,
    op: Operation,
    pins: &[Pin],
    latest: Release,
    control: &Control<'_>,
) -> Result<Change> {
    active(control)?;
    let root =
        space::existing_directory(root).context("No usable launcher-managed proxy folder")?;
    let current = identify(&root, pins, control)?;
    let (to, package) = match op {
        Operation::Update => {
            ensure!(
                current + 1 < pins.len(),
                "v{} is the newest proxy verified by this launcher.",
                pins[current].version
            );
            (
                pins.last().context("Missing proxy release")?.clone(),
                Some(latest),
            )
        }
        Operation::Rollback => {
            let mut previous = None;
            for pin in pins[..current].iter().rev() {
                let file = backup(&root, pin);
                if fs::exists(&file)? {
                    verify(&file, &pin.exe, control)?;
                    previous = Some(pin.clone());
                    break;
                }
            }
            (
                previous.context("No verified earlier proxy backup is available.")?,
                None,
            )
        }
    };
    let mut plan = Change {
        directory: Handle::from_path(&root)?,
        original: Handle::from_path(root.join(executable_name()))?,
        root,
        from: pins[current].clone(),
        to,
        package,
        budgets: vec![],
    };
    plan.recheck(control)?;
    plan.budgets = plan.budget(true)?;
    Ok(plan)
}

/// After explicit approval, keep a verified copy of the active binary and
/// atomically replace only its stable filename. Leave all sidecars alone.
pub fn apply_change(plan: &Change, limit: u32, control: &Control<'_>) -> Result<PathBuf> {
    change(plan, limit, None, control, idle)
}

fn change(
    plan: &Change,
    limit: u32,
    local: Option<&Path>,
    control: &Control<'_>,
    idle: impl Fn() -> Result<()>,
) -> Result<PathBuf> {
    plan.recheck(control)?;
    idle()?;
    plan.budget(true)?;
    let work = tempfile::Builder::new()
        .prefix(".eq-launcher-proxy-change-")
        .tempdir_in(&plan.root)?;
    let staged = if let Some(release) = &plan.package {
        let package = prepare(&work.path().join("candidate"), local, release.clone())?;
        install(&package, limit, control)?
    } else {
        let file = work.path().join("candidate");
        let source = backup(&plan.root, &plan.to);
        copy_verified(
            File::open(source)?,
            &file,
            &plan.to.exe,
            None,
            0,
            usize::try_from(plan.to.exe.size)?,
            control,
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755))?;
        }
        file
    };
    verify(&staged, &plan.to.exe, control)?;
    plan.recheck(control)?;
    let exe = plan.root.join(executable_name());
    let saved = backup(&plan.root, &plan.from);
    if !fs::exists(&saved)? {
        plan.budget(false)?;
        let temp = work.path().join("previous");
        let quiet = Control {
            cancel: control.cancel,
            progress: &|_, _| {},
        };
        copy_verified(
            File::open(&exe)?,
            &temp,
            &plan.from.exe,
            None,
            0,
            usize::try_from(plan.from.exe.size)?,
            &quiet,
        )?;
        tempfile::TempPath::try_from_path(temp)?.persist_noclobber(&saved)?;
    }
    verify(&saved, &plan.from.exe, control)?;
    // Acquire the same executable before the last verification. On Windows
    // deny concurrent writes and allow renaming. On Unix coordinate other
    // launcher jobs holding the same file, including through other names.
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(1 | 4);
    }
    let file = options.open(&exe)?;
    #[cfg(unix)]
    file.try_lock().context("Proxy update in progress")?;
    let locked = Handle::from_file(file)?;
    ensure!(locked == plan.original, "Managed proxy changed");
    plan.recheck(control)?;
    verify(&staged, &plan.to.exe, control)?;
    idle()?;
    active(control)?;
    ensure!(
        Handle::from_path(&plan.root)? == plan.directory
            && Handle::from_path(&exe)? == plan.original,
        "Managed proxy changed during staging"
    );
    fs::rename(staged, &exe).context(
        "Cannot switch the proxy executable. Close the proxy and check folder permissions.",
    )?;
    Ok(exe)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash_file;
    use std::{cell::Cell, sync::atomic::AtomicBool};

    fn control() -> Control<'static> {
        static STOP: AtomicBool = AtomicBool::new(false);
        Control {
            cancel: &STOP,
            progress: &|_, _| {},
        }
    }

    struct Fixture {
        _temp: tempfile::TempDir,
        root: PathBuf,
        exe: PathBuf,
        package: PathBuf,
        pins: Vec<Pin>,
        latest: Release,
    }

    impl Fixture {
        fn new() -> Result<Self> {
            let temp = tempfile::tempdir()?;
            let root = temp.path().join(FOLDER);
            fs::create_dir(&root)?;
            let exe = root.join(executable_name());
            let package = temp.path().join("inert.package");
            fs::write(&exe, b"old")?;
            fs::write(&package, b"new")?;
            fs::write(root.join("proxyconfig.ini"), b"synthetic settings")?;
            let pin = |path: &Path, version: &'static str| -> Result<Pin> {
                Ok(Pin {
                    version,
                    exe: Asset {
                        name: executable_name(),
                        size: 3,
                        sha256: hash_file(path, &control())?,
                    },
                })
            };
            let pins = vec![pin(&exe, "old")?, pin(&package, "new")?];
            let latest = Release {
                executable: pins[1].exe.clone(),
                package: Asset {
                    name: "inert.package",
                    ..pins[1].exe.clone()
                },
                zipped: false,
            };
            Ok(Self {
                _temp: temp,
                root,
                exe,
                package,
                pins,
                latest,
            })
        }
        fn review(&self, op: Operation) -> Result<Change> {
            prepare_change(&self.root, op, &self.pins, self.latest.clone(), &control())
        }
        fn apply(&self, plan: &Change) -> Result<PathBuf> {
            change(plan, 0, Some(&self.package), &control(), || Ok(()))
        }
        fn verify(&self, bytes: &[u8]) -> Result<()> {
            assert_eq!(fs::read(&self.exe)?, bytes);
            assert_eq!(
                fs::read(self.root.join("proxyconfig.ini"))?,
                b"synthetic settings"
            );
            assert!(
                !fs::read_dir(&self.root)?.any(|entry| entry
                    .unwrap()
                    .file_type()
                    .unwrap()
                    .is_dir())
            );
            Ok(())
        }
    }

    #[test]
    fn approved_upgrade_and_offline_rollback_preserve_portable_settings() -> Result<()> {
        let f = Fixture::new()?;
        assert!(f.review(Operation::Rollback).is_err());
        let plan = f.review(Operation::Update)?;
        assert_eq!(
            (plan.current(), plan.desired(), plan.download_bytes()),
            ("old", "new", 3)
        );
        assert_eq!(plan.budgets().len(), 1);
        assert_eq!(fs::read_dir(&f.root)?.count(), 2);
        assert_eq!(f.apply(&plan)?, f.exe);
        f.verify(b"new")?;
        assert!(f.apply(&plan).is_err());
        assert!(f.review(Operation::Update).is_err());
        let back = f.review(Operation::Rollback)?;
        assert_eq!(
            (back.current(), back.desired(), back.download_bytes()),
            ("new", "old", 0)
        );
        fs::remove_file(&f.package)?;
        assert_eq!(change(&back, 0, None, &control(), || Ok(()))?, f.exe);
        f.verify(b"old")?;
        assert_eq!(known(&f.root, &f.pins, &control())?, Some(f.exe.clone()));
        assert_eq!(fs::read(backup(&f.root, &f.pins[1]))?, b"new");
        Ok(())
    }

    #[test]
    fn failed_preconditions_preserve_the_installed_version() -> Result<()> {
        let f = Fixture::new()?;
        let plan = f.review(Operation::Update)?;
        let count = Cell::new(0);
        assert!(
            change(&plan, 0, Some(&f.package), &control(), || {
                count.set(count.get() + 1);
                ensure!(count.get() == 1, "proxy started after approval");
                Ok(())
            })
            .is_err()
        );
        assert_eq!(count.get(), 2);
        f.verify(b"old")?;
        fs::write(&f.package, b"bad")?;
        assert!(f.apply(&plan).is_err());
        f.verify(b"old")?;
        fs::write(&f.exe, b"mod")?;
        assert!(f.apply(&plan).is_err());
        assert!(f.review(Operation::Update).is_err());
        f.verify(b"mod")
    }

    #[test]
    fn reject_corrupt_backup_before_or_after_rollback_review() -> Result<()> {
        let f = Fixture::new()?;
        f.apply(&f.review(Operation::Update)?)?;
        let back = f.review(Operation::Rollback)?;
        let path = backup(&f.root, &f.pins[0]);
        fs::write(&path, b"bad")?;
        assert!(f.apply(&back).is_err());
        assert!(f.review(Operation::Rollback).is_err());
        assert_eq!(fs::read(&path)?, b"bad");
        f.verify(b"new")
    }

    #[test]
    fn no_linked_executables_or_unverified_backup_replacement() -> Result<()> {
        let f = Fixture::new()?;
        let plan = f.review(Operation::Update)?;
        let unknown = backup(&f.root, &f.pins[0]);
        fs::write(&unknown, b"bad")?;
        assert!(f.apply(&plan).is_err());
        assert_eq!(fs::read(unknown)?, b"bad");
        fs::hard_link(&f.exe, f.root.join("alias"))?;
        assert!(f.review(Operation::Update).is_err());
        f.verify(b"old")
    }

    #[test]
    fn cancel_after_transfer_keeps_original_intact() -> Result<()> {
        let f = Fixture::new()?;
        let plan = f.review(Operation::Update)?;
        let cancel = AtomicBool::new(false);
        let ctl = Control {
            cancel: &cancel,
            progress: &|done, total| {
                if done == total {
                    cancel.store(true, Ordering::Relaxed)
                }
            },
        };
        assert!(change(&plan, 0, Some(&f.package), &ctl, || Ok(())).is_err());
        assert!(cancel.load(Ordering::Relaxed));
        f.verify(b"old")
    }

    #[test]
    fn losing_backup_space_does_not_switch_versions() -> Result<()> {
        let f = Fixture::new()?;
        let plan = f.review(Operation::Update)?;
        // Review the complete update, prepare and install the isolated copy,
        // and unpack it. Space disappears just before saving the prior version.
        let high = u64::MAX;
        let err =
            space::with_available(&[high, high, high, high, 0], || f.apply(&plan)).unwrap_err();
        assert!(err.to_string().contains("shortfall"));
        f.verify(b"old")?;
        assert!(!backup(&f.root, &f.pins[0]).exists());
        f.apply(&plan)?;
        let back = f.review(Operation::Rollback)?;
        let err = space::with_available(&[high, 0], || f.apply(&back)).unwrap_err();
        assert!(err.to_string().contains("shortfall"));
        f.verify(b"new")?;
        assert_eq!(fs::read(backup(&f.root, &f.pins[0]))?, b"old");
        assert!(!backup(&f.root, &f.pins[1]).exists());
        Ok(())
    }

    #[test]
    fn current_production_pins_match_package_identity() -> Result<()> {
        if !supported() {
            assert!(release().is_err());
            return Ok(());
        }
        let current = release()?;
        let pins = approved(&current);
        assert!(RELEASE.ends_with(&format!("/v{VERSION}")));
        assert!(current.package.name.contains(VERSION));
        assert!(MEMBER.contains(VERSION));
        for pair in pins.windows(2) {
            assert!(
                semver::Version::parse(pair[0].version)? < semver::Version::parse(pair[1].version)?
            );
            assert_ne!(pair[0].exe.sha256, pair[1].exe.sha256);
        }
        Ok(())
    }
}
