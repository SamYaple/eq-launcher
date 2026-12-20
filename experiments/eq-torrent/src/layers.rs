//! Authenticate a release before preview. Only prepare a download on a
//! synchronous worker after explicit approval of the resulting plan.
use crate::{
    Limits, Selection, Visibility, active, check_sources, check_stage, options, receive, select_for,
};
use anyhow::{Context, Result, ensure};
use eq_install::{
    Control,
    repair::{
        self,
        torrent::{
            self,
            catalog::{self, Catalog, Group, Layer},
        },
    },
    transfers::Settings,
};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, fmt::Write, net::SocketAddr};

mod resume;

/// Immutable, already loaded metainfo. Private transfers require IPv4
/// loopback peers. Public transfers accept optional caller-approved IPv4
/// peers (including LAN seeds) in addition to public discovery.
pub struct Source<'a> {
    pub metainfo: &'a [u8],
    pub peers: &'a [SocketAddr],
}

/// An inventory read from bytes authenticated against a caller-trusted pin.
pub struct Release {
    catalog: Catalog,
    tracker: Option<String>,
}

/// Peer limits are for the whole launcher. A download must wait for the
/// previous seed session to finish shutting down, even on a folder switch.
pub(crate) fn peer_session(control: &Control<'_>) -> Result<std::sync::MutexGuard<'static, ()>> {
    use std::sync::{Mutex, TryLockError};
    static SESSION: Mutex<()> = Mutex::new(());
    loop {
        active(control.cancel)?;
        match SESSION.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(TryLockError::WouldBlock) => {
                std::thread::sleep(std::time::Duration::from_millis(25))
            }
            Err(TryLockError::Poisoned(_)) => {
                anyhow::bail!("Previous peer session failed. Restart the launcher.")
            }
        }
    }
}

impl Release {
    pub(crate) fn validate_layer(
        &self,
        data: &[u8],
        group: &Group<'_>,
        visibility: Visibility,
    ) -> Result<Selection> {
        group.layer.verify(data)?;
        let mut selection = select_for(data, &group.requests(), visibility)?;
        ensure!(
            selection.infohash.as_string() == group.layer.infohash(),
            "Layer infohash mismatch"
        );
        ensure!(
            selection.file_count == group.files.len(),
            "Unlisted torrent files"
        );
        ensure!(
            group.files.iter().enumerate().all(|(id, file)| {
                selection
                    .paths
                    .get(&id)
                    .is_some_and(|path| path == std::path::Path::new(&file.path))
            }),
            "Torrent file order differs from catalog"
        );
        // The descriptor is authenticated and structurally checked even when
        // the signed release redirects discovery. Never announce private layers.
        if let (Visibility::Public, Some(url)) = (visibility, &self.tracker) {
            selection.tracker = Some(url.clone());
        }
        Ok(selection)
    }
}

/// Keeps the private temporary donor alive for a separate [repair::apply].
/// Dropping this value discards the staged files.
pub struct Verified {
    plan: repair::Plan,
    _stage: tempfile::TempDir,
}

impl Verified {
    pub fn plan(&self) -> &repair::Plan {
        &self.plan
    }
}

impl Release {
    /// Supply a trusted lower-case SHA-256 hex string from outside the
    /// distribution channel. A sidecar beside the catalog does not suffice.
    pub fn authenticate(bytes: &[u8], pin: &str) -> Result<Self> {
        ensure!(bytes.len() <= 16 << 20, "Oversized repair catalog");
        let mut actual = String::with_capacity(64);
        for byte in Sha256::digest(bytes) {
            write!(actual, "{byte:02x}")?;
        }
        ensure!(actual == pin, "Catalog SHA-256 mismatch");
        Ok(Self {
            catalog: catalog::parse(bytes)?,
            tracker: None,
        })
    }

    /// The manifest override is accepted only from the same authenticated
    /// release as the catalog. A local installation inventory has no say.
    pub fn from_signed(data: &eq_install::trust::data::Release) -> Result<Self> {
        let mut release = Self::authenticate(data.catalog(), data.catalog_sha256())?;
        release.tracker = data.tracker().map(str::to_owned);
        Ok(release)
    }

    #[cfg(test)]
    pub(crate) fn with_test_tracker(mut self, url: &str) -> Self {
        eq_install::manifest::validate_tracker_url(url).unwrap();
        self.tracker = Some(url.to_owned());
        self
    }

