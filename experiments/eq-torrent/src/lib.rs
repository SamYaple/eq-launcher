//! Offline public/private v1 catalog checks, private loopback tests and
//! explicit public downloads via [layers::Release::prepare_public], and a
//! separate opt-in read-only seed session via [layers::Release::seed_public].
//!
//! Call from a dedicated synchronous worker. Before calling, verify the SHA-256
//! pin of the complete metainfo and the manifest's repair eligibility rules.
//! Supply a fresh private staging directory, never the game or a donor. Discard
//! it on error, and recheck each payload SHA-256 before publication.
pub mod layers;
mod seed;
mod seed_storage;
mod storage;
#[cfg(test)]
mod tests;
mod tracker;

use anyhow::{Context, Result, ensure};
use librqbit::{
    AddTorrent, AddTorrentOptions, Session, SessionOptions, limits::LimitsConfig,
    storage::StorageFactoryExt, torrent_from_bytes,
};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    num::NonZeroU32,
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_connections: u16,
    pub max_download_mb_per_sec: u32,
}

fn options(limits: Limits) -> Result<SessionOptions> {
    ensure!(
        (1..=1000).contains(&limits.max_connections),
        "Invalid peer limit"
    );
    let bps = limits
        .max_download_mb_per_sec
        .checked_mul(1_000_000)
        .context("Torrent download limit exceeds 4294 MB/s")?;
    Ok(SessionOptions {
        dht: None,
        listen: None,
        disable_local_service_discovery: true,
        disable_trackers: true,
        disable_upload: true,
        ipv4_only: true,
        peer_limit: Some(limits.max_connections.into()),
        ratelimits: LimitsConfig {
            download_bps: NonZeroU32::new(bps),
            upload_bps: None,
        },
        ..Default::default()
    })
}

fn component(name: &str) -> Result<()> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_lowercase();
    ensure!(
        !name.is_empty()
            && name.len() <= 255
            && !name.ends_with(['.', ' '])
            && !name.starts_with('.')
            && name
                .bytes()
                .all(|b| (b' '..=b'~').contains(&b) && !b"<>:\"/\\|?*~".contains(&b))
            && !matches!(
                stem.as_str(),
                "con" | "prn" | "nul" | "aux" | "conin$" | "conout$"
            )
            && !["com", "lpt"].iter().any(|p| stem
                .strip_prefix(p)
                .is_some_and(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_digit())),
        "Unsupported repair path"
    );
    Ok(())
}

struct Selection {
    file_count: usize,
    infohash: librqbit_core::hash_id::Id20,
    layer_bytes: u64,
    tracker: Option<String>,
    paths: HashMap<usize, PathBuf>,
    sizes: HashMap<usize, u64>,
    total: usize,
    stall_timeout: Duration,
}

#[derive(Clone, Copy)]
enum Visibility {
    Private,
    Public,
}

// librqbit accepts extra fields and decodes an omitted private flag as false.
// Check the publisher's exact canonical bencoding against the parsed fields,
// including the absence of announce-list, other discovery data and private=0.
fn consume(input: &mut &[u8], expected: &[u8]) -> Result<()> {
    *input = input
        .strip_prefix(expected)
        .context("Noncanonical repair metainfo")?;
    Ok(())
}

fn select(bytes: &[u8], files: &[(&str, u64)]) -> Result<Selection> {
    select_for(bytes, files, Visibility::Private)
}

