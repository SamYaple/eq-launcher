//! One opt-in, publicly discoverable session. Downloads have a different
//! session, different storage and uploads disabled. Never point librqbit's
//! filesystem backend at an installation.
use crate::{
    Visibility, active,
    layers::Release,
    seed_storage::{self, ReadOnly},
};
use anyhow::{Context, Result, ensure};
use eq_install::{Control, repair::torrent::catalog::Layer, transfers::Settings};
use librqbit::{
    AddTorrent, AddTorrentOptions, DhtSessionConfig, ListenerMode, ListenerOptions, ManagedTorrent,
    Session, SessionOptions, generate_peer_id, storage::StorageFactoryExt,
};
use librqbit_core::hash_id::Id20;
use serde::Deserialize;
use std::{
    fmt::Write,
    net::Ipv4Addr,
    path::Path,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::{
    task::JoinSet,
    time::{sleep, timeout},
};

const POLL: Duration = Duration::from_millis(100);

struct Candidate {
    endpoint: String,
    metadata: Vec<u8>,
    storage: ReadOnly,
}

impl Release {
    /// Call only on a dedicated worker after explicit approval to serve
    /// public layer bytes and disclose IP, port and infohash to tracker, DHT
    /// and peers. Each layer must be complete and independently verified.
    /// Keep the installation quiescent. Cancellation is a normal shutdown.
    /// `on_ready` reports the number served. Zero returns without networking.
    pub fn seed_public(
        &self,
        root: &Path,
        settings: Settings,
        control: &Control<'_>,
        source: impl FnMut(&Layer) -> Result<Vec<u8>>,
        on_ready: impl Fn(usize),
    ) -> Result<()> {
        let result = self.run_seed(root, settings, control, source, true, |count, _| {
            on_ready(count)
        });
        if control.cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        result
    }

    fn run_seed(
        &self,
        root: &Path,
        settings: Settings,
        control: &Control<'_>,
        mut source: impl FnMut(&Layer) -> Result<Vec<u8>>,
        public: bool,
        ready: impl Fn(usize, u16),
    ) -> Result<()> {
        ensure!(
            tokio::runtime::Handle::try_current().is_err(),
            "Use a dedicated seeding worker"
        );
        settings.validate()?;
        active(control.cancel)?;
        let limit = usize::from(settings.max_torrent_connections);
        let mut candidates = Vec::new();
        let mut checked = 0;
        let total = self.catalog().available().len();
        for group in self.catalog().group(self.catalog().available())? {
            active(control.cancel)?;
            let metadata = source(group.layer)?;
            let endpoint = self
                .validate_layer(&metadata, &group, Visibility::Public)?
                .tracker
                .context("Missing public seed tracker")?;
            let progress = Control {
                cancel: control.cancel,
                progress: &|n, _| (control.progress)(checked + n, total),
            };
            let validated = seed_storage::validate(root, &group.files, &progress)?;
            active(control.cancel)?;
            checked += group.files.len();
            (control.progress)(checked, total);
            if let Some(storage) = validated {
                candidates.push(Candidate {
                    endpoint,
                    metadata,
                    storage,
                });
                if candidates.len() == limit {
                    break;
                }
            }
        }
        active(control.cancel)?;
        if candidates.is_empty() {
            ready(0, 0);
            return Ok(());
        }
        let _session = crate::layers::peer_session(control)?;
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?
            .block_on(serve(candidates, limit, public, control, ready))
    }
}

fn options(peer: Id20, public: bool, limit: usize) -> SessionOptions {
    let addr = if public {
        Ipv4Addr::UNSPECIFIED
    } else {
        Ipv4Addr::LOCALHOST
    };
    SessionOptions {
        peer_id: Some(peer),
        disable_upload: false,
        disable_trackers: true, // HTTPS tracker is handled separately below.
        disable_local_service_discovery: true,
        ipv4_only: true,
        listen: Some(ListenerOptions {
            mode: ListenerMode::TcpOnly,
            listen_addr: (addr, 0).into(),
            // Only the opted-in seed session has a public TCP listener.
            // Its short router lease expires when the worker stops renewing it.
            enable_upnp_port_forwarding: public,
            ipv4_only: true,
            max_pending_incoming_handshake_checks: limit.min(32),
            ..Default::default()
        }),
        dht: public.then(|| DhtSessionConfig {
            persistence: None,
            ..Default::default()
        }),
        ..Default::default()
    }
}

async fn serve(
    candidates: Vec<Candidate>,
    limit: usize,
    public: bool,
    control: &Control<'_>,
    ready: impl Fn(usize, u16),
) -> Result<()> {
    let peer = generate_peer_id(b"-EQ0001-");
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .user_agent("eq-launcher/1")
        .build()?;
    // This nominal output folder is never used. Every addition has its own
    // mandatory read-only backend. No persistence or resume files.
    let session =
        Session::new_with_opts(std::env::temp_dir(), options(peer, public, limit)).await?;
    let mut announces = JoinSet::new();
    let mut live = Vec::new();
    let port = session.listen_addr().map(|a| a.port()).unwrap_or(0);
    let result: Result<()> = async {
        ensure!(port != 0 && port != 4240, "Unavailable seed port");
        let count = candidates.len();
        let mut verified = Vec::with_capacity(count);
        for (i, candidate) in candidates.into_iter().enumerate() {
            active(control.cancel)?;
            // A failed initial piece read is normally interpreted as missing
            // data by librqbit. Never allow a partial torrent to go live.
            let opts = AddTorrentOptions {
                paused: true,
                disable_trackers: true,
                peer_limit: Some(limit / count + usize::from(i < limit % count)),
                storage_factory: Some(candidate.storage.clone().boxed()),
                ..Default::default()
            };
            let handle = session
                .add_torrent(AddTorrent::from_bytes(candidate.metadata), Some(opts))
                .await?
                .into_handle()
                .context("Missing paused seed")?;
            loop {
                active(control.cancel)?;
                if let Ok(result) = timeout(POLL, handle.wait_until_initialized()).await {
                    result?;
                    break;
                }
            }
            let stats = handle.stats();
            ensure!(
                !candidate.storage.failed()
                    && handle.is_paused()
                    && stats.finished
                    && stats.progress_bytes == stats.total_bytes,
                "Seed data changed or disagrees with the published torrent"
            );
            verified.push((handle, candidate.storage, candidate.endpoint));
        }
        for (handle, storage, endpoint) in verified {
            active(control.cancel)?;
            session.unpause(&handle).await?;
            if public {
                let tracker = Tracker {
                    endpoint,
                    client: client.clone(),
                    peer,
                    port,
                    hash: handle.info_hash(),
                };
                announces.spawn(tracker.clone().periodic(handle.clone()));
                live.push((handle, storage, Some(tracker)));
            } else {
                live.push((handle, storage, None));
            }
        }
        active(control.cancel)?;
        ready(live.len(), port);
        while !control.cancel.load(Ordering::Relaxed) {
            ensure!(
                live.iter()
                    .all(|(h, storage, _)| !storage.failed() && h.live().is_some()),
                "Seeding session interrupted"
            );
            sleep(POLL).await;
        }
        Ok(())
    }
    .await;
    announces.shutdown().await;
    // Stop all uploads before waiting for tracker cleanup. Send all stopped
    // events concurrently with a single deadline even for many layers.
    for (handle, _, tracker) in live {
        let uploaded = handle.stats().uploaded_bytes;
        let _ = session.pause(&handle).await;
        if let Some(tracker) = tracker {
            announces.spawn(async move {
                let _ = tracker.send(uploaded, Event::Stopped).await;
            });
        }
    }
    session.stop().await;
    let _ = timeout(Duration::from_secs(1), async {
        while announces.join_next().await.is_some() {}
    })
    .await;
    result
}

#[derive(Clone)]
struct Tracker {
    endpoint: String,
    client: reqwest::Client,
    peer: Id20,
    port: u16,
    hash: Id20,
}

#[derive(Clone, Copy)]
enum Event {
    Started,
    Update,
    Stopped,
}

#[derive(Deserialize)]
struct Response {
    interval: u64,
    #[serde(rename = "min interval")]
    minimum: Option<u64>,
    #[serde(rename = "failure reason", default)]
    failure: Option<serde::de::IgnoredAny>,
}

fn interval(body: &[u8]) -> Result<Duration> {
    let reply: Response = librqbit_bencode::from_bytes(body)
        .map_err(|_| anyhow::anyhow!("Invalid seed tracker response"))?;
    ensure!(
        reply.failure.is_none() && reply.interval > 0,
        "Seed tracker refused the request"
    );
    Ok(Duration::from_secs(
        reply
            .interval
            .max(reply.minimum.unwrap_or(0))
            .clamp(30, 86400),
    ))
}

impl Tracker {
    fn url(&self, uploaded: u64, event: Event) -> String {
        fn encode(id: Id20) -> String {
            let mut encoded = String::new();
            for b in id.0 {
                write!(encoded, "%{b:02X}").expect("writing to a String");
            }
            encoded
        }
        let event = match event {
            Event::Started => "&event=started",
            Event::Update => "",
            Event::Stopped => "&event=stopped",
        };
        format!(
            "{}?info_hash={}&peer_id={}&port={}{event}&uploaded={uploaded}&downloaded=0&left=0&compact=1&numwant=0",
            self.endpoint,
            encode(self.hash),
            encode(self.peer),
            self.port
        )
    }

    async fn send(&self, uploaded: u64, event: Event) -> Result<Duration> {
        let mut reply = self.client.get(self.url(uploaded, event)).send().await?;
        ensure!(
            reply.status() == reqwest::StatusCode::OK,
            "Seed tracker unavailable"
        );
        let mut bytes = Vec::new();
        while let Some(chunk) = reply.chunk().await? {
            ensure!(
                chunk.len() <= 65536 - bytes.len(),
                "Oversized seed tracker response"
            );
            bytes.extend_from_slice(&chunk);
        }
        interval(&bytes)
    }

    async fn periodic(self, handle: Arc<ManagedTorrent>) {
        let mut event = Event::Started;
        loop {
            // Fall back to DHT on tracker errors. Never log full announce URLs.
            let wait = match self.send(handle.stats().uploaded_bytes, event).await {
                Ok(wait) => {
                    event = Event::Update;
                    wait
                }
                Err(_) => Duration::from_secs(60),
            };
            sleep(wait).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha1::{Digest, Sha1};
    use std::{
        fs,
        io::{Read, Write},
        net::TcpStream,
        sync::atomic::AtomicBool,
        thread,
    };

    const ENDPOINT: &str = "https://tracker.example.org/announce";
    const BYTES: &[u8] = b"seed";
    fn fixture(piece: &[u8]) -> Result<(Release, Vec<u8>, [u8; 20])> {
        fn digest(data: &[u8]) -> String {
            use sha2::{Digest, Sha256};
            Sha256::digest(data)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        }
        let mut info = b"d5:filesld6:lengthi4e4:pathl5:a.dateee4:name9:eq-repair12:piece lengthi16384e6:pieces20:".to_vec();
        info.extend_from_slice(&Sha1::digest(piece));
        info.push(b'e');
        let hash = Sha1::digest(&info);
        let mut data = format!("d8:announce{}:", ENDPOINT.len()).into_bytes();
        data.extend_from_slice(ENDPOINT.as_bytes());
        data.extend_from_slice(b"4:info");
        data.extend_from_slice(&info);
        data.push(b'e');
        let doc = format!(
            r#"{{"schema":1,"layers":[{{"id":"base","version":"1",
            "torrent":"base.torrent","sha256":"{}","infohash":"{hash:x}",
            "files":[{{"path":"a.dat","size":4,"sha256":"{}","kind":"required","component":"base"}}]}}]}}"#,
            digest(&data),
            digest(BYTES)
        );
        Ok((
            Release::authenticate(doc.as_bytes(), &digest(doc.as_bytes()))?,
            data,
            hash.into(),
        ))
    }

    fn connect(port: u16, hash: [u8; 20], id: u8) -> Result<TcpStream> {
        let mut socket = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
        socket.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut hs = [0; 68];
        hs[..20].copy_from_slice(b"\x13BitTorrent protocol");
        hs[28..48].copy_from_slice(&hash);
        hs[48..].fill(id);
        socket.write_all(&hs)?;
        Ok(socket)
    }

    fn closed(socket: &mut TcpStream) -> Result<()> {
        use std::io::ErrorKind;
        match socket.read(&mut [0; 1]) {
            Ok(0) => Ok(()),
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
                ) =>
            {
                Ok(())
            }
            Err(e) => Err(e.into()),
            Ok(_) => anyhow::bail!("Unexpected data on rejected or stopped connection"),
        }
    }

    fn fetch(port: u16, hash: [u8; 20], edit: Option<&Path>) -> Result<TcpStream> {
        let mut socket = connect(port, hash, 42)?;
        let mut hs = [0; 68];
        socket.read_exact(&mut hs)?;
        assert_eq!(&hs[28..48], &hash);
        // We have no pieces. Express interest, wait for the verified bitfield
        // and unchoke, then request the entire four-byte block.
        socket.write_all(&[0, 0, 0, 2, 5, 0, 0, 0, 0, 1, 2])?;
        let mut have = false;
        for _ in 0..8 {
            let mut len = [0; 4];
            socket.read_exact(&mut len)?;
            let size = u32::from_be_bytes(len) as usize;
            ensure!((1..=1024).contains(&size), "Unexpected frame size");
            let mut frame = vec![0; size];
            socket.read_exact(&mut frame)?;
            match frame[0] {
                5 => {
                    assert_ne!(frame[1] & 0x80, 0);
                    have = true;
                }
                1 => {
                    assert!(have);
                    if let Some(path) = edit {
                        fs::write(path, b"edit")?;
                    }
                    socket.write_all(&[0, 0, 0, 13, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 4])?;
                    if edit.is_some() {
                        // No part of the modified block may reach the wire.
                        closed(&mut socket)?;
                        return Ok(socket);
                    }
                }
                6 => anyhow::bail!("Seeder requested a download"),
                7 => {
                    assert_eq!(&frame[1..9], &[0; 8]);
                    assert_eq!(&frame[9..], BYTES);
                    // Keep our existing requester connected. A second
                    // TCP handshake may be accepted for inspection, but with
                    // one peer slot it must never get a protocol response.
                    closed(&mut connect(port, hash, 43)?)?;
                    // A download sharing this launcher's peer cap cannot
                    // open another session until the seeder exits.
                    crate::tests::outbound_waits_for_seeder()?;
                    socket.set_nonblocking(true)?;
                    let pending = socket.peek(&mut [0; 1]);
                    socket.set_nonblocking(false)?;
                    ensure!(
                        pending.is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock),
                        "Active requester disconnected before opt-out"
                    );
                    return Ok(socket);
                }
                _ => {}
            }
        }
        anyhow::bail!("No piece received")
    }

    #[test]
    fn one_inbound_slot_and_opt_out_disconnects_active_requester() -> Result<()> {
        active_requester(false)
    }

    #[test]
    fn same_length_edit_after_unchoke_disconnects_requester_without_sending() -> Result<()> {
        active_requester(true)
    }

    fn active_requester(edit: bool) -> Result<()> {
        let (release, metadata, hash) = fixture(BYTES)?;
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("a.dat"), BYTES)?;
        fs::write(dir.path().join("user.ini"), b"private")?;
        let cancel = AtomicBool::new(false);
        let (tx, rx) = std::sync::mpsc::channel();
        thread::scope(|scope| -> Result<()> {
            let worker = scope.spawn(|| {
                let control = Control {
                    cancel: &cancel,
                    progress: &|_, _| {},
                };
                release.run_seed(
                    dir.path(),
                    Settings {
                        max_torrent_connections: 1,
                        ..Settings::default()
                    },
                    &control,
                    |_| Ok(metadata.clone()),
                    false,
                    move |count, port| tx.send((count, port)).unwrap(),
                )
            });
            let endpoint = rx.recv_timeout(Duration::from_secs(10));
            let result = match endpoint {
                Ok((1, port)) => fetch(
                    port,
                    hash,
                    edit.then(|| dir.path().join("a.dat")).as_deref(),
                )
                .map(|socket| (port, socket)),
                _ => Err(anyhow::anyhow!("No ready layer")),
            };
            if edit && result.is_ok() {
                let start = std::time::Instant::now();
                while !worker.is_finished() && start.elapsed() < Duration::from_secs(4) {
                    thread::sleep(Duration::from_millis(25));
                }
            }
            cancel.store(true, Ordering::Relaxed);
            let outcome = worker.join().unwrap();
            let (port, mut requester) = result?;
            if edit {
                assert!(
                    outcome
                        .unwrap_err()
                        .to_string()
                        .contains("Seeding session interrupted")
                );
            } else {
                outcome?;
                closed(&mut requester)?;
            }
            assert!(TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_err());
            Ok(())
        })?;
        assert_eq!(fs::read_dir(dir.path())?.count(), 2);
        assert_eq!(
            fs::read(dir.path().join("a.dat"))?,
            if edit { b"edit" } else { BYTES }
        );
        assert_eq!(fs::read(dir.path().join("user.ini"))?, b"private");
        Ok(())
    }

    #[test]
    fn no_unverified_layers_or_download_fallback() -> Result<()> {
        let (release, metadata, _) = fixture(b"nope")?;
        let dir = tempfile::tempdir()?;
        let cancel = AtomicBool::new(false);
        let control = Control {
            cancel: &cancel,
            progress: &|_, _| {},
        };
        let ready = std::cell::Cell::new(None);
        let run = || {
            release.run_seed(
                dir.path(),
                Settings::default(),
                &control,
                |_| Ok(metadata.clone()),
                false,
                |count, _| {
                    ready.set(Some(count));
                    if count > 0 {
                        cancel.store(true, Ordering::Relaxed);
                    }
                },
            )
        };
        run()?;
        assert_eq!(ready.take(), Some(0));
        fs::write(dir.path().join("a.dat"), b"edit")?;
        run()?;
        assert_eq!(ready.take(), Some(0));
        fs::write(dir.path().join("a.dat"), BYTES)?;
        // Correct SHA-256 and authenticated torrent, but inconsistent piece.
        assert!(run().is_err());
        assert!(ready.take().is_none());
        assert_eq!(fs::read(dir.path().join("a.dat"))?, BYTES);
        cancel.store(true, Ordering::Relaxed);
        release.seed_public(
            dir.path(),
            Settings::default(),
            &control,
            |_| unreachable!(),
            |_| unreachable!(),
        )?;
        Ok(())
    }

    #[test]
    fn seed_options_and_periodic_announces() -> Result<()> {
        let peer = Id20::new([2; 20]);
        let opts = options(peer, true, 7);
        assert!(
            opts.disable_trackers && !opts.disable_upload && opts.disable_local_service_discovery
        );
        assert!(opts.persistence.is_none() && opts.dht.unwrap().persistence.is_none());
        let listen = opts.listen.unwrap();
        assert!(listen.enable_upnp_port_forwarding);
        let local = options(peer, false, 7).listen.unwrap();
        assert!(local.listen_addr.ip().is_loopback());
        assert!(!local.enable_upnp_port_forwarding);
        assert_eq!(listen.listen_addr.port(), 0);
        assert_eq!(listen.max_pending_incoming_handshake_checks, 7);
        let tracker = Tracker {
            endpoint: ENDPOINT.to_owned(),
            client: reqwest::Client::builder().build()?,
            hash: Id20::new([0xff; 20]),
            port: 55003,
            peer,
        };
        let started = tracker.url(0, Event::Started);
        assert!(started.starts_with("https://tracker.example.org/announce?info_hash=%FF"));
        assert!(started.contains("&port=55003&event=started&uploaded=0&downloaded=0&left=0"));
        assert_eq!(
            tracker.url(123, Event::Update),
            started.replace("&event=started&uploaded=0", "&uploaded=123")
        );
        assert_eq!(
            tracker.url(123, Event::Stopped),
            started.replace("&event=started&uploaded=0", "&event=stopped&uploaded=123")
        );
        assert_eq!(interval(b"d8:intervali900ee")?, Duration::from_secs(900));
        assert_eq!(
            interval(b"d8:intervali90e12:min intervali120ee")?,
            Duration::from_secs(120)
        );
        assert!(interval(b"d14:failure reason3:bad8:intervali90ee").is_err());
        Ok(())
    }
}
