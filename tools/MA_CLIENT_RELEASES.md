# MA Client releases

The [signed MA Client index](https://github.com/eq-p99-tools/eq-launcher-data/tree/main/ma-client)
and [game data](DATA_RELEASES.md) use separate signing keys, version
counters and expiry times. Only the MA Client key can authorize a signed
client update. The [updater](../crates/eq-install/src/ma_update.rs) derives
the executable URL from the signed stable release and host target.

## Desktop behavior

Select **MA Client** in Play and read the risk warning. Choosing **I accept
the risk** starts the first download and verification. The launcher stores
the client in your user profile, separate from the EQ folder.
The first managed release, Windows x64 v0.1.0, requires the x64 Visual C++
runtime and a separate EQ installation. On Linux, open **More** →
**MA Client options** to choose a trusted local executable until a signed
Linux asset is available. Local executables stay outside managed updates.

Once a managed copy is installed, the launcher checks for updates in the
background at startup and when you select **MA Client**. **Launch EQ**
skips the check if the launcher attempted one within the past 24 hours.
The launcher asks before installing a newer version. Review the release
notes and choose **Update** or **Keep installed version**. Neither option
starts the game.

If you already clicked **Launch EQ**, choose **Update and launch** or
**Launch installed version**. **Cancel** and Escape stop the launch.
If a release fails to start, open **More** → **MA Client options** and
choose **Roll back** to restore the previous verified release. The highest
accepted version still protects against downgrades.

If the index endpoint is unavailable, a fresh Windows installation can use
the built-in v0.1.0 pin. This still requires the executable from GitHub or
an exact cached copy. The fallback is disabled after a signed checkpoint
or managed install. An invalid signature or expired index stops the check.
A verified installed client remains available offline.

## Publishing an update

1. Review the client source commit, Cargo version, tag `vX.Y.Z`, build
   provenance and exact executable bytes. Confirm compatibility with the
   interactive `--eq-dir` and P99 launch contract. Publish the verified
   raw asset to the matching [client release](https://github.com/eq-p99-tools/eq-client/releases).
   Use the corresponding filename below.

   * `eq-client-vX.Y.Z-x86_64-pc-windows-msvc.exe`
   * `eq-client-vX.Y.Z-x86_64-unknown-linux-gnu` once independently qualified

   The current schema recognizes raw macOS target names but has no DMG
   installer. Both MA Client and P99 Login Proxy plan to ship macOS disk
   images. Keep their managed installs disabled until a package-aware
   release format records the DMG size and SHA-256, the expected app
   bundle and executable paths, and the installed executable size and
   SHA-256. A universal executable has one digest for the entire file.
   Never put a DMG hash in an executable field.

2. Prepare `ma-client/ma-client-index.json` in the data repository. Use the
   [current JSON](https://github.com/eq-p99-tools/eq-launcher-data/blob/main/ma-client/ma-client-index.json)
   as a format example. The maximum size is 4,096 bytes.

| Field | Contract |
| --- | --- |
| `schema` | Integer 1 |
| `key_id` | Provisioned MA Client key, initially `ma-2026-12` |
| `channel` | `stable` |
| `version` | Increasing positive integer for each index change |
| `issued_at`, `expires_at` | UTC Unix seconds, lifetime at most 31 days |
| `release` | Stable X.Y.Z without leading v or build metadata |
| `notes` | Plain text, up to 2,048 bytes |
| `assets` | One to four objects with unique `target` and `name`, integer byte `size` up to 512 MiB and lowercase `sha256` |

3. Sign the exact JSON bytes offline with the dedicated MA Client key.
   Preserve any final newline. Place the 64 raw Ed25519 signature bytes
   in `ma-client/ma-client-index.sig`. Keep the private key outside Git.
   Verify the signature and executable hashes before committing both
   metadata files together on `main`.
4. On a supported platform with a published asset, run the live metadata
   check from the launcher checkout. It contacts GitHub in an isolated
   profile and requires a valid signed result. It downloads no executable.

```sh
cargo test --locked -p eq-install --lib live_ma_client_index -- --ignored --nocapture
```

5. On Windows x64, exercise first installation from Play in a temporary
   profile. This separate test downloads the executable at up to 60 MB/s,
   checks the signed checkpoint and verified copy, and confirms that the
   next startup stays quiet and a recent check suppresses another launch
   check. It never starts the downloaded client.

```sh
cargo test --locked -p eq-launcher live_ma_client_switch_and_startup -- --ignored --nocapture
```

## Renewal and rotation

Index version 1 expires **2027-01-19 09:13:48 UTC**. Aim to renew by
**2027-01-12** and one week before each subsequent expiry. Increment
`version` for a renewal even when `release` stays the same. Keep the same
executable hash and length for an existing release. Publish changed bytes
under a newer release number. For key rotation, ship the new public key
alongside the old one before switching signers. Retire the old key in a
subsequent launcher build.