fn select_for(bytes: &[u8], files: &[(&str, u64)], visibility: Visibility) -> Result<Selection> {
    ensure!(
        !files.is_empty() && bytes.len() <= 16 << 20,
        "Empty selection or oversized metainfo"
    );
    let torrent = torrent_from_bytes(bytes).context("Invalid metainfo")?;
    let info = torrent.info.data;
    let announce = torrent
        .announce
        .as_ref()
        .map(|url| std::str::from_utf8(url.0))
        .transpose()?;
    if let Some(url) = announce {
        eq_install::manifest::validate_tracker_url(url)?;
    }
    match visibility {
        Visibility::Private => ensure!(info.private, "Expected private repair metainfo"),
        Visibility::Public => ensure!(
            !info.private && announce.is_some(),
            "Expected public metainfo with an HTTPS tracker"
        ),
    }
    ensure!(
        torrent.announce_list.is_empty()
            && info.name.as_ref().map(|v| v.0) == Some(&b"eq-repair"[..])
            && info.attr.is_none()
            && info.symlink_path.is_none()
            && info.length.is_none(),
        "Expected an eq-repair torrent"
    );
    let mut input = bytes;
    consume(&mut input, b"d")?;
    if let Some(url) = announce {
        consume(&mut input, format!("8:announce{}:", url.len()).as_bytes())?;
        consume(&mut input, url.as_bytes())?;
    }
    consume(&mut input, b"4:infod5:filesl")?;
    ensure!(
        info.piece_length.is_power_of_two() && (16384..=4194304).contains(&info.piece_length),
        "Unsupported piece length"
    );
    let entries = info
        .files
        .as_ref()
        .context("Expected multiple-file torrent")?;
    ensure!(
        entries.len() <= 100_000 && files.len() <= entries.len(),
        "Unexpected file count"
    );
    let mut wanted: HashMap<_, _> = files.iter().copied().collect();
    ensure!(wanted.len() == files.len(), "Repeated file selection");
    let mut paths = HashMap::new();
    let mut sizes = HashMap::new();
    let mut seen = HashSet::new();
    let mut directories = HashMap::new();
    let mut length = 0u64;
    let mut total = 0u64;
    for (id, f) in entries.iter().enumerate() {
        ensure!(
            f.attr.is_none() && f.symlink_path.is_none() && (1..=32).contains(&f.path.len()),
            "Unsupported file attributes"
        );
        length = length
            .checked_add(f.length)
            .context("Torrent length overflow")?;
        consume(
            &mut input,
            format!("d6:lengthi{}e4:pathl", f.length).as_bytes(),
        )?;
        let mut path = String::new();
        for part in &f.path {
            let value = std::str::from_utf8(part.0)?;
            component(value)?;
            consume(&mut input, format!("{}:", value.len()).as_bytes())?;
            consume(&mut input, value.as_bytes())?;
            if !path.is_empty() {
                let key = path.to_ascii_lowercase();
                ensure!(
                    !seen.contains(&key)
                        && directories.entry(key).or_insert_with(|| path.clone()) == &path,
                    "Directory collision"
                );
                path.push('/');
            }
            path.push_str(value);
            ensure!(path.len() <= 4096, "Excessive path length");
        }
        consume(&mut input, b"ee")?;
        let key = path.to_ascii_lowercase();
        ensure!(
            !directories.contains_key(&key) && seen.insert(key),
            "Path collision"
        );
        if let Some(size) = wanted.remove(path.as_str()) {
            ensure!(size == f.length, "Selected length mismatch");
            total += size;
            sizes.insert(id, size);
            paths.insert(id, PathBuf::from(path));
        }
    }
    ensure!(wanted.is_empty(), "File absent from torrent");
    consume(
        &mut input,
        format!(
            "e4:name9:eq-repair12:piece lengthi{}e6:pieces{}:",
            info.piece_length,
            info.pieces.0.len()
        )
        .as_bytes(),
    )?;
    consume(&mut input, info.pieces.0)?;
    if info.private {
        consume(&mut input, b"7:privatei1e")?;
    }
    ensure!(input == b"ee", "Unexpected fields in repair metainfo");
    ensure!(
        length > 0 && length.div_ceil(info.piece_length.into()) * 20 == info.pieces.0.len() as u64,
        "Unexpected piece count"
    );
    let file_count = entries.len();
    info.validate()?;
    Ok(Selection {
        file_count,
        infohash: torrent.info_hash,
        layer_bytes: length,
        tracker: match visibility {
            Visibility::Private => None,
            Visibility::Public => announce.map(str::to_owned),
        },
        paths,
        sizes,
        total: total.try_into()?,
        stall_timeout: Duration::from_secs(45),
    })
}

fn check_stage(stage: &Path) -> Result<()> {
    ensure!(
        stage.is_absolute() && !stage.components().any(|c| c == Component::ParentDir),
        "Choose an absolute staging directory"
    );
    for dir in stage.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = fs::symlink_metadata(dir)?;
        ensure!(
            meta.is_dir() && !meta.is_symlink(),
            "Linked staging directory"
        );
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(
                meta.file_attributes() & 0x400 == 0,
                "Redirected staging directory"
            );
        }
    }
    ensure!(
        fs::read_dir(stage)?.next().is_none(),
        "Staging directory must be empty"
    );
    Ok(())
}

fn active(cancel: &AtomicBool) -> Result<()> {
    ensure!(!cancel.load(Ordering::Relaxed), "Torrent cancelled");
    Ok(())
}

/// Stages only explicitly selected files, reporting verified selected bytes.
/// Synthetic prototype restricted to fixed IPv4 loopback seeds. No seeding.
pub fn download(
    metainfo: &[u8],
    files: &[(&str, u64)],
    peers: &[SocketAddr],
    stage: &Path,
    limits: Limits,
    cancel: &AtomicBool,
    progress: &dyn Fn(usize, usize),
) -> Result<()> {
    active(cancel)?;
    check_peers(peers)?;
    options(limits)?;
    check_stage(stage)?;
    let selection = select(metainfo, files)?;
    let _session = layers::peer_session(&eq_install::Control { cancel, progress })?;
    receive(metainfo, selection, peers, stage, limits, cancel, progress)
}

