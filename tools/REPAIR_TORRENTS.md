# Private repair layers

Build and check offline with Python 3.10 or newer. Use a trusted, idle local
tree containing only approved assets you have permission to distribute.
Keep release metadata, pins and seed data outside Git.

## Build an immutable release

Start with the synthetic donor in `manifests/README.md`. For this example,
place the donor files under `/seed/eq-repair/`. Each demo file contains
its own relative ASCII path with forward slashes and no newline.

```sh
python -B tools/build_repair_torrent.py --manifest manifests/demo.json \
  --source /seed/eq-repair --layers tools/demo-repair-layers.json \
  --output /private/release-1
```

Each layer has a stable lowercase ID, an independent version string and an
explicit list of exact manifest paths. IDs may contain digits, hyphens and
underscores and must start with a letter or digit. A path belongs to one
layer. Resolve conflicting owners in the release manifest first. The builder
checks each selected file's size and SHA-256. Omit personal files and settings.
The tool checks paths and hashes, but cannot classify arbitrary file contents.

Use a fresh output directory each time. Bump only changed layer versions.
Each `<id>.torrent` contains only that layer's files. The name inside each
torrent stays `eq-repair`. Independent layers retain identical torrent bytes
and infohashes across global revision changes. The private v1 torrents have
256 KiB pieces and no web seeds. Offline builds omit trackers by default.

The synthetic example covers base, Luclin, Brewall's, Good's, DuxaUI,
Rustle/4K, EQ Classic HD and Highres 4X HD. Only the alternate graphics
tree goes into each pack. Keep stock originals and backups separate.

For project builds append `--tracker` to **both** build and verify commands.
It writes the single HTTPS announce URL `https://tracker.p99loginproxy.net/announce`
outside the info dictionary. Switching modes preserves each swarm's infohash
but changes torrent hashes and the catalog pin. Verify the endpoint before
distribution. The generator and verifier make no network calls. The embedded
experiment recognizes this URL while keeping tracker requests disabled.

`catalog.json` records each version, filename, SHA-256, v1 infohash and full
manifest entries. Keep the printed catalog SHA-256 in a separate trusted
channel. The adjacent checksum file is convenient for checking a local copy.
The legacy `--allowlist` option builds one flat torrent without a catalog.

## Check a seed box

Use the exact root layout below. Keep metadata outside the seed directory.

```text
/seed/eq-repair/core.dat
/seed/eq-repair/maps/demo.txt
/seed/eq-repair/uifiles/demo-rustle-4k/demo.xml
/private/release-1/catalog.json
/private/release-1/base.torrent
/private/release-1/brewalls.torrent
```

With the client stopped, run the following using the independently trusted
catalog pin. Supply the full 64 hex characters.

```sh
python -B tools/build_repair_torrent.py --verify /private/release-1 \
  --pin "$TRUSTED_CATALOG_SHA256" --source /seed/eq-repair
```

This read-only check recomputes the listed file hashes and pieces, compares
the catalog and verifies every torrent. It ignores unlisted files. Stop if
any check fails. A successful check starts no client and publishes nothing.

For a manual client check, load the verified torrents paused. Use the same
save directory `/seed` for all and preserve the torrent's `eq-repair` root.
Confirm the resulting paths match the files above and force a local recheck.
Each layer must reach 100% before enabling any seeding. Peer provisioning and
the decision to start uploads remain separate manual steps.
