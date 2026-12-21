### Play

* Play shows your EQ folder once. If you use a local MA Client build, its full path is under **More → MA Client options**.
* **Installation health** shows **Not yet verified** until you scan. After a scan, you’ll see how many files matched and how many differed. **Zones & packs only** means the scan covered those files.

### MA Client

* Downloads now allow extra time for larger files and slower connections. This fixes a timeout that could interrupt installation or updates after 25 seconds.
* MA Client 0.1.1 is available on Windows and for testing on Linux. Use **More → Refresh downloads** to check availability. Third-party clients can put your characters and accounts at risk.
* Install maps and graphics in **Zones & packs**. Play uses the graphics in your EQ folder and the default maps. MA Client 0.1.1 requires command-line options to select additional packs.

### Installation

* Extract the Windows ZIP and run `eq-launcher.exe`. On Linux, make the AppImage executable. On macOS, open the signed and notarized DMG and drag **EQ Launcher** into Applications. Titanium requires Wine on Linux and macOS.
* Choose an existing EQ folder or install Titanium from Internet Archive, local ISOs or CDs. If the five ISOs are together, select any one of them. Seeding is checked by default. Uncheck it during setup if you don’t want to share verified files over BitTorrent.

[Source](https://github.com/eq-p99-tools/eq-launcher/tree/COMMIT_HERE) · [Build and provenance](https://github.com/eq-p99-tools/eq-launcher/actions/runs/BUILD_HERE) · [Tests](https://github.com/eq-p99-tools/eq-launcher/actions/runs/TEST_HERE) · [Verify your download](https://github.com/eq-p99-tools/eq-launcher/blob/COMMIT_HERE/.github/RELEASE.md) · [Full changelog](https://github.com/eq-p99-tools/eq-launcher/compare/v0.1.0-rc.6...TAG_HERE)
