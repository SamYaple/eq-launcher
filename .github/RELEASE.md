# Verify a launcher release draft

## Desktop packages

[Desktop packages](workflows/packages.yml) builds the Windows ZIP, Linux
AppImage and universal macOS DMG. Run it manually or include `[packages]`
in the commit message on a listed branch. Update the workflow tag together
with the workspace version. The four native jobs use the checked-out
commit and lockfile, verify their version strings and collect notices.
The Mac job joins both native executables and verifies the mounted DMG.
The final job binds the three packaged files to GitHub build provenance.
This workflow has no permission to create tags or publish releases.

Use the `reviewed-desktop-packages` artifact from the successful run.
Check its `SOURCE_COMMIT` against the reviewed revision. Verify each file
and the source repository before attaching them to a draft.

```bash
sha256sum -c SHA256SUMS
for file in eq-launcher-*; do
  gh attestation verify "$file" --repo eq-p99-tools/eq-launcher \
    --signer-workflow eq-p99-tools/eq-launcher/.github/workflows/packages.yml
done
```

The Windows build is unsigned. The Mac bundle is ad hoc signed and
unnotarized. Test native installation and launch on clean machines before
approving publication. Keep the release in draft while acceptance is pending.

## Raw executable checks

The [manual workflow](workflows/release.yml) creates temporary Actions
artifacts only. It has read-only repository access. It does not create
tags, publish files, sign executables or issue attestations.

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

## Before dispatch

- Require reviewed changes on protected `main`, including workflow changes.
  The workflow checks the protected ref and expected commit. Review approvals
  and the protection policy remain the maintainer's responsibility.
- Check the root `LICENSE` and `THIRD-PARTY-NOTICES.md`. Desktop package
  builds also use `tools/package_notices.py` to collect dependency notices.
  The workflow checks their presence and preserves bytes. It cannot assess
  license coverage.
- Use **Verify release draft** on `main`. Enter the full reviewed commit
  and the proposed Cargo version prefixed with `v`, such as `v0.1.0`.
  An existing tag must already resolve to that commit. For retries rerun
  all jobs, since each attempt has distinct artifact names.

## After a successful run

Use only the `draft-N` artifact from the attempt that passed **verify**.
It contains raw Windows and Linux launchers, `SOURCE_COMMIT`, both notices
and `SHA256SUMS`. Preserve the separate `build-record-N` JSON and its
independent SHA-256 from the verified run summary. The record binds the
expected workflow, commit, run, targets and exact draft bytes. It does not certify
signing, review or reproducibility.

To recheck a clean, extracted draft, substitute the actual values from the
reviewed source and trusted run. Use the checker from that same commit.

```bash
python3 -I tools/check_release.py draft --tag v0.1.0 --version 0.1.0 \
  --commit "$COMMIT" --run-id "$RUN_ID" \
  --target x86_64-pc-windows-msvc --target x86_64-unknown-linux-gnu \
  --provenance build-record.json --provenance-sha256 "$PIN"
```

Actions archives can lose the Linux execute bit. Restore it after verification.
The smoke test checks `--version` outside the checkout. Before distribution,
test GUI startup and recovery on clean machines, verify the source tag again,
and establish independent provenance and publication controls.
