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
files. Each optional component in revision `demo-2` can be selected independently.

| Choice | Component ID | Additional paths |
| --- | --- | --- |
| Luclin | `luclin` | `shared.dat`, `luclin.dat` |
| Atlas map pack | `maps` | `maps/demo.txt` |
| Landmarks map pack | `maps-labels` | `maps/demo_1.txt` |
| Amber skin | `skin-amber` | `uifiles/amber/demo.xml` |
| Slate skin | `skin-slate` | `uifiles/slate/demo.xml` |

Try selecting Landmarks and Slate. Only those two additional files should be
missing. Add Atlas to see the customized map, then check that repair preserves
it. Selecting both skins and both packs with Luclin includes all eight files.
Each donor file's payload is the exact ASCII spelling of its manifest path,
with forward slashes and no final newline.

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
