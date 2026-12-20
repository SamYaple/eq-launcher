"""Exercise the unsigned launcher index CLI with synthetic headers only."""
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import time
import unittest
import zipfile

SCRIPT = Path(__file__).with_name("launcher_index.py")
COMMIT = "a1" * 20
SOURCE = (COMMIT + "\n").encode()
RELEASE = "0.1.0-rc.2"
WINDOWS = (b"MZ".ljust(60, b"\0") + b"\x40\0\0\0" +
           b"PE\0\0\x64\x86".ljust(22, b"\0") + b"\x02\0\x0b\x02")
LINUX = b"\x7fELF\x02\x01\x01\0AI\x02".ljust(16, b"\0") + b"\x03\0\x3e\0".ljust(48, b"\0")
DMG = b"koly".ljust(512, b"\0")
CPUS = (0x01000007, 0x0100000C)
MAC = (struct.pack(">II", 0xCAFEBABE, 2) +
       b"".join(struct.pack(">IIIII", cpu, 0, 48 + 32 * i, 32, 0) for i, cpu in enumerate(CPUS)) +
       b"".join(struct.pack("<IIII", 0xFEEDFACF, cpu, 0, 2).ljust(32, b"\0") for cpu in CPUS))


def sha(data):
    return hashlib.sha256(data).hexdigest()


class LauncherIndex(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.files = self.root / "release"
        self.files.mkdir()
        self.mac = self.root / "eq-launcher"
        self.mac.write_bytes(MAC)
        self.output = self.root / "launcher-index.json"
        self.sums = self.files / "SHA256SUMS"
        self.source = self.files / "SOURCE_COMMIT"
        self.source.write_bytes(SOURCE)
        self.assets = [self.files / f"eq-launcher-v{RELEASE}-{suffix}" for suffix in
                       ("windows-x64.zip", "linux-x64.AppImage", "macos-universal.dmg")]
        self.windows_zip()
        self.assets[1].write_bytes(LINUX)
        self.assets[2].write_bytes(DMG)
        self.checksums()

    def windows_zip(self, executable=WINDOWS, source=SOURCE, extra=False):
        with zipfile.ZipFile(self.assets[0], "w", zipfile.ZIP_DEFLATED) as archive:
            archive.writestr("eq-launcher.exe", executable)
            archive.writestr("SOURCE_COMMIT", source)
            for name in ("LICENSE", "README.md", "DEPENDENCIES.txt", "THIRD-PARTY-NOTICES.md"):
                archive.writestr(name, "test")
            if extra:
                archive.writestr("../extra", "test")

    def checksums(self):
        self.sums.write_bytes(b"".join(
            f"{sha(path.read_bytes())}  {path.name}\n".encode() for path in self.assets))

    def call(self, *, valid=False, release=RELEASE, commit=COMMIT, version="11", channel="preview"):
        result = subprocess.run(
            [sys.executable, "-I", "-B", SCRIPT, self.files, "--release", release, "--commit", commit,
             "--version", version, "--channel", channel, "--mac-executable", self.mac,
             "--output", self.output], capture_output=True)
        if valid:
            self.assertEqual(result.returncode, 0, result.stderr)
            return json.loads(self.output.read_bytes())
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn(b"Launcher index failed", result.stderr)
        self.assertFalse(self.output.exists())

    def test_exact_index_and_payload_digests(self):
        before = int(time.time()) - 300
        result = self.call(valid=True)
        issued = result["issued_at"]
        self.assertLessEqual(before, issued)
        self.assertLessEqual(issued, int(time.time()) - 300)
        entries = [dict(name=p.name, size=p.stat().st_size, sha256=sha(p.read_bytes()),
                        executable_sha256=sha(inner))
                   for p, inner in zip(self.assets, (WINDOWS, LINUX, MAC))]
        self.assertEqual(result, dict(schema=1, key_id="launcher-2026-12", version=11,
                                      issued_at=issued, expires_at=issued + 30 * 86400,
                                      channel="preview", release=RELEASE, commit=COMMIT,
                                      assets=entries))
        self.assertEqual(len(list(self.files.iterdir())), 5)

    def test_stable_and_index_bounds(self):
        for version in ("0", "-1", "18446744073709551616", "1_2"):
            self.call(version=version)
        self.call(channel="stable")
        self.assets = [asset.rename(asset.with_name(asset.name.replace(RELEASE, "0.1.0")))
                       for asset in self.assets]
        self.checksums()
        result = self.call(channel="stable", release="0.1.0", version="18446744073709551615",
                           valid=True)
        self.assertEqual(result["version"], 2**64 - 1)

    def test_exact_asset_set_checksums_source_and_identity(self):
        self.call(release="0.1.0-rc.3")
        self.call(commit="b" * 40)
        extra = self.files / "extra"
        extra.write_bytes(b"unexpected")
        self.call()
        extra.unlink()
        self.source.unlink()
        self.call()
        self.source.write_bytes(SOURCE.rstrip())
        self.call()
        self.source.write_bytes(SOURCE)
        exact = self.sums.read_bytes()
        for invalid in (exact.rstrip(), exact + exact, exact.replace(b"  ", b" *")):
            self.sums.write_bytes(invalid)
            self.call()
        self.sums.write_bytes(exact)
        self.assets[1].write_bytes(LINUX + b"changed")
        self.call()

    def test_swapped_platforms_even_with_recomputed_checksums(self):
        self.assets[1].write_bytes(DMG)
        self.assets[2].write_bytes(LINUX)
        self.checksums()
        self.call()
        self.assets[1].write_bytes(LINUX)
        self.checksums()
        self.call()
        self.assets[2].write_bytes(DMG)
        self.checksums()
        self.mac.write_bytes(WINDOWS)
        self.call()

    def test_windows_inner_checks(self):
        for params in (dict(executable=LINUX), dict(source=b"b" * 40 + b"\n"), dict(extra=True)):
            self.windows_zip(**params)
            self.checksums()
            self.call()


if __name__ == "__main__":
    unittest.main()
