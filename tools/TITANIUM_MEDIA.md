# Titanium disc reader checks

Run `cargo test --locked --offline -p eq-install --lib titanium::discs` after
fetching the locked dependencies. These tests generate small fixtures in
temporary directories. They require no disc images, game client, network,
mount tools or installer.

The [cross-disc tests](../crates/eq-install/src/titanium/discs/spanned.rs)
build two minimal ISO9660 images in memory. The first has an InstallShield
v7 header and the end of a cabinet volume. The second has its continuation.
A compressed record appears in descriptor slot 1 after a skipped slot.
The tests use the launcher's ISO staging function, the actual InstallShield
parser and decoder, and the launcher's streaming fingerprint function.

- Split the stream inside its two-byte MSZIP length or inside the compressed
  data. Require identical output and SHA-256 in both cases.
- Refuse a missing, truncated, misidentified or corrupted continuation.
  Failed extraction must leave no output file.
- Check the allowed cabinet names, uniqueness and lengths. Confirm the source
  images are unchanged and unlisted entries stay out of staging.
- Keep the production five-disc qualification checks in force. The miniature
  header must fail the production group-size check.

These tests cover reader behavior. A release review separately needs a
qualified media set, independent path and byte checks, and comparison with
a known clean installation. Record observed setup prompts and any patch
state separately. Presence of a license file in a cabinet cannot establish
which prompt appeared during setup.

## Dependency review

The locked ISO parser is `iso9660 0.1.1` (MIT OR Apache-2.0), the InstallShield
reader is `cabriolet 0.1.6` (MIT OR Apache-2.0), and ZIP handling uses
`zip 4.6.1` (MIT). The first two read staged local media. The ISO adapter
requires complete 2,048-byte sectors. The cabinet reader locates sibling
volumes by filename, checks nonempty v7 records against embedded digests,
and buffers one decoded record at a time. The launcher checks input digests,
limits descriptor counts and sizes, and stages output in private temporary
files. Keep the locked dependency review and [release notices](../.github/RELEASE.md)
current when updating these readers.
