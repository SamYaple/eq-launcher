//! One bounded project-tracker lookup per layer. The engine's built-in
//! tracker client follows redirects and rejects responses without a peers
//! field. Keep both engine tracker switches off, including in public mode.
use crate::active;
use anyhow::{Context, Result, ensure};
use librqbit::{AddTorrentOptions, DhtSessionConfig, SessionOptions, generate_peer_id};
use librqbit_core::hash_id::Id20;
use serde::Deserialize;
use std::{
    fmt::Write,
    net::{Ipv4Addr, SocketAddr},
    sync::atomic::AtomicBool,
    time::Duration,
};

/// A catalog-pinned announce URL must leave the entire query to the tracker client.
/// Match the original bytes so parsers cannot silently normalize a different URL.
pub(super) fn validate_url(value: &str) -> Result<()> {
    let (host, path) = value
        .strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
        .context("Expected an HTTPS tracker with an announce path")?;
    ensure!(
        value.len() <= 2048
            && host.len() <= 253
            && host.rsplit_once('.').is_some_and(|(_, suffix)| {
                suffix.len() >= 2 && suffix.bytes().all(|b| b.is_ascii_lowercase())
            })
            && host.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            })
            && host != "home.arpa"
            && ![
                ".localhost",
                ".local",
                ".internal",
                ".home",
                ".lan",
                ".home.arpa",
                ".invalid"
            ]
            .iter()
            .any(|suffix| host.ends_with(suffix)),
        "Expected a canonical public tracker host"
    );
    ensure!(
        path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
        }),
        "Expected a canonical tracker path without a query or fragment"
    );
    Ok(())
}

const MAX_REPLY: usize = 64 * 1024;
// Same fallback as librqbit with no listener. Compact responses cannot
// identify the requester, so reserve this port in tracker replies only.
const FALLBACK_PORT: u16 = 4240;

#[derive(Deserialize)]
struct Reply<'a> {
    interval: u64,
    // The project tracker omits peers when no other peer is available.
    #[serde(borrow, default)]
    peers: &'a [u8],
    #[serde(rename = "failure reason", borrow)]
    failure: Option<&'a [u8]>,
}

fn parse(bytes: &[u8]) -> Result<Vec<SocketAddr>> {
    ensure!(bytes.len() <= MAX_REPLY, "Oversized tracker response");
    let reply: Reply<'_> = librqbit_bencode::from_bytes(bytes)
        .map_err(|_| anyhow::anyhow!("Invalid tracker response"))?;
    ensure!(
        reply.failure.is_none() && reply.interval > 0,
        "Tracker refused the request"
    );
    let (entries, extra) = reply.peers.as_chunks::<6>();
    ensure!(extra.is_empty(), "Incomplete compact peer address");
    Ok(entries
        .iter()
        .filter_map(|&[a, b, c, d, hi, lo]| {
            let ip = Ipv4Addr::new(a, b, c, d);
            let port = u16::from_be_bytes([hi, lo]);
            // Only the caller can explicitly add loopback or LAN addresses.
            if port == 0
                || port == FALLBACK_PORT
                || ip.is_unspecified()
                || ip.is_broadcast()
                || ip.is_multicast()
                || ip.is_loopback()
                || ip.is_private()
                || ip.is_link_local()
            {
                return None;
            }
            Some(SocketAddr::from((ip, port)))
        })
        .take(1000)
        .collect())
}

#[derive(Clone, Copy)]
enum Event {
    Started,
    Stopped,
}

fn announce_url(tracker: &str, hash: Id20, peer: Id20, left: u64, event: Event) -> String {
    fn encoded(id: Id20) -> String {
        let mut s = String::with_capacity(60);
        for b in id.0 {
            write!(s, "%{b:02X}").expect("writing to a String");
        }
        s
    }
    let (event, wanted) = match event {
        Event::Started => ("started", 100),
        Event::Stopped => ("stopped", 0),
    };
    format!(
        "{tracker}?info_hash={}&peer_id={}&port={FALLBACK_PORT}&event={event}&uploaded=0&downloaded=0&left={left}&compact=1&numwant={wanted}",
        encoded(hash),
        encoded(peer)
    )
}

async fn lookup(tracker: &str, hash: Id20, peer: Id20, left: u64) -> Result<Vec<SocketAddr>> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .user_agent("eq-launcher/1")
        .build()?;
    let mut response = client
        .get(announce_url(tracker, hash, peer, left, Event::Started))
        .send()
        .await?;
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "Tracker unavailable"
    );
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= MAX_REPLY - body.len(),
            "Oversized tracker response"
        );
        body.extend_from_slice(&chunk);
    }
    // We are not listening. Remove the temporary tracker entry as soon as
    // discovery completes. A failed stop must not discard usable peers.
    let peers = parse(&body);
    let _ = client
        .get(announce_url(tracker, hash, peer, left, Event::Stopped))
        .timeout(Duration::from_secs(1))
        .send()
        .await;
    peers
}

