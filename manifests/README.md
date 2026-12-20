# Installation manifests

The checked-in demo is synthetic. Keep game content, ISO images, private
inventories and settings outside this repository. Use only trusted local
manifests. Schema validation does not authenticate a publisher.

## Try a local scan

From the repository root, run this PowerShell example to create a fresh donor
and an incomplete target in a unique temporary directory.

```powershell
$demo = Get-Content -LiteralPath manifests/demo.json -Raw | ConvertFrom-Json
$root = Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid().ToString())
$donor = Join-Path $root donor
$target = Join-Path $root target
foreach ($file in $demo.files) {
    $path = Join-Path $donor $file.path
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path))
    [IO.File]::WriteAllText($path, $file.path, [Text.Encoding]::ASCII)
}
[void][IO.Directory]::CreateDirectory((Join-Path $target maps))
Copy-Item -LiteralPath (Join-Path $donor core.dat) -Destination $target
Copy-Item -LiteralPath (Join-Path $donor classic.dat) -Destination $target
[IO.File]::WriteAllText((Join-Path $target maps/demo.txt), "custom")
$donor
$target
```

Select `demo.json` and profile `classic`. The target has both required Classic
files. Each optional component in revision `demo-3` can be selected independently.

| Choice | Component ID | Additional paths |
| --- | --- | --- |
| Luclin | `luclin` | `shared.dat`, `luclin.dat` |
| Atlas map pack | `maps` | `maps/demo.txt` |
| Landmarks map pack | `maps-labels` | `maps/demo_1.txt` |
| DuxaUI (demo) | `skin-duxaui` | `uifiles/demo-duxaui/demo.xml` |
| Rustle/4K (demo) | `skin-rustle-4k` | `uifiles/demo-rustle-4k/demo.xml` |

The two EQ UI examples use synthetic files under separate `uifiles/`
directories. Neither package is bundled. You can select both to test
installation without changing the active interface. Graphics packs are
separate texture replacements.

Try selecting Landmarks and Rustle/4K (demo). Only those two additional files should be
missing. Add Atlas to see the customized map, then check that repair preserves
it. Selecting both skins and both packs with Luclin includes all eight files.
Each donor file's payload is the exact ASCII spelling of its manifest path,
with forward slashes and no final newline.

## Map inventory

Use `kind` of `map` for zone files. Keep conventional maps directly under
`maps/`. To distribute overlapping packs for a compatible native client,
give each pack a stable subdirectory and keep the normal zone filenames.

```text
maps/demo.txt
maps/demo_4.txt
maps/packs/atlas/demo.txt
maps/packs/atlas/demo_4.txt
maps/packs/atlas/demo_10.txt
maps/packs/landmarks/demo.txt
maps/packs/landmarks/demo_4.txt
```

The pack ID is the directory name immediately under `maps/packs/`. Start with
an ASCII letter or digit and use only ASCII letters, digits, periods, hyphens
and underscores. Portable path restrictions below also apply. Use one spelling
per ID. A component's display label can change without renaming the pack.
The checked-in demo uses conventional paths and supplies no named pack IDs.

`eq_install::packs::inventory(&selection)` indexes selected entries without
accessing the filesystem. `pack_ids()` gives unique named pack IDs in stable
lexical order. `layers("demo")` matches the exact zone, ignoring ASCII case,
and retains the path and pack ID of each file. The unnumbered file comes
first in each directory, followed by positive decimal suffixes in numeric
order. A pack can supply only numbered layers. Gaps are allowed. Within a
single directory, `demo_04.txt` and `demo_4.txt` are ambiguous and rejected.

### Proposed native launch behavior

Native launch integration is pending. The launcher will pass repeated
`--map-pack <pack-id>` arguments in the user's explicit draw order, independent
of inventory sorting. For example, `--map-pack landmarks --map-pack atlas`
would draw Landmarks first, then Atlas. Without a selection, read conventional
`maps/` files. With selected packs, fall back to conventional files only when
none of those packs provides the zone. Keep the supplied map files read-only.
Store user edits and visibility preferences separately.

## Graphics packs

Open `graphics-demo.json` to test texture packs separately from UI skins.
Mark a component with `"graphics": true` to display it under **Graphics
packs**. The examples are synthetic byte strings for verification only.

For a native profile, use kind `skin` and put each BMP, DDS or PNG under
`graphics/packs/<component-id>/`. Preserve the original relative path,
including the archive name when addressing a texture inside an archive.
For example, `graphics/packs/bright/forest.s3d/tree.bmp` refers to a texture
in one particular archive. A pack cannot replace a whole archive, geometry
or a UI skin through this mechanism. The planned native client will resolve
ordered pack selections at texture load time. Runtime activation is pending.

For an original-client profile, use kind `required` at the existing asset
path and explicitly require and override its base component. The selected
overlay determines what a scan expects. The launcher refuses conflicting
replacement bytes and preserves any existing files. Applying in-place
replacements and restoring the prior versions require a future backup and
recovery workflow. Allowing a difference never approves an overwrite.

## Schema 1

Each document covers one installation generation. The revision is an inventory
identifier. Profile IDs, component IDs and revision use ASCII letters, digits,
hyphens, underscores and periods. IDs are case sensitive. Unknown fields or
schema versions fail validation.

- `generation` identifies the file family. Schema 1 recognizes `titanium`
  with `p99` or `eqemu`, `takp` with `quarm` or `takp`, and `rof2` with
  `eqemu`. These labels indicate asset compatibility for selection.
  Actual client and server support must be checked separately.
- Each profile has an `id`, `server`, `executable` (`native` or `original`),
  required `components` and an optional list named `optional` of user-selectable
  component IDs. Dependencies may also select components indirectly. A profile
  cannot supply an arbitrary executable path.
- Each component has an `id`, an optional display `label` and optional
  `requires` and `overrides` arrays. Give each selectable map pack or skin
  its own component and use the ID in CLI arguments and dependencies.
  Dependencies must form an acyclic graph. Put shared assets in a dependency
  and list each file once. An overriding component must directly require the
  owner it overrides. For example,
  `{"id":"new-maps","requires":["maps"],"overrides":["maps"]}` can replace
  default map entries at the same paths. If two explicitly selected map
  packs or skins request different bytes at one destination, selection
  fails and identifies both choices. Identical shared files are listed once.
  Separate pack directories can contain the same zone filename. Only use
  such a layout with a client that understands those directories.
- Each file specifies `path`, byte `size`, lowercase hexadecimal `sha256`,
  owning `component` and `kind` (`required`, `map` or `skin`). Overrides
  must preserve the original path spelling and kind. Paths use printable
  ASCII, forward slashes, and portable file names without short-name aliases,
  devices, traversal, trailing spaces or trailing periods. The reserved
  `.eq-launcher-` prefix protects staging. Reject case collisions even in
  directory names. Filesystem operations must additionally check links.
- Resolution returns a sorted list of selected files and a sorted list of
  paths excluded by the selection. Excluding a file never authorizes deletion.