    /// Pass its available entries to [torrent::preview] before approval.
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }

    /// Verify private membership with the same parser used for transfer.
    /// This operation does not open a session or contact any peers.
    pub fn verify_files(&self, read: impl FnMut(&Layer) -> Result<Vec<u8>>) -> Result<usize> {
        self.verify(Visibility::Private, read)
    }

    /// Check a wholly public catalog offline. This does not enable public
    /// transfers, tracker requests, peer discovery, or uploads.
    pub fn verify_public_files(
        &self,
        read: impl FnMut(&Layer) -> Result<Vec<u8>>,
    ) -> Result<usize> {
        self.verify(Visibility::Public, read)
    }

    fn verify(
        &self,
        visibility: Visibility,
        mut read: impl FnMut(&Layer) -> Result<Vec<u8>>,
    ) -> Result<usize> {
        let mut count = 0;
        for group in self.catalog.group(self.catalog.available())? {
            let data = read(group.layer)?;
            let selection = self.validate_layer(&data, &group, visibility)?;
            count += selection.file_count;
        }
        Ok(count)
    }

    /// Resolve all approved layers from local memory. Every layer is
    /// authenticated and checked before the first connection. Report aggregate
    /// selected-byte progress (not wire traffic). A full progress bar precedes
    /// the final file checks. Only a successful return authorizes an apply.
    pub fn prepare<'a>(
        &self,
        approved: &torrent::Plan,
        settings: Settings,
        control: &Control<'_>,
        source: impl FnMut(&Layer) -> Result<Source<'a>>,
    ) -> Result<Verified> {
        self.prepare_with(Visibility::Private, approved, settings, control, source)
    }

    /// Download approved missing files from a public release. Obtain explicit
    /// consent to share the peer IP and layer infohash with the HTTPS project
    /// tracker, DHT and public swarm. Public metadata and peer exchange remain
    /// enabled. No inbound file listener, file uploads, seeding or auto-apply.
    pub fn prepare_public<'a>(
        &self,
        approved: &torrent::Plan,
        settings: Settings,
        control: &Control<'_>,
        source: impl FnMut(&Layer) -> Result<Source<'a>>,
    ) -> Result<Verified> {
        self.prepare_with(Visibility::Public, approved, settings, control, source)
    }

    fn prepare_with<'a>(
        &self,
        visibility: Visibility,
        approved: &torrent::Plan,
        settings: Settings,
        control: &Control<'_>,
        mut source: impl FnMut(&Layer) -> Result<Source<'a>>,
    ) -> Result<Verified> {
        active(control.cancel)?;
        settings.validate()?;
        let limits = Limits {
            max_connections: settings.max_torrent_connections,
            max_download_mb_per_sec: settings.max_download_mb_per_sec,
        };
        options(limits)?;
        let total = usize::try_from(approved.bytes())?;
        let mut ready = Vec::new();
        let complete: HashMap<_, _> = self
            .catalog
            .group(self.catalog.available())?
            .into_iter()
            .map(|group| (group.layer.id(), group))
            .collect();
        for group in self.catalog.group(approved.additions())? {
            active(control.cancel)?;
            let input = source(group.layer)?;
            active(control.cancel)?;
            check_sources(input.peers, visibility)?;
            // Verify even the unrequested entries before any network traffic.
            // Only the approved subset is passed to storage and the engine.
            let all = &complete[group.layer.id()];
            let mut selection = self.validate_layer(input.metainfo, all, visibility)?;
            let mut wanted = group.files.iter().peekable();
            selection.total = 0;
            for (id, file) in all.files.iter().enumerate() {
                // Catalog::group checked size, kind and digest. An installed
                // inventory can assign the same bytes to a different component.
                if wanted.next_if(|next| next.path == file.path).is_some() {
                    selection.total += usize::try_from(file.size)?;
                } else {
                    selection.paths.remove(&id);
                    selection.sizes.remove(&id);
                }
            }
            ensure!(wanted.next().is_none(), "Inconsistent file selection");
            ready.push((group.layer.id(), input, selection, group.files));
        }

        // The full space check is conservative even with cached files.
        // Trust no state from a prior job until this release is approved.
        active(control.cancel)?;
        let _session = peer_session(control)?;
        let stage = approved.create_stage()?;
        check_stage(stage.path())?;
        let cache = resume::Cache::open(approved.staging_parent())?;
        let mut offset = 0;
        let mut remaining = approved
            .additions()
            .iter()
            .map(|file| file.path.as_str())
            .collect();
        for (layer, input, mut selection, files) in ready {
            active(control.cancel)?;
            let length = selection.total;
            cache.restore(&mut selection, &files, control)?;
            let restored = length - selection.total;
            approved.recheck_layer(&remaining)?;
            receive(
                input.metainfo,
                selection,
                input.peers,
                cache.path(),
                limits,
                control.cancel,
                &|done, _| (control.progress)(offset + restored + done, total),
            )
            .with_context(|| format!("Could not download layer {layer}"))?;
            offset += length;
            for file in files {
                remaining.remove(file.path.as_str());
            }
        }
        cache.finish(approved.additions(), stage.path(), control)?;
        // Donor verification reports file counts. Do not mix those with
        // download bytes or permit the caller to apply a partial selection.
        let verify = Control {
            cancel: control.cancel,
            progress: &|_, _| {},
        };
        let plan = torrent::staged(approved, stage.path(), &verify)?;
        active(control.cancel)?;
        Ok(Verified {
            plan,
            _stage: stage,
        })
    }
}