fn check_peers(peers: &[SocketAddr]) -> Result<()> {
    check_sources(peers, Visibility::Private)
}

fn check_sources(peers: &[SocketAddr], visibility: Visibility) -> Result<()> {
    ensure!(
        tokio::runtime::Handle::try_current().is_err(),
        "Call on a dedicated worker thread"
    );
    if matches!(visibility, Visibility::Public) {
        ensure!(
            peers.len() <= 1000
                && peers.iter().all(|addr| matches!(addr,
                SocketAddr::V4(v4) if v4.port() > 0 && !v4.ip().is_unspecified()
                    && !v4.ip().is_broadcast() && !v4.ip().is_multicast())),
            "Invalid public torrent seed address"
        );
        return Ok(());
    }
    ensure!(
        !peers.is_empty()
            && peers.len() <= 1000
            && peers
                .iter()
                .all(|p| p.ip() == IpAddr::V4(Ipv4Addr::LOCALHOST) && p.port() != 0),
        "Prototype permits only explicit loopback peers"
    );
    Ok(())
}

// Internal only. The caller owns an initially empty private stage and
// guarantees disjoint paths across layers. Never resume or overwrite files.
fn receive(
    metainfo: &[u8],
    mut selection: Selection,
    peers: &[SocketAddr],
    stage: &Path,
    limits: Limits,
    cancel: &AtomicBool,
    progress: &dyn Fn(usize, usize),
) -> Result<()> {
    active(cancel)?;
    let mut opts = options(limits)?;
    let total = selection.total;
    progress(0, total);
    active(cancel)?;
    for path in selection.paths.values_mut() {
        active(cancel)?;
        *path = stage.join(&*path);
        fs::create_dir_all(path.parent().context("Missing stage parent")?)?;
        File::create_new(path)?;
    }
    if total == 0 {
        return Ok(());
    }
    let storage = storage::Selected::new(selection.paths, opts.ratelimits.download_bps)?;
    let mut ids = selection
        .sizes
        .iter()
        .filter_map(|(&i, &len)| (len != 0).then_some(i))
        .collect::<Vec<_>>();
    ids.sort_unstable();
    let mut add = AddTorrentOptions {
        only_files: Some(ids),
        initial_peers: Some(peers.to_vec()),
        disable_trackers: true,
        storage_factory: Some(storage.clone().boxed()),
        ..Default::default()
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(async {
        if let Some(tracker) = selection.tracker.as_deref() {
            // This session starts with none of the layer's pieces. Reporting
            // the full size avoids revealing which files are missing locally.
            tracker::discover(
                &mut opts,
                &mut add,
                tracker,
                selection.infohash,
                selection.layer_bytes,
                cancel,
            )
            .await?;
        }
        active(cancel)?;
        let session = Session::new_with_opts(stage.to_owned(), opts).await?;
        let result = async {
            active(cancel)?;
            let handle = session
                .add_torrent(AddTorrent::from_bytes(metainfo.to_vec()), Some(add))
                .await?
                .into_handle()
                .context("Missing torrent handle")?;
            let mut last = 0;
            let mut changed = Instant::now();
            loop {
                active(cancel)?;
                let stats = handle.stats();
                ensure!(stats.uploaded_bytes == 0, "Unexpected upload");
                if let Some(e) = stats.error {
                    anyhow::bail!("Torrent failed: {e}");
                }
                let verified: u64 = selection
                    .sizes
                    .iter()
                    .map(|(&i, &len)| stats.file_progress.get(i).copied().unwrap_or(0).min(len))
                    .sum();
                // The last piece can finish before the library has updated
                // per-file counters. Completion covers selected pieces only.
                let done = if stats.finished {
                    total
                } else {
                    usize::try_from(verified)?
                };
                if done > last {
                    progress(done, total);
                    active(cancel)?;
                    last = done;
                    changed = Instant::now();
                }
                if stats.finished {
                    return Ok(());
                }
                ensure!(
                    changed.elapsed() < selection.stall_timeout,
                    "No verified progress from approved peers"
                );
                tokio::time::sleep(Duration::from_millis(75)).await;
            }
        }
        .await;
        storage.stop();
        session.stop().await;
        result
    })?;
    drop(runtime);
    active(cancel)?;
    for (id, path) in storage.paths.iter() {
        let meta = fs::symlink_metadata(path)?;
        ensure!(
            meta.is_file() && meta.len() == selection.sizes[id],
            "Staged size mismatch"
        );
    }
    Ok(())
}