fn configure(opts: &mut SessionOptions) -> Id20 {
    let peer = generate_peer_id(b"-EQ0001-");
    opts.peer_id = Some(peer);
    opts.dht = Some(DhtSessionConfig {
        persistence: None,
        ..Default::default()
    });
    peer
}

pub(super) async fn discover(
    opts: &mut SessionOptions,
    add: &mut AddTorrentOptions,
    tracker: &str,
    hash: Id20,
    left: u64,
    cancel: &AtomicBool,
) -> Result<()> {
    active(cancel)?;
    let peer = configure(opts);
    let mut query = std::pin::pin!(lookup(tracker, hash, peer, left));
    // A missing or inaccessible tracker must not block DHT or supplied peers.
    // Discard raw request errors because they can contain the announce URL.
    let peers = loop {
        active(cancel)?;
        if let Ok(result) = tokio::time::timeout(Duration::from_millis(100), &mut query).await {
            break result.unwrap_or_default();
        }
    };
    active(cancel)?;
    let initial = add
        .initial_peers
        .as_mut()
        .context("Missing initial peers")?;
    for addr in peers {
        if initial.len() == 1000 {
            break;
        }
        if !initial.contains(&addr) {
            initial.push(addr);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracker_rejects_ambiguous_hosts_and_announce_parameters() {
        for invalid in [
            "http://tracker.example.org/a",
            "https://127.0.0.1/a",
            "https://[::1]/a",
            "https://example.org:443/a",
            "https://user@example.org/a",
            "https://host.local/a",
            "https://localhost/a",
            "https://host.home.arpa/a",
            "https://.example.org/a",
            "https://example.org./a",
            "https://-bad.example.org/a",
            "https://a..org/a",
            "https://EXAMPLE.org/a",
            "https://example.org",
            "https://example.org/",
            "https://example.org//a",
            "https://example.org/a/",
            "https://example.org/a/../x",
            "https://example.org/%2e/x",
            "https://example.org/a?passkey=x",
            "https://example.org/a#b",
            "https://example.org/a\nb",
            "https://example.org/a\\b",
        ] {
            assert!(validate_url(invalid).is_err(), "{invalid:?}");
        }
        assert!(validate_url(&format!("https://example.org/{}", "x".repeat(2048))).is_err());
        assert!(validate_url(&format!("https://{}.org/a", "x".repeat(64))).is_err());
    }

    #[test]
    fn empty_and_compact_announce_replies() -> Result<()> {
        assert!(parse(b"d8:intervali60ee")?.is_empty());
        assert!(parse(b"d8:intervali60e5:peers0:e")?.is_empty());
        assert_eq!(
            parse(b"d8:intervali60e5:peers12:\xcb\x00\x71\x01\x1a\xe1\x7f\x00\x00\x01\x1a\xe1e")?,
            [SocketAddr::from(([203, 0, 113, 1], 6881))]
        );
        assert!(parse(b"d8:intervali60e5:peers3:abce").is_err());
        assert!(parse(b"d8:intervali60e14:failure reason3:bade").is_err());
        assert!(parse(&vec![0; MAX_REPLY + 1]).is_err());
        Ok(())
    }

    #[test]
    fn reserves_fallback_only_in_tracker_replies() -> Result<()> {
        let peer = SocketAddr::from(([203, 0, 113, 1], 4240));
        let other = SocketAddr::from(([203, 0, 113, 1], 4241));
        let data = b"d8:intervali60e5:peers12:\xcb\x00\x71\x01\x10\x90\xcb\x00\x71\x01\x10\x91e";
        assert_eq!(parse(data)?, [other]);
        crate::check_sources(&[peer], crate::Visibility::Public)?;
        Ok(())
    }

    #[test]
    fn selected_tracker_and_nonpersistent_discovery_without_file_uploads() -> Result<()> {
        let mut opts = crate::options(crate::Limits {
            max_connections: 2,
            max_download_mb_per_sec: 60,
        })?;
        let peer = configure(&mut opts);
        assert!(
            opts.disable_upload && opts.disable_trackers && opts.disable_local_service_discovery
        );
        assert!(opts.listen.is_none() && opts.persistence.is_none());
        assert!(opts.dht.unwrap().persistence.is_none());
        assert_eq!(opts.peer_id, Some(peer));
        let hash = Id20::new([0xff; 20]);
        let tracker = "https://tracker.example.org/announce";
        let url = announce_url(tracker, hash, peer, 123, Event::Started);
        assert!(url.starts_with("https://tracker.example.org/announce?info_hash=%FF%FF"));
        assert!(
            url.contains("&port=4240&event=started&uploaded=0&downloaded=0&left=123&compact=1")
        );
        assert_eq!(
            announce_url(tracker, hash, peer, 123, Event::Stopped),
            url.replace("event=started", "event=stopped")
                .replace("numwant=100", "numwant=0")
        );
        Ok(())
    }
}
