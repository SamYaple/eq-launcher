# Build and review desktop releases

Only a new protected version tag starts the [release workflow](workflows/release.yml).
Merges run CI. The tag is public immediately and the release stays a draft.
Review the [shared release workflows](https://github.com/eq-p99-tools/release-workflows)
and pin validation, signing and drafting to the same full commit.

1. Update the workspace version, lockfile and
   [release notes](DRAFT.md) together. Verify the signed data expiry
   dates and notices. Push a new protected `vX.Y.Z` or `vX.Y.Z-rc.N` tag
   matching the version on a reviewed main commit with passing CI.
2. The workflow checks the selected revision and builds from the lockfile
   on Windows, Linux, Apple silicon and Intel Mac runners. Every native
   binary must report its source commit, target and version. Both Mac
   builds go into one DMG. The packaging scripts check the final contents.
3. The verification job downloads these packages, computes SHA-256 and
   issues GitHub build attestations. Only the draft job has repository
   write permission. It checks the source revision, the main CI result
   and all file attestations before creating a new unpublished draft.
   It compares each hosted file digest to the same run's artifact.
4. Use the URL in the workflow summary to review the draft. Check the
   source SHA, notes and all downloads. Keep the draft unpublished until
   the maintainer independently approves publication. The workflow does
   not replace existing releases or upload hand-built files.

## Verify the downloaded files

Obtain COMMIT and TAG independently from the reviewed build. Use the
shared workflow pin at that commit for WORKFLOW_SHA. For RC1 use its
original workflow and main source ref instead.
Run this in a directory containing only the three packages, `SHA256SUMS`
and `SOURCE_COMMIT` with a current GitHub CLI and GNU checksum utilities.

```bash
set -euo pipefail
test "$(cat SOURCE_COMMIT)" = "$COMMIT"
sha256sum -c SHA256SUMS
for file in eq-launcher-*; do
  gh attestation verify "$file" --repo eq-p99-tools/eq-launcher \
    --signer-workflow eq-p99-tools/release-workflows/.github/workflows/draft.yml \
    --signer-digest "$WORKFLOW_SHA" --source-ref "refs/tags/$TAG" \
    --source-digest "$COMMIT" --deny-self-hosted-runners
done
```

Windows builds are unsigned. Tagged Mac builds require signing and notarization.
The release notes record the signing choice. Test installation and launch
on clean machines before approving publication. GitHub provenance identifies
the build and its source. Apple signing verifies the developer's identity.

## Mac signing and notarization

Review the exact source revision, shared workflow pin and signing scripts
before pushing the release tag. Signing starts automatically. A maintainer
separately reviews the resulting draft before publication.

Configure `macos-signing` in each participating repository. Limit deployments
to protected version tags (`v*.*.*` for the launcher). Restrict tag creation
to the release owner and block updates and deletions. Keep signing material
in this environment only. Anyone who can create a matching tag can run
the signing workflow from that tag with access to the shared identity.

| Environment secret | Value |
| --- | --- |
| `MACOS_CERTIFICATE_P12_BASE64` | Single-line Base64 of the password-protected Developer ID Application identity, including its private key |
| `MACOS_CERTIFICATE_PASSWORD` | Password for the PKCS#12 file |
| `APPLE_API_KEY_P8_BASE64` | Single-line Base64 of the App Store Connect team API private key |

Set the environment variables `APPLE_TEAM_ID`, `APPLE_API_KEY_ID` and
`APPLE_API_ISSUER_ID` to the developer team ID, API key ID and issuer UUID.
Retain an encrypted backup of the identity and API key outside GitHub. Use
the [Apple certificate instructions](https://developer.apple.com/help/account/certificates/create-developer-id-certificates/)
and [team API key instructions](https://developer.apple.com/help/app-store-connect/get-started/app-store-connect-api/).

The macOS job imports the identity into a temporary keychain, signs both
architectures with hardened runtime, signs the DMG, submits it to Apple,
staples the accepted ticket and checks Gatekeeper. Missing inputs or failed
checks stop the signed run. Only the tested final DMG is attested.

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
