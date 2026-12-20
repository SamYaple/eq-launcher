use super::*;

fn request(peer: &mut TcpStream) -> Result<Vec<u8>> {
    loop {
        let frame = message(peer)?;
        if frame.first() == Some(&6) {
            return Ok(frame);
        }
    }
}

// Use the same private peer, session options and staging backend as download.
// This tests the engine's in-memory pause, not a durable launcher checkpoint.
#[test]
fn pause_resume_rejects_requests_and_restart_finishes_without_uploads() -> Result<()> {
    const CHILD_PORT: &str = "EQ_TORRENT_LOOPBACK_RESTART_TEST_PORT";
    let (torrent, data) = fixture();
    let files = [(TARGET, PIECE as u64)];
    if let Ok(port) = std::env::var(CHILD_PORT) {
        // This is the restarted test executable. It only receives the
        // loopback port. Neither staged bytes nor a session are inherited.
        let fresh = tempfile::tempdir()?;
        download(
            &torrent,
            &files,
            &[SocketAddr::from((
                Ipv4Addr::LOCALHOST,
                port.parse::<u16>()?,
            ))],
            &fresh.path().canonicalize()?,
            LIMITS,
            &AtomicBool::new(false),
            &|_, _| {},
        )?;
        assert_eq!(
            fs::read(fresh.path().join(TARGET))?,
            data[PIECE + 5..2 * PIECE + 5]
        );
        thread::sleep(Duration::from_millis(150));
        return Ok(());
    }
    let selection = select(&torrent, &files)?;
    let hash = selection.infohash.0;
    let (listener, addr) = local_seed()?;
    let interrupted = tempfile::tempdir()?;
    let path = interrupted.path().join(TARGET);
    fs::create_dir_all(path.parent().unwrap())?;
    File::create_new(&path)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let opts = options(LIMITS)?;
        let storage =
            storage::Selected::new(HashMap::from([(1, path)]), opts.ratelimits.download_bps)?;
        let session = Session::new_with_opts(interrupted.path().to_owned(), opts).await?;
        let add = AddTorrentOptions {
            only_files: Some(vec![1]),
            initial_peers: Some(vec![addr]),
            disable_trackers: true,
            storage_factory: Some(storage.boxed()),
            ..Default::default()
        };
        let handle = session
            .add_torrent(AddTorrent::from_bytes(torrent.clone()), Some(add))
            .await?
            .into_handle()
            .context("No handle")?;
        let mut first = accept(&listener)?;
        exchange(&mut first, hash, None)?;
        let verified = request(&mut first)?;
        send_piece(&mut first, &verified, &data)?;
        let start = Instant::now();
        while handle.stats().file_progress.get(1).copied().unwrap_or(0) == 0 {
            ensure!(
                start.elapsed() < Duration::from_secs(5),
                "Piece never verified"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        session.pause(&handle).await?;
        drained(&mut first)?;
        assert!(handle.is_paused());
        assert_eq!(handle.stats().uploaded_bytes, 0);

        session.unpause(&handle).await?;
        let mut resumed = accept(&listener)?;
        exchange(&mut resumed, hash, None)?;
        let remaining = request(&mut resumed)?;
        assert_ne!(
            remaining[1..5],
            verified[1..5],
            "Asked again for a verified piece"
        );
        resumed.write_all(&[0, 0, 0, 1, 2, 0, 0, 0, 13])?;
        resumed.write_all(&verified)?;
        drained(&mut resumed)?;
        assert_eq!(handle.stats().uploaded_bytes, 0);
        session.stop().await;
        Ok::<_, anyhow::Error>(())
    })?;
    drop(runtime);
    interrupted.close()?;

    // A new job gets no trusted bytes from the interrupted session. Verify
    // both pieces are fetched and drain the wire after completion and idle.
    thread::scope(|scope| -> Result<()> {
        let transfer = scope.spawn(|| {
            std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", "tests::lifecycle::pause_resume_rejects_requests_and_restart_finishes_without_uploads"])
                .env(CHILD_PORT, addr.port().to_string())
                .output()
        });
        let mut restarted = accept(&listener)?;
        exchange(&mut restarted, hash, None)?;
        let mut pieces = HashSet::new();
        while pieces.len() < 2 {
            let frame = request(&mut restarted)?;
            pieces.insert(send_piece(&mut restarted, &frame, &data)?);
        }
        drained(&mut restarted)?;
        let child = transfer.join().unwrap()?;
        ensure!(
            child.status.success(),
            "Restart failed: {}",
            String::from_utf8_lossy(&child.stdout)
        );
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        Ok(())
    })
}

#[test]
fn stalled_peer_times_out_without_payload_or_success() -> Result<()> {
    let (torrent, _) = fixture();
    let mut selection = select(&torrent, &[(TARGET, PIECE as u64)])?;
    let hash = selection.infohash.0;
    assert_eq!(selection.stall_timeout, Duration::from_secs(45));
    selection.stall_timeout = Duration::from_millis(900);
    let (listener, peer) = local_seed()?;
    let temp = tempfile::tempdir()?;
    let stage = temp.path().canonicalize()?;
    thread::scope(|scope| -> Result<()> {
        let worker = scope.spawn(|| {
            receive(
                &torrent,
                selection,
                &[peer],
                &stage,
                LIMITS,
                &AtomicBool::new(false),
                &|done, _| assert_eq!(done, 0),
            )
        });
        let mut socket = accept(&listener)?;
        exchange(&mut socket, hash, None)?;
        request(&mut socket)?;
        let err = worker.join().unwrap().unwrap_err();
        assert!(err.to_string().contains("No verified progress"), "{err:#}");
        drained(&mut socket)
    })
}

#[test]
fn corrupt_block_then_disconnect_cannot_complete_or_report_progress() -> Result<()> {
    let (torrent, mut data) = fixture();
    // Break every possible response, including both boundary pieces.
    data.fill(0x80);
    let mut selection = select(&torrent, &[(TARGET, PIECE as u64)])?;
    let hash = selection.infohash.0;
    selection.stall_timeout = Duration::from_millis(1500);
    let (listener, peer) = local_seed()?;
    let temp = tempfile::tempdir()?;
    let stage = temp.path().canonicalize()?;
    thread::scope(|scope| -> Result<()> {
        let worker = scope.spawn(|| {
            receive(
                &torrent,
                selection,
                &[peer],
                &stage,
                LIMITS,
                &AtomicBool::new(false),
                &|done, _| assert_eq!(done, 0),
            )
        });
        let mut socket = accept(&listener)?;
        exchange(&mut socket, hash, None)?;
        let frame = request(&mut socket)?;
        send_piece(&mut socket, &frame, &data)?;
        socket.shutdown(std::net::Shutdown::Write)?;
        let err = worker.join().unwrap().unwrap_err();
        assert!(err.to_string().contains("No verified progress"), "{err:#}");
        drained(&mut socket)
    })
}
