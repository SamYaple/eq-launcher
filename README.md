# EQ Launcher

EQ Launcher is a standalone EverQuest installation manager in development.
This preview installs the five-disc Titanium game files in a new directory,
checks installations against an inventory, installs optional Project 1999
files and P99 Login Proxy, and starts an existing game client. No game data
or account information is included.

## Try it

Use current stable Rust on Windows or Linux. The desktop app uses egui and
eframe with a native folder picker. The same installation library powers the
command line, which can run without the GUI dependencies.

```console
cargo run --locked --release -p eq-launcher
```

## Install Titanium from scratch

1. Select **New install** under **Install Titanium**. Choose **Internet Archive** for the
   [five-disc Titanium download](https://archive.org/details/EverQuestTitanium)
   or **Local ISOs** to select all five matching images in any order.
   If you already have the ZIP, extract the ISOs first.
   For **Physical CDs**, insert disc 1 and select the root of the drive.
   Dismiss any AutoPlay prompts. Swap discs only when prompted and update
   the drive selection if its mount point changes. Only use media you are authorized to
   install. The checksums identify one specific Archive copy. They do not
   establish publisher authenticity.
2. Choose an existing parent folder and a new folder name. Even an empty
   existing destination is refused. Use a trusted, private local volume.
3. Optionally choose **Include Project 1999 server files** and check the
   current package. See below for source, contents and trust details.
4. Select **Review installation** to see the source, destination and peak
   storage estimate. No downloads or writes take place during preview.
   Approve **Download and install** or **Install from media** to continue.
5. Setup verifies and stages the full game group, including the original
   executable, then checks every file before moving the folder into place.
   No images are mounted and no programs from the media are executed.
   Choose **Continue to Play & SSO** or **Verify installed files**. For later
   checks select **Verify files** on Play. The launcher uses the local
   `Titanium.inventory.json` from the installation. It records
   the installed bytes locally and is unsigned. Protect it from changes.

The Archive download is 3,632,472,747 bytes. Allow around 10.32 GiB free
on a typical 4 KiB allocation volume. The 3.38 GiB temporary ZIP coexists
with all five images until they pass verification, then setup removes it
before staging the installer cabinets. Local source files are preserved.
Physical CDs use a different path. Setup checks the cabinet hashes and reads
each disc directly without copying images or cabinets to disk. It rechecks
space after each swap. You can retry the current disc without starting over.
This path has been tested with individually mounted images on Windows.
Testing with an optical drive is still pending.
All temporary data is on the installation volume. The check runs again
before each major stage. A normal cancellation cleans up the staging tree.
If cleanup fails or a process is killed, a private `.eq-launcher-install-*`
folder may remain. Interrupted network reads can retry within a job.
Restarting setup starts a fresh transfer.

### Transfer limits

In **New Titanium installation**, edit the download and torrent peer fields
directly. Enter a speed in decimal megabytes per second or zero for unlimited,
the default. The launcher saves completed edits for this user on this computer.
The limit paces the application’s data reads. Short
bursts, protocol overhead and traffic from other apps can still affect
the speed measured at your router. Local media extraction is unaffected.

The torrent connection setting defaults to 50 simultaneous peers. Repair
previews let you adjust both limits for a single download. The torrent
engine supports up to 4,294 MB/s and caps larger saved HTTP limits at that
value. Saving transfer limits never enables uploads.

### Help other players

On builds with a public repair bundle, choosing an EQ folder or completing
a new install opens **Help other players**. **Allow seeding while the
launcher is open** starts checked. Choose **Save choice** to confirm or
clear the checkbox first to decline. **Not now**, Escape and closing the
window leave sharing off. Existing installations without a decision stay
off. Change the choice for the current installation under **More → Seeding**.

Seeding uses upload bandwidth and exposes your IP address and the torrent
identifiers to the public swarm. Only complete, verified layers from the
current folder qualify. The launcher checks them in the background, skips
incomplete or modified layers and rechecks each block it reads for upload.
It does not change router settings or install a service. Closing the launcher
stops its seeding session. These settings are independent of any external
torrent client. The download speed setting does not limit upload speed.

Setup leaves prerequisites, registry configuration, login and game launch
to separate steps. Server acceptance and compatibility with every client
build are untested. Partial media installs are unsupported.

### Project 1999 server files

Choose a destination, then check P99 files. The launcher checks the
[official homepage](https://www.project1999.com/) for a version link. It
looks in its working directory for a matching `P99FilesV<number>.zip`
and otherwise requests that version from the official site. If the site
requires a browser, select **Open Project 1999 in browser**. Complete the
site's check there. Use **Copy folder path** to save the official ZIP in
the displayed working directory with its original name, then retry the
check. If version discovery fails, the launcher can
offer the highest local version with a warning. Never use a ZIP you don't
trust. Version 62 has a built-in SHA-256 pin. For later releases the hash
identifies the reviewed bytes and cannot establish publisher authenticity.

Review the version, source, package contents and hash before approving.
The package includes a DLL that the game can load. The launcher never runs
the supplied batch file. Setup keeps the displaced stock files and five
conflicting files from the [P99 setup guide](https://www.project1999.com/forums/showthread.php?nojs=1&p=2905654)
in `Titanium.stock` inside the new installation.

For managed P99 installations, opening Play checks the official listing for
updates. Fetch a newer version for review and approve it to let the launcher
back up and replace changed files. Close the game and proxy first. Updates
preserve `eqhost.txt` and stop if other managed files have been edited or
the package layout has changed. An interrupted update may require manual
recovery from `.eq-launcher-p99-v*-backup-*`. Do not delete backups.

## Returning to an installation

After choosing a game folder or completing setup, the launcher opens
directly to **Play EverQuest** on subsequent starts. **Verify files**
starts a read-only checksum scan using the installed inventory and selected options.
The launcher finds the inventory automatically. An unmanaged installation
can still launch. Verification requires a matching inventory.
**More** lets you open **Files & packs**, change the game folder
or select **Install another copy**. Cancelling setup
keeps the previous selection.

The launcher saves just the local game folder in `installation.json`
under the per-user configuration directory. If the drive is unavailable,
the setup screen returns and the saved path is preserved. Restarting
loads the local inventory if present. It does not start a scan, a
download, the proxy or the game. Use the P99 check button to look for
updates after resuming.

## Play and optional SSO

Under **Play EverQuest**, use **Choose folder** to open an installation.
If a folder is already selected, Play opens directly. **Titanium Client**
starts with `eqgame.exe patchme`. Linux requires system Wine.
For **MA Client**, choose an existing executable or, on Windows x64,
select **Check available download** and review [MA Client v0.1.0](https://github.com/eq-p99-tools/eq-client/releases/tag/v0.1.0).
The launcher checks the executable size and SHA-256 before selecting it.
The executable needs the Windows x64 Visual C++ runtime. Managed releases
live under the per-user launcher directory, separate from the game.
You can reuse a verified copy offline. Automatic updates remain disabled
until the signed release channel is available. Project 1999 is the
default mode. A current build opens its interactive login screen using
`EQ_PROTOCOL=p99`. Choose **Offline viewer** for `--offline`. Older
builds may lack these modes. The launcher never supplies login credentials.

1. Check **Use P99 Login Proxy** to verify the launcher’s copy. If absent,
   the launcher checks disk space and installs the pinned
   [GitHub v2.0.1 release](https://github.com/eq-p99-tools/p99-login-proxy/releases/tag/v2.0.1)
   under the per-user settings directory. It respects the saved download
   limit, preserves existing files and never starts the proxy automatically.
   **More** → **Advanced proxy setup** also accepts a matching local Windows
   ZIP or Linux AppImage on x86-64 for a separate portable installation.
2. For first use, open proxy settings, select this installation as primary
   and configure SSO in the proxy. Opening it may set up WebView2, change
   login routing or launch its configured game. Keep existing settings and
   account files with the proxy. The proxy keeps its standalone controls.
3. Reuse a running proxy or start it in the tray. If the proxy launches
   the game, leave Play to the proxy. Otherwise confirm that the proxy is
   ready using **Proxy settings** beside the SSO checkbox. The Titanium Client requires a matching loopback
   endpoint in `eqhost.txt`. The MA Client receives the local host and port for its
   P99 preset. The player confirms readiness because the proxy has no
   external readiness signal. Closing the launcher leaves the game and proxy running.
4. **Launch EQ** starts the chosen client immediately. Keep both
   directories trusted and free from concurrent changes. Never patch an
   active game. The launcher tracks its own child processes only.

## Check or repair an existing installation

Without a configured repair bundle, the built-in demo uses synthetic files. It cannot establish
whether a real EQ installation is complete. Follow the
[demo instructions](manifests/README.md) to create two disposable folders.

1. Open **Manage files** and choose the installation folder. For a demo, pick an existing
   empty directory. Select a profile and optional components.
2. Choose **Verify files** for a read-only check. Add Luclin in the demo to
   see a missing zone and its shared dependency. Choose any combination of
   compatible map packs and UI skins. Skin selection controls installation
   only. Conflicting files must be resolved by deselecting a pack.
3. **Torrent** is the default source on builds with a pinned repair bundle.
   For offline repair, select **Local folder**, pick a separate source
   folder and choose **Preview repair**. Inspect the
   additions, peak space needed on each drive and unresolved items. If there
   is too little space, free space or change the destination and preview again.
   A partial donor is fine. By default repair fills only missing files.
   **Include damaged files** also previews replacements for eligible game
   data with a different size or SHA-256. This can include intentional
   edits. Review the list before approving. Allowed differences are skipped.
   Setup backs up originals before replacing them.
4. Choose **Review repair** to check the source, destination, file count,
   bytes and unresolved issues. **Cancel** or Escape returns to the preview
   without writing. Choose **Add verified files** for a local source
   or **Download and repair** for torrents. The app
   checks each staged file and scans the destination again. Repeat the preview
   after interruption. Files already added remain in place.

For torrent repairs, **Installation** checks a managed Titanium inventory
and offers only exact matching eligible files. **Zones & packs** checks
the configured MA content selection separately, including optional packs.
This is a partial check. A pack selection cannot install the game engine.
The preview runs offline and includes staging space. After confirmation,
the tracker, DHT and peers can see your IP and requested torrent identifiers.
The repair downloader exchanges metadata and peer addresses. File uploads
run only in the separately authorized seeding session.
It verifies the approved files before copying any into the installation.
Cancelling during the copy keeps files already added.

### Building with a repair bundle

The [data release procedure](tools/DATA_RELEASES.md) covers signed refresh,
offline verification and preparing a new catalog. A configured channel
refreshes before a pack scan or preview. Review the new selection if the
file list changes. The launcher rechecks the reviewed version before writing.
Publisher links appear on pack tooltips. No archive downloads are triggered
by a scan or by reading the catalog.

The embedded development bundle remains available for private testing
until a stable HTTPS directory and trusted public keys are provisioned.

Set `EQ_REPAIR_DIR` to a trusted metadata directory containing `manifest.json`,
`catalog.json` and only the [published torrent files](tools/REPAIR_TORRENTS.md)
listed in the catalog. Use public torrents with the project HTTPS tracker.
Provide the expected lowercase SHA-256 digests independently through
`EQ_REPAIR_MANIFEST_SHA256` and `EQ_REPAIR_CATALOG_SHA256`. Build with
`cargo build --locked --release -p eq-launcher`. The build verifies the
pins and embeds those exact documents. Keep all private bundles, payloads
and builds made with them out of Git. Unconfigured builds omit the bundle.

For an approved live test, use a disposable machine with space for two
copies. Run `cargo test --locked -p eq-launcher live_bundle -- --ignored --nocapture`
with the same build variables. This contacts public swarms, downloads into
a temporary folder, verifies the results and repeats the preview. Set
`EQ_TEST_SAMPLE=1` to limit the ignored test to one file per layer.
Normal checks run offline.

Private test builds only can set `EQ_REPAIR_LAN_PEER` at compile time to an
additional private IPv4 seed address and port. It appears in the confirmation
dialog and works alongside public discovery. This is useful when the router
cannot loop traffic back to a local seed. Leave it unset for distribution.

Only open local manifests and sources you trust. Scans and donor repairs work
offline. Donor repair cannot install executables.
Existing maps, skins and settings are preserved. Close the game before
making changes. Use stable, trusted directories without links or concurrent
writers. Space checks cannot reserve a drive against other programs. A crash can leave a temporary
`.eq-launcher-*.part` file in the installation.

## Switching graphics packs

The demo offers Brewall's and Good's for maps and EQ Classic HD and Highres
4X HD for graphics. You can install any combination of DuxaUI, Rustle and
Rustle 4K under **UI skins**. Each has a separate folder. Installing a skin
leaves your active interface unchanged. All demo files are synthetic.

The MA Client profile accepts multiple graphics packs under
`graphics/packs/<pack-id>/`. Native activation and live reload require
support in the client. The Titanium Client uses one pack at a time.

1. In **classic-original**, verify the stock installation before the first
   switch. Select one graphics pack or clear the selection to restore stock.
2. Choose **Preview graphics change**. New textures can come from the
   source folder's matching pack directory or from loose files. The launcher
   checks the active files, backups, pack contents and available space.
3. Close the game. Inspect the proposed replacements, then choose
   **Review graphics change** and **Apply graphics change**. The launcher
   preserves stock under `.eq-launcher-graphics/original/`, saves pack
   files in the same directories used by the MA Client and copies verified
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
For the optional desktop integration test set `EQ_TITANIUM_ISOS` to all five
ISO paths using the platform PATH separator and run
`cargo test --locked --release -p eq-launcher offline_media_through_the_desktop_worker -- --ignored`.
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
