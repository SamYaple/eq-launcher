# MA Client releases

The launcher and client are independently versioned. The launch contract
for the first stable channel is an interactive Windows x64 MA Client using
`--eq-dir` and the P99 profile. Offline mode remains explicit. Do not infer
Quarm, RoF2 or other server compatibility from a filename. Schema 1 has no
negotiation for a different launch contract. A breaking CLI, platform or
profile change requires a launcher change before inclusion in stable.

## Current build

The [client updater](../crates/eq-install/src/ma_update.rs) pins Windows x64
v0.1.0 for explicit installation. It requires the x64 Visual C++ runtime.
Choose **MA Client**, **Check available download**, then **Review version
0.1.0**. Confirm the install and use **Launch EQ** separately. On Linux,
use **Choose a local executable**. Local executables stay outside updates.

The client signing key list is empty, so signed startup updates are disabled.
The [stable data channel](https://github.com/eq-p99-tools/eq-launcher-data/tree/main/stable)
has separate keys and cannot authorize MA Client binaries.

## Assets

Use the reviewed source commit on main, the matching Cargo version and tag
`vX.Y.Z` from the client repository. The [launcher draft checks](../.github/RELEASE.md)
cover launcher binaries only.
The publisher must validate the reviewed commit, hosted run, provenance,
and exact bytes before promotion. In the eq-p99-tools/eq-client repository
the raw asset names for release X.Y.Z are

* `eq-client-vX.Y.Z-x86_64-pc-windows-msvc.exe`
* `eq-client-vX.Y.Z-x86_64-unknown-linux-gnu` only when separately validated

A missing platform is unavailable. There is no installer, archive or
cross-target fallback. Verify the source SHA, filename, target, byte count
and SHA-256 independently before embedding a bootstrap pin. An unsigned
bootstrap is for explicit installation only. Neither a sibling checksum
file nor the release API authorizes an automatic install.

## Stable index for signed client updates

Attach `ma-client-index.json` and `ma-client-index.sig` to the latest GitHub
release. The signature is 64 raw Ed25519 bytes over the exact JSON bytes,
including any final newline. Pin public keys in the launcher separately.
Do not ship private keys. The signed document is at most 4096 bytes.

| Field | Contract |
| --- | --- |
| schema | Integer 1 |
| key_id | Identifier of a previously provisioned signing key |
| channel | stable |
| version | Strictly increasing positive integer per index change |
| issued_at, expires_at | UTC Unix seconds, lifetime at most 31 days |
| release | Stable X.Y.Z without leading v or build metadata |
| notes | Plain text, up to 2048 bytes |
| assets | One or two objects with unique target and name, integer size in bytes up to 512 MiB and lowercase sha256 |

Use the versioned release URL derived from the signed release and target.
No URLs come from the document. The installed client is reverified offline.
An authenticated, unexpired index and opt-in are required for automatic
upgrades. The local clock must be correct. Separate persisted checkpoints
reject older indexes and conflicting same-version bytes. Rollback disables
automatic updates and keeps the version floor.

## Startup behavior

With an installed managed client and a signed channel, **Manual checks only**
is the default. **Notify only** checks signed metadata at startup and shows
an available version on Play. Choose **MA Client** and **Check for updates**
to review the notes and approve installation. **Install automatically**
permits a verified upgrade while idle. The launcher checks approval again
before downloading and activating it. None of these options starts the game.
If a new executable fails to start, open **MA Client**, review **Roll back**
and select the previous verified version. Launch again explicitly.

Provision the client signing keys in a reviewed launcher build before enabling
this channel. Test keys are scoped to offline tests.
