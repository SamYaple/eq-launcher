# EQ Launcher

EQ Launcher is a standalone EverQuest installation manager in development.
This preview installs the five-disc Titanium game files in a new directory,
checks installations against an inventory and adds verified missing data from
a second directory. No game data is included.

## Try it

Use current stable Rust on Windows or Linux. The desktop app uses egui and
eframe with a native folder picker. The same installation library powers the
command line, which can run without the GUI dependencies.

```console
cargo run --locked --release -p eq-launcher
```

## Install Titanium from scratch

1. Select **New Titanium install…**. Choose **Internet Archive** for the
   [five-disc Titanium ZIP](https://archive.org/details/EverQuestTitanium),
   **Local ZIP…** for the same download, or **Five local ISOs…** to select
   all matching images in any order. Only use media you are authorized to
   install. The checksums identify one specific Archive copy. They do not
   establish publisher authenticity.
2. Choose an existing parent folder and a new folder name. Even an empty
   existing destination is refused. Use a trusted, private local volume.
3. Select **Review installation…** to see the source, destination and peak
   storage estimate. No downloads or writes take place during preview.
   Approve **Download and install** or **Install from media** to continue.
4. Setup verifies and stages the full game group, including the original
   executable, then checks every file before moving the folder into place.
   No images are mounted and no programs from the media are executed.
   Choose **Open in installation health** to scan the result. For later
   checks open `Titanium.inventory.json` from the installation. It records
   the installed bytes locally and is unsigned. Protect it from changes.

The Archive download is 3,632,472,747 bytes. Allow around 10.32 GiB free
on a typical 4 KiB allocation volume. The 3.38 GiB temporary ZIP coexists
with all five images until they pass verification, then setup removes it
before staging the installer cabinets. Local source files are preserved.
All temporary data is on the installation volume. The check runs again
before each major stage. A normal cancellation cleans up the staging tree.
If cleanup fails or a process is killed, a private `.eq-launcher-install-*`
folder may remain. Interrupted network reads can retry within a job.
Restarting setup starts a fresh transfer.

### Transfer limits

Under **Internet Archive**, enter a download limit in decimal megabytes per
second. Zero means unlimited and is the default. Choose **Save limits** to
remember the values for this user on this computer. Unsaved edits apply to
the current download. The limit paces the application’s data reads. Short
bursts, protocol overhead and traffic from other apps can still affect
the speed measured at your router. Local media extraction is unaffected.

The torrent connection setting defaults to 50 simultaneous peers. It is
stored for future torrent support. This build does not connect to a swarm.
Saving these settings never enables uploads.

This is file installation only. Setup does not patch for a server, install
system prerequisites, configure the registry, launch the game or verify
that a particular server accepts the client. Partial media installs and
overwriting an existing game folder are unsupported.

## Check or repair an existing installation

The built-in inventory uses synthetic files. It cannot establish
whether a real EQ installation is complete. Follow the
[demo instructions](manifests/README.md) to create two disposable folders.

1. Choose the installation folder. To start from scratch, pick an existing
   empty directory. Select a profile and optional components.
2. Choose **Verify files** for a read-only check. Add Luclin in the demo to
   see a missing zone and its shared dependency. Choose any combination of
   compatible map packs and UI skins. Skin selection controls installation
   only. Conflicting files must be resolved by deselecting a pack.
3. Pick a separate source folder and choose **Preview repair**. Inspect the
   additions, peak space needed on each drive and unresolved items. If there
   is too little space, free space or change the destination and preview again.
   A partial donor is fine.
4. Choose **Review repair…** to check the source, destination, file count,
   bytes and unresolved issues. **Cancel** or Escape returns to the preview
   without writing. Only **Add verified files** starts the copy. The app
   checks each staged file and scans the destination again. Repeat the preview
   after interruption. Files already added remain in place.

Only open local manifests and sources you trust. Scans and donor repairs work
offline. Donor repair cannot replace damaged files or install executables.
Existing maps, skins and settings are preserved. Close the game before
making changes. Use stable, trusted directories without links or concurrent
writers. Space checks cannot reserve a drive against other programs. A crash can leave a temporary
`.eq-launcher-*.part` file in the installation.

## Switching graphics packs

The demo uses Brewall's and Good's for maps, DuxaUI and Rustle/4K for UI
skins, and EQ Classic HD and Highres 4X HD for graphics. The names illustrate
the choices. All payloads are synthetic. No third-party artwork is included.

The Rust client profile accepts multiple graphics packs under
`graphics/packs/<pack-id>/`. Native activation and live reload require
support in the client. The original client uses one pack at a time.

1. In **classic-original**, verify the stock installation before the first
   switch. Select one graphics pack or clear the selection to restore stock.
2. Choose **Preview graphics change**. New textures can come from the
   source folder's matching pack directory or from loose files. The launcher
   checks the active files, backups, pack contents and available space.
3. Close the game. Inspect the proposed replacements, then choose
   **Review graphics change…** and **Apply graphics change**. The launcher
   preserves stock under `.eq-launcher-graphics/original/`, saves pack
   files in the same directories used by the Rust client and copies verified
   textures into place. Keep both directories for offline switching.

The launcher stops on unknown edits, damaged backups or missing originals.
It stages rollback copies and tries to undo changes on cancellation or error.
Individual files are replaced atomically. A power loss can interrupt a pack
switch between files. Recheck the installation before trying again.
The generated Titanium inventory describes stock files only. Testing a real
pack requires a trusted inventory with its exact texture overrides.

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

Preview the exact new directory, then repeat with explicit approval.
To stay offline, supply `--zip PATH` or five `--iso PATH` arguments in
both commands. Ctrl+C requests cancellation.
Archive downloads use the desktop's saved speed limit unless overridden
for this run with `--max-download-mb-per-sec N`. This option does not
modify the saved preferences.

```console
eq-install-cli install-titanium --target "path/to/new EQ folder"
eq-install-cli install-titanium --target "path/to/new EQ folder" --confirm
eq-install-cli scan --manifest "path/to/new EQ folder/Titanium.inventory.json" --profile titanium --target "path/to/new EQ folder"
```

```console
cargo run --locked -p eq-install-cli -- scan --manifest manifests/demo.json --profile classic --extra luclin --target "path/to/demo" --json
```

Repeat `--extra` to combine optional components. Omit `--json` for a text
report. Exit code 0 means all selected files verified or were recognized as
customized. Code 1 indicates files needing attention, and 2 indicates an input
or scan error. Unlisted files are counted without exposing their names.

## Space checks

The desktop preview disables installation if it cannot confirm enough free
space. It checks again before applying a repair and before staging each file.
The estimate includes allocation rounding and 64 MiB of headroom per volume.

The Titanium installer uses the same planner for download and extraction.
Use `eq-install-cli space --help` to model a proposed set
of allocations without writing files. Count each file separately. Use an
existing folder on each relevant volume. A ZIP and all extracted images must
fit at the same time. Only model ZIP removal when the launcher owns the ZIP
and will remove it after verifying the images, before staging cabinets.
Recheck current free space and remaining work after cleanup, on resume and
before each new stage. Include backups and temporary copies that coexist
with installed files. Never treat an unknown size as zero.

## Development

Keep private inventories, media, secrets and captures outside the repository.
The standard tests use synthetic media and do not download the game.
For the optional desktop integration test set `EQ_TITANIUM_ZIP` to a trusted
local ZIP and run `cargo test --locked --release -p eq-launcher offline_media_through_the_desktop_worker -- --ignored`.
It creates a disposable install in the system temporary directory.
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
