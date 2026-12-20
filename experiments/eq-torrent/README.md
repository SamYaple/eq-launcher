# Torrent metadata checks and private repair experiment

This standalone Rust crate tests a download-only path with synthetic peers on
127.0.0.1. It cannot join a public swarm. Tests use disposable directories and
a small independent TCP peer. They exercise selection across shared pieces,
an unsolicited piece request, a peer-exchange referral, cancellation, a live
one-connection cap, configuration limits and invalid input. No game data or
credentials are necessary.

The end-to-end test also invokes the offline release builder. Install Python
3 and set `PYTHON` to its executable if it is missing from PATH. From the
launcher checkout, after fetching the locked crates once

```powershell
$env:CARGO_TARGET_DIR = Join-Path (Get-Location) 'target/torrent-engine'
Set-Location experiments/eq-torrent
cargo test --locked --offline
cargo clippy --locked --offline --all-targets -- -D warnings
cargo fmt --check
```

## Check a candidate without networking

From this directory run
`cargo run --locked --offline --example check_catalog -- RELEASE_DIR EXPECTED_PIN`
using a local metadata directory and a separately trusted catalog SHA-256.
This checks the entire catalog and the ordered file paths, lengths, SHA-256
metainfo pin, infohash and file count for every layer. Use the Python
publisher's separate seed check to hash the actual payload files.
The default accepts only private torrents (`private=1`) with the project
tracker or no tracker. To verify a public release, explicitly choose

```
cargo run --locked --offline --example check_catalog -- --public RELEASE_DIR EXPECTED_PIN
```

Every public layer must omit the `private` key and specify exactly
`https://tracker.p99loginproxy.net/announce`. The checker rejects mixed
catalogs, `private=0`, extra discovery fields, alternate URLs and
noncanonical bencoding. Changing visibility changes the infohash and requires
a newly trusted catalog pin. Neither verification mode contacts a tracker.

In Rust, use `Release::verify_public_files` for public catalogs and
`Release::verify_files` for private ones. Only the latter format is
eligible for loopback transfers. Public metadata cannot enter the prototype
engine because private mode is what suppresses peer exchange.

## Integration contract

Use `layers::Release::authenticate` with a trusted external SHA-256 pin for
the complete catalog, then pass `release.catalog().available()` to
`eq_install::repair::torrent::preview`. After approval call `release.prepare`
on a worker with the plan, transfer settings, control and a callback returning
borrowed local metainfo and fixed loopback peers for each requested layer.
All sources must stay in memory until the call returns. The worker checks
every selected torrent before connecting, downloads serially to one private
stage, then checks file hashes with the normal donor preview. Progress reports
aggregate selected bytes. Wait for success even after reaching 100%.

Keep the returned `Verified` alive through `repair::apply(verified.plan(), ...)`.
The worker never applies on its own. Dropping the result discards the stage.
Get a new preview after failure or cancellation because the staging parent
may now exist. Keep the private tree free of concurrent modifications.

## Single-layer transport

- Call `download` on a synchronous worker, once per layer, with a new, empty,
  trusted, private staging folder on each call. Do not point it at a game
  directory. Keep the tree free from concurrent edits. Never publish partial
  output. Discard the staging tree on error or cancellation.
- First verify an independently trusted SHA-256 pin for the entire metainfo
  and check repair eligibility against the manifest. Pass exact relative
  paths with slash separators and sizes for the missing subset only. Validate
  all staged content against the manifest SHA-256 values before asking the
  normal no-clobber repair process to add files.
- Use private v1 multifile metadata named `eq-repair` with no tracker or only
  the project tracker. Exclude links, web seeds and padding.
  Limit metadata to 16 MiB, 100,000 entries, 32 path
  components, 4096 ASCII path bytes and power-of-two pieces from 16 KiB to
  4 MiB. The release tool produces 256 KiB pieces.
- Progress is in selected bytes. Disk usage is the selected files plus the
  ordinary allocation and directory overhead. Unselected bytes within a
  shared piece stay in memory. Scratch for these incomplete pieces is capped
  at 64 MiB and recycled after verification. This bound excludes engine and
  network buffers. Transfer size includes whole overlapping pieces and retries.
- Limits apply to a single active torrent. Choose 1–1000 concurrent peers and
  0–4294 decimal MB/s. Zero rate means unlimited. The token bucket paces piece
  requests in bytes per second and allows bursts. Larger values cannot fit
  librqbit's u32 and are rejected. An idle download with no verified progress
  times out after 45 seconds.
- [librqbit 9.1.0](https://docs.rs/crate/librqbit/9.1.0) is Apache-2.0.
  Keep its `disable-upload` feature and runtime flag enabled together.
  Both tracker flags, DHT, local discovery and the inbound peer listener are
  disabled. Private metadata suppresses incoming and outgoing peer exchange
  and metadata serving. BitTorrent handshake and control frames are still
  exchanged. The dependency binds an idle UDP tracker-response socket on an
  ephemeral port even when no trackers are configured.

For workspace integration, move this crate into the workspace, remove the
standalone `[workspace]`, local profile and separate lockfile, add its path
to workspace members and the consuming crate's dependencies, then refresh
the workspace lockfile. Keep `librqbit-core` pinned with `librqbit` for the
storage callback. Review the larger dependency graph, including AWS-LC via
the engine's TLS and piece-hash features, before shipping.
