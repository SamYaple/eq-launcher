"""Run offline with python -B -m unittest discover -s tools."""
import hashlib
import json
import os
import tempfile
import unittest
from pathlib import Path

import build_repair_torrent as release


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name).resolve()
        self.source = self.base / "source"
        self.source.mkdir()
        self.manifest = self.base / "manifest.json"
        self.allow = self.base / "allow.json"
        self.out = self.base / "release"
        self.doc = {
            "schema": 1, "generation": "titanium", "revision": "synthetic-1",
            "profiles": [{"id": "classic", "executable": "native", "server": "eqemu",
                          "components": ["classic"]}],
            "components": [{"id": "classic"}], "files": [],
        }

    def asset(self, name, data):
        path = self.source / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
        self.doc["files"].append({
            "path": name, "size": len(data), "sha256": hashlib.sha256(data).hexdigest(),
            "kind": "required", "component": "classic",
        })
        return path

    def build(self, names, out=None):
        self.manifest.write_text(json.dumps(self.doc), encoding="utf-8")
        self.allow.write_text(json.dumps(names), encoding="utf-8")
        return release.build(self.manifest, self.source, self.allow, out or self.out)

    def test_exact_metainfo_spans_files_and_is_reproducible(self):
        self.asset("b/file.dat", b"bc")
        self.asset("a.dat", b"a" * 262143)
        self.asset("zero.dat", b"")
        self.asset("eqhost.txt", b"omit").unlink()  # never opened
        names = ["zero.dat", "b/file.dat", "a.dat"]
        pin = self.build(names)
        hashes = (hashlib.sha1(b"a" * 262143 + b"b", usedforsecurity=False).digest()
                  + hashlib.sha1(b"c", usedforsecurity=False).digest())
        expected = (b"d4:infod5:filesld6:lengthi262143e4:pathl5:a.datee"
                    b"d6:lengthi2e4:pathl1:b8:file.datee"
                    b"d6:lengthi0e4:pathl8:zero.dateee"
                    b"4:name9:eq-repair12:piece lengthi262144e6:pieces40:"
                    + hashes + b"7:privatei1eee")
        self.assertEqual((self.out / "eq-repair.torrent").read_bytes(), expected)
        self.assertEqual(pin, hashlib.sha256(expected).hexdigest())
        self.assertEqual((self.out / "eq-repair.torrent.sha256").read_bytes(),
                         (pin + "  eq-repair.torrent\n").encode())
        self.doc["files"].reverse()
        self.assertEqual(pin, self.build(names[::-1], self.base / "again"))
        with self.assertRaises(ValueError):
            self.build(names)
        self.assertEqual((self.out / "eq-repair.torrent").read_bytes(), expected)

    def test_demo_manifest_and_explicit_selection(self):
        self.doc = json.loads((Path(__file__).resolve().parents[1] / "manifests" / "demo.json")
                              .read_text(encoding="utf-8"))
        names = ["classic.dat", "core.dat", "shared.dat", "luclin.dat"]
        for name in names:
            (self.source / name).write_bytes(name.encode())
        self.build(names)
        data = (self.out / "eq-repair.torrent").read_bytes()
        self.assertIn(b"8:core.dat", data)
        self.assertNotIn(b"demo.dds", data)
        self.assertNotIn(b"maps/", data)

    def test_no_extra_hash_for_exact_piece(self):
        data = b"x" * 262144
        self.asset("a.dat", data)
        self.build(["a.dat"])
        self.assertIn(b"6:pieces20:" + hashlib.sha1(data, usedforsecurity=False).digest(),
                      (self.out / "eq-repair.torrent").read_bytes())

    def test_invalid_selection_or_corruption_creates_no_output(self):
        path = self.asset("a.dat", b"abc")
        for names in ([], ["missing.dat"], ["a.dat", "a.dat"], ["A.dat"], ["a.dat", "A.dat"],
                      ["a.dat", "a.dat/sub.dat"], ["dir/a.dat", "DIR/b.dat"]):
            with self.subTest(names=names), self.assertRaises(ValueError):
                self.build(names)
        for bad in (b"xyz", b"extra", b""):
            path.write_bytes(bad)
            with self.assertRaises(ValueError):
                self.build(["a.dat"])
        path.write_bytes(b"abc")
        file = self.doc["files"][0]
        for change in ({"kind": "skin"}, {"kind": "map"}, {"size": True}, {"size": -1},
                       {"component": "unknown"}, {"sha256": "F" * 64}, {"extra": "1"}):
            self.doc["files"] = [dict(file, **change)]
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.build(["a.dat"])
        self.doc["files"] = [file, file]
        with self.assertRaises(ValueError):
            self.build(["a.dat"])
        self.assertFalse(self.out.exists())

    def test_private_paths_and_nonportable_names_are_ineligible(self):
        for path in ("eqgame.exe", "dsetup.dll", "eqclient.ini", "EqHost.txt", "settings.xml",
                     "Logs/test.dat", "USERDATA/data.dat", "screenshots/pic.png",
                     "folder/credentials.dat", "Titanium.stock/zone.eqg", ".hidden/a.dat",
                     "x/.test.dat", ".eq-launcher-graphics/a.dds", "a/../b.dat",
                     "AUX.dat", "COM1.dat", "c:/a.dat", "/a.dat", r"x\a.dat", "a//b.dat",
                     "a.dat:stream.dat", "LONGNA~1.dat", "x./a.dat", "é.dat", "K.dat",
                     "x/" * 32 + "a.dat", "dat"):
            with self.subTest(path=path), self.assertRaises(ValueError):
                release.safe_path(path)

    def test_never_writes_to_source_or_follows_linked_assets(self):
        path = self.asset("a.dat", b"abc")
        with self.assertRaises(ValueError):
            self.build(["a.dat"], self.source / "release")
        self.assertFalse((self.source / "release").exists())
        os.link(path, self.base / "other.dat")
        with self.assertRaises(ValueError):
            self.build(["a.dat"])
        self.assertFalse(self.out.exists())

    def test_directory_symlink_is_rejected(self):
        path = self.asset("sub/a.dat", b"abc")
        hidden = self.base / "outside"
        path.parent.rename(hidden)
        try:
            path.parent.symlink_to(hidden, target_is_directory=True)
        except OSError as exc:
            self.skipTest(f"Cannot create a symlink on this system: {exc}")
        with self.assertRaises(ValueError):
            self.build(["sub/a.dat"])
        self.assertFalse(self.out.exists())

    def test_bad_inputs_and_zero_total(self):
        self.asset("a.dat", b"")
        with self.assertRaises(ValueError):
            self.build(["a.dat"])
        self.doc["files"][0]["size"] = 2**63
        with self.assertRaisesRegex(ValueError, "oversized"):
            self.build(["a.dat"])
        self.manifest.write_text('{"schema":1,"schema":2}', encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "Duplicate"):
            release.read_json(self.manifest)
        self.assertFalse(self.out.exists())


if __name__ == "__main__":
    unittest.main()
