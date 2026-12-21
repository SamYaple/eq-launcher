"""Collect the license notices shipped with the locked Cargo dependency tree."""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import zlib

LOCAL = {"eq-launcher", "eq-install", "eq-torrent"}
TARGET = sys.argv[1]


def require(condition, message):
    if not condition:
        raise ValueError(message)


def regular(path):
    require(path.is_file() and not path.is_symlink(), "Unexpected notice file")
    return path.read_bytes()


def dependencies(repo):
    def cargo(cmd, *args):
        return subprocess.check_output(
            ["cargo", cmd, "--locked", "--offline", *args], cwd=repo, encoding="utf-8",
            env={**os.environ, "CARGO_NET_OFFLINE": "true", "CARGO_TERM_COLOR": "never"})

    metadata = json.loads(cargo("metadata", "--format-version", "1", "--filter-platform", TARGET))
    tree = cargo("tree", "-p", "eq-launcher", "--target", TARGET, "--edges", "normal,build",
                 "--prefix", "none", "--format", "{p}")
    keys = set()
    for line in tree.splitlines():
        match = re.match(r"^([\w.-]+) v(\S+)", line)
        require(match, "Unrecognized cargo tree output")
        keys.add(match.groups())
    packages = {}
    local = {}
    for pkg in metadata["packages"]:
        key = pkg["name"], pkg["version"]
        if key not in keys:
            continue
        if not pkg["source"]:
            require(key[0] in LOCAL, "Unexpected local dependency")
            local[key[0]] = key[1]
        else:
            require(pkg["source"] == "registry+https://github.com/rust-lang/crates.io-index"
                    and key not in packages and pkg["license"], "Unexpected or ambiguous dependency")
            packages[key] = pkg
    require(set(local) == LOCAL and len(packages)+len(local) == len(keys), "Incomplete Cargo tree")
    lines = ["EQ Launcher - Rust dependencies and bundled notices",
             f"eq-launcher {local['eq-launcher']} ({TARGET}), normal and build dependencies", ""]
    notices = []
    fallback = []
    templates = {}
    for (name, version), pkg in sorted(packages.items()):
        label = f"{name} {version}"
        license_id = pkg["license"]
        lines.append(f"{label}   |   {license_id}   |   https://crates.io/crates/{name}/{version}")
        directory = Path(pkg["manifest_path"]).parent
        own = False
        # Include nested notices for bundled fonts and vendored native code.
        for parent, dirs, files in os.walk(directory):
            dirs.sort()
            for file in sorted(files):
                if not re.search(r"(^|[-_.])(licen[cs]e|copying|copyright|notice|unlicense|ofl|ufl)([-_.]|$)", file, re.I) and file != "Hack-Regular.txt":
                    continue
                path = Path(parent)/file
                text = regular(path).decode("utf-8-sig").strip()
                if not text:
                    continue
                own |= path.parent == directory
                notices.extend(["", "---------------", label, path.relative_to(directory).as_posix(), text])
                if name == "anyhow" and file == "LICENSE-MIT":
                    templates["MIT"] = text
                if name == "zlib-rs" and file == "LICENSE":
                    templates["Zlib"] = text[text.index("This software is provided"):]
        if not own:
            # Apache-2.0 and BSL-1.0 texts are already reproduced in other
            # packages. Do not invent copyright dates or authorship claims.
            license_choice = next((item for item in ("Apache-2.0", "MIT", "BSL-1.0", "Zlib")
                                   if item in license_id), license_id)
            require(license_choice in {"Apache-2.0", "BSL-1.0", "MIT", "Zlib"},
                    f"Review missing notice for {label}")
            fallback.append(f"{label} | {license_choice} | Cargo authors: {', '.join(pkg['authors'])}")
    if fallback:
        lines.extend(["", "governor 0.10.4 (MIT)", "Copyright (c) 2023 Andreas Fuchs",
                      "https://github.com/boinkor-net/governor/blob/9f3a79dd47dd32acd589c562b8d4fefe99b93372/LICENSE"])
        lines.extend(["", "Packages without a top-level license file in their Cargo archive",
                      "Standard terms appear below. Crate-specific copyright notices may be absent.",
                      "Apache-2.0 is reproduced in anyhow/LICENSE-APACHE, BSL-1.0 in ryu/LICENSE-BOOST.",
                      "Font notices are included separately under epaint_default_fonts.", "", *fallback])
        for kind in ("MIT", "Zlib"):
            lines.extend(["", "Standard " + kind + " terms", templates[kind]])
    text = "\n".join([*lines, *notices, ""]).replace("\r\n", "\n")
    for fragment in ("Boost Software License", "Apache License", "fonts/UFL.txt",
                     "fonts/OFL.txt", "fonts/Hack-Regular.txt"):
        require(fragment in text, "Missing bundled notice " + fragment)
    print(f"{len(packages)} third-party packages, {len(fallback)} without top-level license files")
    return local["eq-launcher"], text.encode("utf-8")


if __name__ == "__main__":
    root = Path(__file__).resolve().parents[1]
    output = Path(sys.argv[2])
    output.mkdir(parents=True, exist_ok=False)
    version, notices = dependencies(root)
    commit = os.environ["EQ_LAUNCHER_COMMIT"]
    require(re.fullmatch("[0-9a-f]{40}", commit), "Bad checkout")
    require(os.environ["TAG"] == "v" + version, "Wrong tag")
    (output / "SOURCE_COMMIT").write_bytes((commit + "\n").encode())
    (output / "DEPENDENCIES.txt").write_bytes(notices)
    for name in ["LICENSE", "THIRD-PARTY-NOTICES.md", "README.md"]:
        shutil.copyfile(root / name, output / name)
    if TARGET == "x86_64-pc-windows-msvc":
        # A single text stream can be exported from the EXE without unpacking a ZIP.
        texts = [name.encode() + b"\n\n" + regular(output / name)
                 for name in ("LICENSE", "THIRD-PARTY-NOTICES.md", "DEPENDENCIES.txt")]
        licenses = b"\n\n".join(texts)
        (output / "licenses.txt").write_bytes(licenses)
        (output / "licenses.zlib").write_bytes(zlib.compress(licenses, level=9))
