# Data releases

Keep one reviewed metadata set per version in a subdirectory. Each release
contains its manifest, catalog, exact listed torrent metadata, signed index
and detached signature. Follow [Data releases](../../tools/DATA_RELEASES.md).
Git preserves the original bytes here. Keep personal inventories, private
test bundles, source archives, keys, credentials and game files outside Git.

Use [publishers.json](../publishers.json) as editing input. Copy the matching
record into each component's `publisher` field before preparing the index.
The runtime reads the signed manifest. A publisher page can identify a
source even when an unattended download is unavailable. Check the author,
archive mapping and digest before promoting a new source.

Preserve earlier versions for audit and rollback planning. A rollback needs
a newly signed higher version containing the intended earlier data. Only
release approved metadata to a public HTTPS directory. A private GitHub
checkout alone cannot serve anonymous launcher users.
