# Signed launcher data

The separate [stable directory](https://github.com/eq-p99-tools/eq-launcher-data/tree/main/stable)
contains metadata only. The launcher pins its HTTPS location, Ed25519
public keys and minimum version in [trust/data.rs](../crates/eq-install/src/trust/data.rs).
A data release cannot authorize MA Client updates.

## Pause and restore download options

The launcher checks three independent signed lists at startup and when
the player chooses **More → Refresh downloads** on Play.

| Control | File in eq-launcher-data | Field to set to false |
| --- | --- | --- |
| MA Client and MA Client options | `ma-client/ma-client-index.json` | `enabled` |
| P99 Login Proxy | `resources/index.json` | `proxy.enabled` |
| Proxy for one system | `resources/index.json` | `proxy.windows.enabled`, `proxy.linux.enabled` or `proxy.macos.enabled` |
| Internet Archive | `resources/index.json` | `archive.enabled` |
| P99 Files for setup and updates | `stable/manifest.json` | `p99.enabled` |

Each flag is an optional JSON boolean that defaults to true. Retain valid
fields and checksums when pausing an entry. To restore it, remove the flag
or set it to true. Omitting the entire `p99`, `archive`, `proxy` or platform
entry also disables that option. For MA, omit the corresponding target from
`assets` or publish an empty list. Keep the MA release and index fields.
Turning off P99 ZIP delivery leaves the separate repair inventory intact.

For every change, including reactivation, advance that list's index version
and use the corresponding signing key. For P99 Files, regenerate the stable
index over the changed manifest before signing. Publish the changed data,
index and signature together. See [MA releases](MA_CLIENT_RELEASES.md) for
the separate client procedure. Deleting an index or its signature is not a
withdrawal. A network outage can leave an unexpired verified copy in use.

## Changing the tracker

Set the top-level `tracker` in `stable/manifest.json` to a single HTTPS
URL such as `https://tracker.example.org/announce`. Use a lowercase DNS
hostname and a path without credentials, a port, query parameters or a
fragment. Omit the field to use each verified torrent's `announce` URL.
An invalid value rejects the release. Private sessions never announce.

Advance the stable index version and sign the updated manifest through the
index. This redirects public launcher repairs and seeding without changing
the catalog, descriptors or infohashes. External clients still use the
address in their torrents. If they need the new address, update their
tracker settings or [rebuild the descriptors](REPAIR_TORRENTS.md) with
`--tracker` and sign the resulting catalog. Changing only `announce`
changes the descriptor SHA-256 but leaves the infohash intact.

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
