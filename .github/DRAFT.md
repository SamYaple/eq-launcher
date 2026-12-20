## EQ Launcher TAG_HERE

Use a spare game folder and media you are authorized to install. No game, game client, login proxy or account data is bundled.

| Download | Getting started |
| --- | --- |
| Windows x64 ZIP | Extract the ZIP and open `eq-launcher.exe`. The executable is unsigned. |
| Linux x64 AppImage | On Ubuntu 22.04 or a compatible system, mark the AppImage executable and run it. If FUSE is unavailable, try `--appimage-extract-and-run`. |
| macOS universal DMG | For Intel and Apple silicon. Mount the image and copy EQ Launcher to Applications. Signed with Developer ID and notarized by Apple. The DMG includes its notarization ticket. |

### What to try

- Install Titanium from local ISOs, mounted discs or Internet Archive. Review the destination, selected content and free space before downloading.
- Verify an existing installation. Check the proposed changes and cancel once before approving a repair. Unlisted files are left alone.
- Add HTTPS packs and switch clients. Verify files also checks recognized proxy and MA Client versions on supported platforms.
- Check that the launcher returns to Play after a restart. Review the optional seeding choice during setup. Seeding is initially checked and shares verified files over public BitTorrent.

### Compatibility

- Titanium runs directly on Windows. Linux and macOS require a compatible Wine installation. Real game launches under Wine and physical CD drives still need testing.
- Windows supports managed MA Client installation and update prompts. Linux and macOS currently require a compatible local client. Third-party clients carry risks to characters and accounts.
- Optional P99 Login Proxy setup is available on Windows and Linux x64. Mac integration is pending a compatible proxy release.
- First use needs HTTPS for signed metadata. Some graphics packs only have torrent repair sources. The launcher does not update itself.

### Check the download

Compare the package to `SHA256SUMS`. You can also verify provenance with `gh attestation verify <download> --repo eq-p99-tools/eq-launcher`.

Compare the GitHub Actions source commit with `SOURCE_COMMIT`. Follow the [verification instructions](https://github.com/eq-p99-tools/eq-launcher/blob/COMMIT_HERE/.github/RELEASE.md) to check the tag and pinned shared workflow.

[Source](https://github.com/eq-p99-tools/eq-launcher/tree/COMMIT_HERE) · [Build](https://github.com/eq-p99-tools/eq-launcher/actions/runs/BUILD_HERE) · [Tests](https://github.com/eq-p99-tools/eq-launcher/actions/runs/TEST_HERE)

Report the operating system, step, expected result and observed result. Please remove identifying paths and account information. Do not attach game files or proxy settings.
