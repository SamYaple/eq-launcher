# Build and review desktop releases

Run [Build and publish desktop draft](workflows/release.yml) manually on
`main`. Enter the complete reviewed commit SHA. To prepare an unpublished
GitHub release, also select **Create an unpublished prerelease for review**.
Leaving that option off creates test artifacts and attestations only.

1. Update the workspace version, lockfile, workflow tag and
   [release notes](DRAFT.md) together. Verify the signed data expiry
   dates and notices. Start from a reviewed main commit with passing CI.
2. The workflow checks the selected revision and builds from the lockfile
   on Windows, Linux, Apple silicon and Intel Mac runners. Every native
   binary must report its source commit, target and version. Both Mac
   builds go into one DMG. The packaging scripts check the final contents.
3. The verification job downloads these packages, computes SHA-256 and
   issues GitHub build attestations. Only the draft job has repository
   write permission. It checks the source revision, the main CI result
   and all three attestations before creating a new unpublished draft.
   It compares each hosted file digest to the same run's artifact.
4. Use the URL in the workflow summary to review the draft. Check the
   source SHA, notes and all downloads. Keep the draft unpublished until
   the maintainer independently approves publication. The workflow does
   not replace existing releases or upload hand-built files.

## Verify the downloaded files

Obtain the expected source commit independently from the reviewed build.
Run this in a directory containing only the three packages, `SHA256SUMS`
and `SOURCE_COMMIT` with a current GitHub CLI and GNU checksum utilities.

```bash
set -euo pipefail
test "$(cat SOURCE_COMMIT)" = "$COMMIT"
sha256sum -c SHA256SUMS
for file in eq-launcher-*; do
  gh attestation verify "$file" --repo eq-p99-tools/eq-launcher \
    --signer-workflow eq-p99-tools/eq-launcher/.github/workflows/release.yml \
    --source-ref refs/heads/main --source-digest "$COMMIT" --deny-self-hosted-runners
done
```

The Windows build is unsigned. The Mac bundle is ad hoc signed and
unnotarized. Test native installation and launch on clean machines before
approving publication. GitHub build provenance does not supply a platform
code-signing certificate.

## Stable data and offline startup

The workflow builds from this checkout with `EQ_LAUNCHER_DATA_DIR` unset.
A fresh installation needs HTTPS for its first verified file list. Verify
the [separate stable release](https://github.com/eq-p99-tools/eq-launcher-data/tree/main/stable)
against the launcher key and minimum version (currently 2) using the
[data release checks](../tools/DATA_RELEASES.md). Check the next renewal
date before shipping.

For a separate build with an offline snapshot, record the exact data
commit and set `EQ_LAUNCHER_DATA_DIR` to the verified absolute `stable/`
path at build time. The four embedded files change the binary digest.
Recheck those binaries independently, including offline first launch and
rejection of expired metadata. No torrent descriptors are embedded.
