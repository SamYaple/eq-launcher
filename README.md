# EQ Launcher

EQ Launcher is a standalone EverQuest installation manager in development.
This local preview checks a directory against a trusted inventory and can add
verified missing data files from a second directory. No game data is included.

## Try it

Use current stable Rust on Windows or Linux. The desktop app uses egui and
eframe with a native folder picker. The same installation library powers the
command line, which can run without the GUI dependencies.

```console
cargo run --locked -p eq-launcher
```

The built-in inventory contains eight synthetic files. It cannot establish
whether a real EQ installation is complete. Follow the
[demo instructions](manifests/README.md) to create two disposable folders.

1. Choose the installation folder. To start from scratch, pick an existing
   empty directory. Select a profile and optional components.
2. Choose **Verify files** for a read-only check. Add Luclin in the demo to
   see a missing zone and its shared dependency. Choose any combination of
   compatible map packs and UI skins. Skin selection controls installation
   only. Conflicting files must be resolved by deselecting a pack.
3. Pick a separate source folder and choose **Preview repair**. Inspect the
   additions, space estimate and unresolved items. A partial donor is fine.
4. Choose **Add verified files** to copy the listed missing files. The app
   checks each staged file and scans the destination again. Repeat the preview
   after interruption. Files already added remain in place.

Only open local manifests and sources you trust. The preview has no network
access requirements or automatic updates. It cannot replace damaged files,
install programs, authenticate a publisher, launch games or read ISO images
yet. Existing maps, skins and settings are preserved. Close the game before
making changes. Use stable, trusted directories without links or concurrent
writers. Ensure there is enough free space. A crash can leave a temporary
`.eq-launcher-*.part` file in the installation.

## Reviewing local overrides

After verification, compare expected and installed sizes in **Differences**.
Hover over a file to see both SHA-256 values. Check one or more files and
choose **Allow selected**, or use **Allow all** for all readable differences
in this scan. Review or revoke current matches in **Allowed**. Missing or
unreadable files remain visible.

Allowances affect the desktop review and repair preview for this installation.
They never change files, the inventory, the raw CLI report or source checks.
Changing the local bytes or the expected bytes reopens the difference.
Settings are stored under `%LOCALAPPDATA%\eq-launcher` on Windows and
`$XDG_CONFIG_HOME/eq-launcher` (normally `~/.config/eq-launcher`) on Linux.

## Diagnostic CLI

```console
cargo run --locked -p eq-install-cli -- scan --manifest manifests/demo.json --profile classic --extra luclin --target "path/to/demo" --json
```

Repeat `--extra` to combine optional components. Omit `--json` for a text
report. Exit code 0 means all selected files verified or were recognized as
customized. Code 1 indicates files needing attention, and 2 indicates an input
or scan error. Unlisted files are counted without exposing their names.

## Development

Keep private inventories, media, secrets and captures outside the repository.
Use synthetic fixtures for tests. See the [manifest schema](manifests/README.md)
for file ownership, allowed identifiers and profile compatibility.

```console
cargo fmt --all --check
cargo clippy --workspace --locked --all-targets -- -D warnings
cargo test --workspace --locked
cargo build --workspace --locked
```

Work in isolated checkouts with one Cargo target directory per checkout.
Set `CARGO_TARGET_DIR` to the checkout's own `target` if a parent Cargo
configuration would otherwise share build artifacts. CI covers Windows and Linux.
