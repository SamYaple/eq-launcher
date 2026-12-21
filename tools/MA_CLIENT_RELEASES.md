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
Use a current MA Client build. Windows x64
requires the Visual C++ runtime. The signed index must offer the host target
to enable both **MA Client** and **More → MA Client options**. Local
executables selected there stay outside managed updates.

Before updating the signed index, verify that the build accepts the pack
arguments below. The original Windows 0.1.0 release predates these controls.

The launcher sends one `--map-pack ID` argument per selected
pack, in draw order. Each ID is an exact directory name under `maps/packs/`.
Later packs draw over earlier ones. With no selected packs the launcher omits
the argument. Map selection belongs to the launch settings and requires no
release metadata.

Test [graphics packs](../README.md#switching-graphics-packs) in both
orders. Each `--graphics-pack ID` names a folder under `graphics/packs/`.
The last selected pack wins when both contain the same file. Clear both
selections to test the original textures.

Also test the same EQ folder after a Titanium graphics switch. Even with
no MA packs selected, the client must accept `--graphics-profile`,
`--graphics-manifest-sha256` and `--graphics-active-sha256`, verify the
managed originals and hold the shared switch lock until exit. Confirm
that a switch is refused while the client is running and succeeds after
it closes. Test both stock Titanium and the P99 profile before release.

Linux builds remain unsupported during development. The x86-64 AppImage
expects glibc 2.28 or newer, the GCC runtime, ALSA, working graphics drivers
and X11 or XWayland. On Linux the launcher sets
`APPIMAGE_EXTRACT_AND_RUN=1` for managed copies so FUSE is optional.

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

New installations and upgrades require a current signed MA Client index.
An unavailable, invalid or expired index stops the check.
A verified installed client remains available offline.

## Verifying the release offline

The original Windows-only v0.1.0 has five files. Its exact build record
is pinned to [run 50594106727](https://github.com/eq-p99-tools/eq-client/actions/runs/50594106727).
For historical audits, use only the Windows target for that release.
The checker refuses to export its assets for the signed index.

For each newer stable release, verify the tag, source commit, inherited
Cargo version, successful Windows signing and Linux smoke jobs, and the
GitHub attestations independently. Keep the seven assets in their own
directory. `SHA256SUMS` must cover these six files in order, with lowercase
hex, two spaces, the basename and an LF on each line.

1. `eq-client-vX.Y.Z-x86_64-pc-windows-msvc.exe`
2. `eq-client-vX.Y.Z-x86_64-unknown-linux-gnu.AppImage`
3. `LICENSE`
4. `THIRD-PARTY-NOTICES.md`
5. `SOURCE_COMMIT`
6. `eq-client-release.json`

The [offline checker](check_release.py) reproduces the client collector's
exact JSON from the expected run identity and measured bytes. Each download
is itself the installed executable. The checker never starts either file.

Use the reviewed build's version, commit and run ID in these shell commands.
Run the first command only on the trusted build output. Preserve the exact
record outside the release and protect its SHA-256 independently. Supply
that digest as `RECORD_SHA256` for the downloaded draft or public release.

```sh
set -- --product eq-client --tag "v$VERSION" --version "$VERSION" \
  --commit "$COMMIT" --run-id "$RUN_ID" \
  --target x86_64-pc-windows-msvc --target x86_64-unknown-linux-gnu
python3 tools/check_release.py "$BUILD" "$@" --record > "$RECORD"
python3 tools/check_release.py "$DOWNLOAD" "$@" \
  --provenance "$RECORD" --provenance-sha256 "$RECORD_SHA256" --ma-index-assets
```

The second command prints the unsigned `release` and `assets` fields for
review. Both targets use the same launch arguments.

## Publishing an update

1. Review the client source commit, Cargo version, tag `vX.Y.Z`, build
   provenance and exact executable bytes. Confirm compatibility with the
   interactive `--eq-dir` and P99 launch contract. Check both builds with
   no packs and with two installed packs in a known order. After approval, publish
   the verified [client release](https://github.com/eq-p99-tools/eq-client/releases)
   and confirm the public assets still match the pinned build record.

   The current schema recognizes raw macOS target names but has no DMG
   installer. P99 Login Proxy has its own signed resource list and DMG
   installer. Keep managed MA Client installs on macOS disabled until a package-aware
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
| `enabled` | Optional boolean, defaults to true. Set false to pause all MA targets while retaining the package records. |
| `notes` | Plain text, up to 2,048 bytes |
| `assets` | Use the verified targets above with unique `target` and `name`, integer byte `size` up to 512 MiB and lowercase `sha256`. Omit a target to disable it. An empty or omitted list disables all targets. |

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

Index version 1 points to the retired Windows-only release. Replace it with
a verified two-platform release before enabling managed installations.
Renew the new index one week before each expiry. Increment
`version` for a renewal even when `release` stays the same. Keep the same
executable hash and length for an existing release. Publish changed bytes
under a newer release number. For key rotation, ship the new public key
alongside the old one before switching signers. Retire the old key in a
subsequent launcher build.
