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

Copy the object from [p99.json](../p99.json) into the top-level `p99` field
of the resource manifest before signing. Set the numeric release version,
direct HTTPS URL, exact ZIP size in bytes and lowercase SHA-256. Use a
new signed data version for changes. Setup and Play use this entry for
the matching ZIP. An omitted entry in a signed manifest disables this
download. Local installation inventories cannot nominate a server package.

Preserve earlier versions for audit and rollback planning. A rollback needs
a newly signed higher version containing the intended earlier data. Only
release approved metadata to a public HTTPS directory. A private GitHub
checkout alone cannot serve anonymous launcher users.
