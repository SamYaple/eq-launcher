## EQ Launcher TAG_HERE

Use a spare game folder and media you are authorized to install. No game, game client, login proxy or account data is bundled.

| Download | Getting started |
| --- | --- |
| Windows x64 ZIP | Extract the ZIP and open the Authenticode-signed `eq-launcher.exe`. |
| Linux x64 AppImage | On Ubuntu 22.04 or a compatible system, mark the AppImage executable and run it. If FUSE is unavailable, try `--appimage-extract-and-run`. |
| macOS universal DMG | For Intel and Apple silicon. Mount the image and copy EQ Launcher to Applications. Signed with Developer ID and notarized by Apple. The DMG includes its notarization ticket. |

### What to try

- Install Titanium from local ISOs, mounted discs or Internet Archive. Review the destination, selected content and free space before downloading.
- Verify an existing installation. Check the proposed changes and cancel once before approving a repair. Unlisted files are left alone.
- Install EQ Classic HD and Highres 4X HD. Switch Titanium to one pack, try the other, then clear the selection to restore the originals.
- With a matching MA Client build, try both graphics pack orders on Play. The last pack has priority. Check that restarting the launcher remembers your map and graphics choices separately.
- Check that the launcher returns to Play after a restart. Review the optional seeding choice during setup. Seeding is initially checked and shares verified files over public BitTorrent.

### Compatibility

- Titanium runs directly on Windows. Linux and macOS require a compatible Wine installation. Real game launches under Wine and physical CD drives still need testing.
- MA Client and P99 Login Proxy downloads depend on the signed package list for your system. Use **More → Refresh downloads** to check the current list.
- MA Client 0.1.0 predates the pack controls. Use a matching build for these tests. Third-party clients carry risks to characters and accounts.
- On a shared installation, keep the original graphics backups in place. MA Client checks them even when its graphics selection is empty.
- First use needs HTTPS for signed metadata. Install optional packs over HTTPS and review any torrent repairs before applying them.

### Check the download

Compare the package to `SHA256SUMS`. You can also verify provenance with `gh attestation verify <download> --repo eq-p99-tools/eq-launcher`.

Compare the GitHub Actions source commit with `SOURCE_COMMIT`. Follow the [verification instructions](https://github.com/eq-p99-tools/eq-launcher/blob/COMMIT_HERE/.github/RELEASE.md) to check the tag and pinned shared workflow.

[Source](https://github.com/eq-p99-tools/eq-launcher/tree/COMMIT_HERE) · [Build](https://github.com/eq-p99-tools/eq-launcher/actions/runs/BUILD_HERE) · [Tests](https://github.com/eq-p99-tools/eq-launcher/actions/runs/TEST_HERE)

Report the operating system, step, expected result and observed result. Please remove identifying paths and account information. Do not attach game files or proxy settings.
