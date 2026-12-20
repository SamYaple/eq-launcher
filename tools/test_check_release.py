"""Synthetic offline tests. No production builds, secrets or network required."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("check_release.py")
WINDOWS = "x86_64-pc-windows-msvc"
LINUX = "x86_64-unknown-linux-gnu"


def sha(data):
    return hashlib.sha256(data).hexdigest()


def executable(target):
    # Small header samples only. These bytes are never executed.
    if target == WINDOWS:
        return b"MZ".ljust(60, b"\0") + b"\x40\0\0\0" + (
            b"PE\0\0\x64\x86".ljust(22, b"\0") + b"\x02\0\x0b\x02"
        )
    return b"\x7fELF\x02\x01\x01".ljust(16, b"\0") + b"\x03\0\x3e\0".ljust(48, b"\0")


class CheckRelease(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.assets = self.root / "draft"
        self.assets.mkdir()
        self.record = self.root / "trusted.json"
        self.sums = self.assets / "SHA256SUMS"
        self.commit = "abcde" * 8
        self.args = ["--tag", "v0.1.0", "--version", "0.1.0", "--run-id", "123",
                     "--commit", self.commit, "--target", WINDOWS]
        self.win = self.assets / f"eq-launcher-v0.1.0-{WINDOWS}.exe"
        self.win.write_bytes(executable(WINDOWS))
        (self.assets / "LICENSE").write_bytes(b"license\n")
        (self.assets / "THIRD-PARTY-NOTICES.md").write_bytes(b"notices\n")
        (self.assets / "SOURCE_COMMIT").write_bytes((self.commit + "\n").encode())
        self.checksums(self.win)

    def checksums(self, *files):
        self.sums.write_bytes(b"".join(
            f"{sha(p.read_bytes())}  {p.name}\n".encode() for p in files))

    def call(self, *flags, valid=False):
        p = subprocess.run([sys.executable, "-I", "-B", str(SCRIPT), str(self.assets),
                            *self.args, *flags], capture_output=True)
        self.assertEqual(p.returncode, 0 if valid else 1, p.stderr)
        if not valid:
            self.assertIn(b"Release check failed", p.stderr)
        return p.stdout

    def pinned(self):
        raw = self.call("--record", valid=True)
        self.record.write_bytes(raw)
        return ["--provenance", str(self.record), "--provenance-sha256", sha(raw)]

    def test_both_platforms(self):
        linux = self.assets / f"eq-launcher-v0.1.0-{LINUX}"
        linux.write_bytes(executable(LINUX))
        self.args += ["--target", LINUX]
        self.checksums(self.win, linux, self.assets / "SOURCE_COMMIT", self.assets / "LICENSE")
        flags = self.pinned()
        self.call(*flags, valid=True)
        data = json.loads(self.record.read_bytes())
        self.assertEqual(data["repository"], "eq-p99-tools/eq-launcher")
        self.assertEqual(data["run_id"], "123")
        self.assertEqual(len(data["files"]), 4)
        self.assertEqual(data["assets"][0], {
            "name": self.win.name, "target": WINDOWS, "size": self.win.stat().st_size,
            "sha256": sha(self.win.read_bytes())})
        self.args = self.args[:-2]
        self.call(*flags)

    def test_ma_windows_only(self):
        self.args += ["--product", "eq-client"]
        self.call("--record")
        win = self.win.rename(self.assets / f"eq-client-v0.1.0-{WINDOWS}.exe")
        self.checksums(win)
        self.call(*self.pinned(), valid=True)

    def test_coordinated_replacement(self):
        flags = self.pinned()
        original = self.win.read_bytes()
        for substitute in (original[:5] + b"X" + original[6:], original + b"extra"):
            self.win.write_bytes(substitute)
            self.checksums(self.win)
            self.call(*flags)
        self.win.write_bytes(original)
        self.checksums(self.win)
        (self.assets / "LICENSE").write_bytes(b"different\n")
        self.call(*flags)

    def test_wrong_identity_or_pin(self):
        flags = self.pinned()
        self.call(*flags[:-2])
        self.call(*flags[:-1], "0" * 64)
        self.call(*flags, "--target", WINDOWS)
        for index, value in [(1, "v0.1.1"), (3, "0.1.0/other"), (5, "124"), (7, "d" * 40)]:
            original = self.args[index]
            self.args[index] = value
            self.call(*flags)
            self.args[index] = original
        self.record.write_bytes(self.record.read_bytes().replace(b'"123"', b'"124"'))
        self.call(*flags)
        self.call(*flags[:-1], sha(self.record.read_bytes()))

    def test_bad_layout_and_headers(self):
        extra = self.assets / ".extra"
        extra.write_bytes(b"x")
        self.call("--record")
        extra.unlink()
        notice = self.assets / "THIRD-PARTY-NOTICES.md"
        notice.unlink()
        self.call("--record")
        notice.mkdir()
        self.call("--record")
        notice.rmdir()
        notice.write_bytes(b"x")
        for invalid in (b"", executable(LINUX), b"MZonly", executable(WINDOWS)[:-2]):
            self.win.write_bytes(invalid)
            self.checksums(self.win)
            self.call("--record")

    def test_metadata_syntax(self):
        raw = self.sums.read_bytes()
        for invalid in (raw + raw, raw[:-1], raw[:-1] + b"\r\n", raw.replace(b"  ", b" "),
                        raw.upper(), raw.replace(b"eq-", b"../eq-"), b"0" * 64 + raw[64:]):
            self.sums.write_bytes(invalid)
            self.call("--record")
        self.checksums(self.assets / "LICENSE")
        self.call("--record")
        self.checksums(self.win)
        (self.assets / "SOURCE_COMMIT").write_bytes(self.commit.encode())
        self.call("--record")

    def test_hard_link(self):
        os.link(self.win, self.root / "duplicate")
        self.call("--record")

    def test_symbolic_link(self):
        original = self.win.rename(self.root / "binary")
        try:
            self.win.symlink_to(original)
        except OSError as error:
            self.skipTest(f"symlinks unavailable: {error}")
        self.call("--record")


if __name__ == "__main__":
    unittest.main()
