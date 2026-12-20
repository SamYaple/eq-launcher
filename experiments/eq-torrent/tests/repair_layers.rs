//! Exercise the release tool and the launcher libraries together, using only
//! the synthetic demo manifest. Set PYTHON if Python 3 is absent from PATH.
use anyhow::{Context, Result, ensure};
use eq_install::{
    Control, State, hash_file, manifest,
    repair::{self, torrent},
    scan,
};
use eq_torrent::{Limits, download};
use std::{
    fs,
    io::{ErrorKind, Read, Write},
    net::{Ipv4Addr, TcpListener},
    path::Path,
    process::Command,
    sync::atomic::AtomicBool,
    thread,
    time::{Duration, Instant},
};

// A single-block seed. Check that the client asks for this specific layer
// and the whole shared piece, even when only one file needs repair.
fn serve(listener: TcpListener, infohash: &str, piece: &[u8]) -> Result<()> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(e.into()),
        }
    };
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut hs = [0; 68];
    socket.read_exact(&mut hs)?;
    assert_eq!(&hs[..20], b"\x13BitTorrent protocol");
    assert_eq!(infohash.len(), 40);
    for (byte, pair) in hs[28..48]
        .iter()
        .zip(infohash.as_bytes().as_chunks::<2>().0)
    {
        assert_eq!(*byte, u8::from_str_radix(std::str::from_utf8(pair)?, 16)?);
    }
    hs[20..28].fill(0);
    hs[48..].fill(77);
    socket.write_all(&hs)?;
    socket.write_all(&[0, 0, 0, 2, 5, 0x80, 0, 0, 0, 1, 1])?; // bitfield, unchoke
    loop {
        let mut len = [0; 4];
        socket.read_exact(&mut len)?;
        let n = u32::from_be_bytes(len) as usize;
        ensure!(n <= 1024, "oversized control message");
        let mut message = vec![0; n];
        socket.read_exact(&mut message)?;
        ensure!(
            !matches!(message.first(), Some(4 | 5 | 7)),
            "client offered data"
        );
        if message.first() == Some(&6) {
            assert_eq!(message.len(), 13);
            assert_eq!(message[1..9], [0; 8]);
            assert_eq!(message[9..], (piece.len() as u32).to_be_bytes());
            let mut frame = ((piece.len() + 9) as u32).to_be_bytes().to_vec();
            frame.push(7);
            frame.extend_from_slice(&message[1..9]);
            frame.extend_from_slice(piece);
            socket.write_all(&frame)?;
            return Ok(());
        }
    }
}

#[test]
fn two_layers_from_release_to_verified_install() -> Result<()> {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let manifest = repo.join("manifests/demo.json");
    let selected = manifest::resolve(&fs::read(&manifest)?, "classic", &["luclin".into()])?;
    let temp = tempfile::tempdir()?;
    let seed = temp.path().join("eq-repair");
    let layers = temp.path().join("layers.json");
    let release = temp.path().join("release");
    fs::create_dir(&seed)?;
    for file in &selected.files {
        fs::write(seed.join(&file.path), &file.path)?;
    }
    fs::write(
        &layers,
        br#"{"schema":1,"layers":[
        {"id":"base","version":"1","files":["core.dat","classic.dat"]},
        {"id":"luclin","version":"2","files":["shared.dat","luclin.dat"]}
    ]}"#,
    )?;
    let python = std::env::var_os("PYTHON")
        .unwrap_or_else(|| (if cfg!(windows) { "python" } else { "python3" }).into());
    let output = Command::new(python)
        .current_dir(temp.path())
        .args(["-I", "-B"])
        .arg(repo.join("tools/build_repair_torrent.py"))
        .arg("--manifest")
        .arg(&manifest)
        .arg("--source")
        .arg(&seed)
        .arg("--layers")
        .arg(&layers)
        .arg("--output")
        .arg(&release)
        .output()
        .context("Running the offline release generator requires Python 3")?;
    ensure!(
        output.status.success(),
        "generator failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cancel = AtomicBool::new(false);
    let control = Control {
        cancel: &cancel,
        progress: &|_, _| {},
    };
    // For this fixture the local generator is the trusted publisher.
    let pin = std::str::from_utf8(&output.stdout)?.trim();
    let index = release.join("catalog.json");
    assert_eq!(hash_file(&index, &control)?, pin);
    let catalog = torrent::catalog::parse(&fs::read(&index)?)?;

    let target = temp.path().join("target");
    let scratch = temp.path().join("scratch");
    fs::create_dir(&target)?;
    fs::write(target.join("core.dat"), "core.dat")?;
    fs::write(target.join("note.ini"), "custom")?;
    let plan = torrent::preview(
        &target,
        &scratch,
        &selected,
        catalog.available(),
        &control,
        None,
    )?;
    assert!(plan.unresolved().is_empty());
    assert_eq!(plan.space_error(), None);
    assert_eq!(plan.bytes(), 31);
    assert!(!scratch.exists());
    let groups = catalog.group(plan.additions())?;
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].layer.id(), "base");
    assert_eq!(groups[0].requests(), [("classic.dat", 11)]);
    assert_eq!(groups[1].layer.id(), "luclin");
    assert_eq!(
        groups[1].requests(),
        [("luclin.dat", 10), ("shared.dat", 10)]
    );

    let stage = plan.create_stage()?;
    let pieces: [&[u8]; 2] = [b"classic.datcore.dat", b"luclin.datshared.dat"];
    for (group, piece) in groups.iter().zip(pieces) {
        let meta = fs::read(release.join(group.layer.torrent()))?;
        group.layer.verify(&meta)?;
        let layer = tempfile::tempdir_in(stage.path())?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let peer = listener.local_addr()?;
        let hash = group.layer.infohash();
        thread::scope(|scope| -> Result<()> {
            let server = scope.spawn(move || serve(listener, hash, piece));
            download(
                &meta,
                &group.requests(),
                &[peer],
                layer.path(),
                Limits {
                    max_connections: 1,
                    max_download_mb_per_sec: 60,
                },
                &cancel,
                &|_, _| {},
            )?;
            server.join().unwrap()
        })?;
        assert!(!layer.path().join("core.dat").exists());
        for (name, _) in group.requests() {
            let file = tempfile::TempPath::try_from_path(layer.path().join(name))?;
            file.persist_noclobber(stage.path().join(name))?;
            assert!(!target.join(name).exists());
        }
        layer.close()?;
        if group.layer.id() == "base" {
            assert!(torrent::staged(&plan, stage.path(), &control).is_err());
        }
    }

    let verified = torrent::staged(&plan, stage.path(), &control)?;
    assert_eq!(verified.additions(), plan.additions());
    assert_eq!(repair::apply(&verified, &control)?, 3);
    let report = scan::inspect(&target, &selected, &control)?;
    assert_eq!(
        report
            .findings
            .iter()
            .filter(|f| f.state == State::Verified)
            .count(),
        4
    );
    assert_eq!(fs::read(target.join("note.ini"))?, b"custom");
    let repeat = torrent::preview(
        &target,
        &scratch,
        &selected,
        catalog.available(),
        &control,
        None,
    )?;
    assert!(repeat.additions().is_empty());
    Ok(())
}
