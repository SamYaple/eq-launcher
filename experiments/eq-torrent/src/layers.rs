//! Authenticate a release before preview. Only call [Release::prepare]
//! on a synchronous worker after explicit approval of the resulting plan.
use crate::{
    Limits, Visibility, active, check_peers, check_stage, options, receive, select, select_for,
};
use anyhow::{Result, ensure};
use eq_install::{
    Control,
    repair::{
        self,
        torrent::{
            self,
            catalog::{self, Catalog, Layer},
        },
    },
    transfers::Settings,
};
use sha2::{Digest, Sha256};
use std::{fmt::Write, net::SocketAddr};

/// Immutable, already loaded metainfo and fixed loopback seeds for one layer.
pub struct Source<'a> {
    pub metainfo: &'a [u8],
    pub peers: &'a [SocketAddr],
}

/// An inventory read from bytes authenticated against a caller-trusted pin.
pub struct Release(Catalog);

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
        Ok(Self(catalog::parse(bytes)?))
    }

    /// Pass its available entries to [torrent::preview] before approval.
    pub fn catalog(&self) -> &Catalog {
        &self.0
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
        for group in self.0.group(self.0.available())? {
            let data = read(group.layer)?;
            group.layer.verify(&data)?;
            let selection = select_for(&data, &group.requests(), visibility)?;
            ensure!(
                selection.infohash == group.layer.infohash(),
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
        for group in self.0.group(approved.additions())? {
            active(control.cancel)?;
            let input = source(group.layer)?;
            active(control.cancel)?;
            group.layer.verify(input.metainfo)?;
            check_peers(input.peers)?;
            let selection = select(input.metainfo, &group.requests())?;
            ensure!(
                selection.infohash == group.layer.infohash(),
                "Layer infohash mismatch"
            );
            ready.push((input, selection));
        }

        // create_stage repeats the plan's destination and disk checks. The
        // catalog enforces disjoint paths, so write each file once in place.
        active(control.cancel)?;
        let stage = approved.create_stage()?;
        check_stage(stage.path())?;
        let mut offset = 0;
        for (input, selection) in ready {
            let length = selection.total;
            receive(
                input.metainfo,
                selection,
                input.peers,
                stage.path(),
                limits,
                control.cancel,
                &|done, _| (control.progress)(offset + done, total),
            )?;
            offset += length;
        }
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
