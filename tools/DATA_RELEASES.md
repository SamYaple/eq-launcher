# Signed launcher data

The separate [stable directory](https://github.com/eq-p99-tools/eq-launcher-data/tree/main/stable)
contains metadata only. The launcher pins its HTTPS location, Ed25519
public keys and minimum version in [trust/data.rs](../crates/eq-install/src/trust/data.rs).
A data release cannot authorize MA Client updates.

## Verify stable version 2

Run from the launcher checkout with a sibling `eq-launcher-data` checkout
and the locked Cargo dependencies already available. Compare the public key
and version floor to the reviewed launcher source before using these commands.

```sh
cargo run --locked --offline -p eq-install --example data_release -- verify ../eq-launcher-data/stable data-2026-12 5d75553e7a697dea26818eab8b9628f1ee9c153b705df662a0adc64ff55187f5 2
cargo run --locked --offline -p eq-torrent --example check_catalog -- --public ../eq-launcher-data/stable 6325d86595e50ffb76446a23349b0898f43daed569855f12cc061ee5c0167c92
```

The first command verifies the signature, validity interval, manifest,
catalog and complete set of torrent descriptors. Its final argument is a
minimum. Check the reported version and use the authenticated catalog SHA-256
it prints for the second command. The example digest above is for version 2.
The second command checks public discovery settings, infohashes and file
membership. Neither command connects to a tracker or downloads files.
[Seed verification](REPAIR_TORRENTS.md) separately checks payloads.

## Prepare the next release

1. Start a fresh directory with only `manifest.json`, `catalog.json` and
   exactly the listed `<layer-id>.torrent` files. Leave the old index and
   signature behind. The optional `catalog.json.sha256` must match if present.
2. Edit the relevant component's `publisher` in `manifest.json` for a pack
   source, or edit the top-level `p99` for the server ZIP. See the
   [schema](../fixtures/README.md). Check URL, size, SHA-256 and extraction
   paths. Keep private keys, game content, fixtures and user data out.
3. When installed bytes or membership change, update the manifest entries and
   [rebuild affected layers](REPAIR_TORRENTS.md). Each catalog file must match
   its manifest component, path, kind, size and hash. A link-only change
   leaves the torrents alone.
4. Use a higher stable version for every change, renewal or rollback.
   Choose UTC Unix seconds with a lifetime of at most 31 days. Substitute the
   new directory, known key ID, version and times below.

```text
cargo run --locked --offline -p eq-install --example data_release -- prepare DIR KEY_ID VERSION ISSUED_AT EXPIRES_AT
cargo run --locked --offline -p eq-torrent --example check_catalog -- --public DIR CATALOG_SHA256
```

Use the digest printed by `prepare`. Have the authorized offline signer sign
the exact new `index.json`, including the final LF. Save the 64 raw Ed25519
bytes as `index.sig`. Any change invalidates the corresponding signature
or hash. Recheck the final tree with both verification commands, using the
new minimum, key and digest. Publish the full verified `stable/` directory in
one commit on the data repository's `main` branch. Preserve all bytes across
checkouts. Ordinary data updates require no launcher build.

## Renewal and rotation

Version 2 expires **2027-01-19 08:58:14 UTC**. Aim to publish a higher signed
index by **2027-01-12**. Repeat the check a week before each expiry. Expired
caches and bundled snapshots cannot extend that deadline. Reusing an index
version requires byte-identical signed content.

To rotate keys, ship the replacement public key alongside the current one
before signing a higher version with it. Retire the old key in a subsequent
launcher build. For compromise, revoke it immediately in a trusted build
and raise the minimum above withdrawn releases. Renewal alone does not
require a key change.

## Optional offline startup

For a build with a reviewed first-use snapshot, verify the data checkout
first. Set the absolute input path for this build only.

```sh
EQ_LAUNCHER_DATA_DIR="$(cd ../eq-launcher-data/stable && pwd)" cargo build --locked --offline --release -p eq-launcher
```

The [build script](../crates/eq-install/build.rs) reads only `index.json`,
`index.sig`, `manifest.json` and `catalog.json`. Unset the variable to build
without a snapshot. Refresh tries HTTPS first. After failure it can use a
valid cache or, if the cache is absent, verify and cache the snapshot under
the same policy. Torrent descriptors still come from HTTPS.

Run the synthetic publisher tests with
`cargo test --locked --offline -p eq-install --example data_release`.
