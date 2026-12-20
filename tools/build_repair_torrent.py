r"""Build offline, private v1 repair metadata with Python 3.10+.

Use a trusted, quiescent local source tree and an independently reviewed list
of exact paths. No discovery, publication, trackers, peer traffic or seeding.
The allowlist selects required data files. A path with multiple owners must
first be resolved into an unambiguous release manifest.

Use the synthetic donor from manifests/README.md. For this example, save
["core.dat", "classic.dat", "shared.dat", "luclin.dat"] in allow.json.

    python -B tools/build_repair_torrent.py --manifest manifests/demo.json \
        --source /tmp/donor --allowlist /tmp/allow.json --output /tmp/demo-3

Use one new output directory per immutable release, outside the donor and
repository. Keep the metadata and SHA-256 pin private. The pin covers the
whole .torrent file. Distribute a trusted pin separately from the metadata.
"""
import argparse
import hashlib
import json
import os
import re
import stat
from contextlib import contextmanager
from pathlib import Path

NAME = b"eq-repair"
TORRENT = "eq-repair.torrent"
PIECE = 256 * 1024
LIMIT = 16 * 1024 * 1024
ASSETS = set("s3d eqg wld dat dds tga bmp png jpg wav mp3 xmi eff lit zon ter mod lay emt".split())
# Deliberately narrower than local repair. No generic TXT or XML files.
TEXT_ASSETS = {"spells_us.txt", "eqstr_us.txt", "dbstr_us.txt"}
PRIVATE = re.compile(
    r"^(?:accounts?|backups?|cache|characters?|config|credentials?|eqclient|eqhost|"
    r"eqlog|launcher|logs?|passwords?|players?|private|profiles?|saved|screenshots?|"
    r"settings?|userdata|users?)(?:[._ -]|$)"
)
DEVICE = re.compile(r"con|prn|aux|nul|conin\$|conout\$|(?:com|lpt)[0-9]")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def local(path):
    path = Path(path)
    require(".." not in path.parts, "Parent references are not supported")
    if os.name == "nt":
        require(not path.drive.startswith("\\"), "Use a local drive")
        require(all(":" not in part for part in path.parts if part != path.anchor),
                "File streams are not supported")
    return path.absolute()


def directory(path):
    for part in (*reversed(path.parents), path):
        meta = part.lstat()
        require(stat.S_ISDIR(meta.st_mode) and not redirected(meta), "Unsafe directory")


def redirected(meta):
    return bool(getattr(meta, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT)


@contextmanager
def regular(path):
    directory(path.parent)
    meta = path.lstat()
    require(stat.S_ISREG(meta.st_mode) and not redirected(meta) and meta.st_nlink == 1,
            f"Expected an unlinked regular file: {path}")
    with path.open("rb") as stream:
        require(os.path.samestat(meta, os.fstat(stream.fileno())), "Input changed while opening")
        yield stream, meta
        after = path.lstat()
        require(os.path.samestat(meta, after) and meta.st_mtime_ns == after.st_mtime_ns
                and meta.st_size == after.st_size, "Input changed while reading")


def unique(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "Duplicate JSON key")
    return result


def read_json(path):
    with regular(local(path)) as (stream, meta):
        require(meta.st_size <= LIMIT, "Oversized JSON input")
        data = stream.read(LIMIT + 1)
        require(len(data) == meta.st_size, "JSON input changed")
    return json.loads(data.decode("utf-8"), object_pairs_hook=unique)


def safe_path(path):
    require(isinstance(path, str) and path.isascii() and len(path) <= 4096
            and path.count("/") < 32, "Expected a short portable ASCII path")
    for part in path.lower().split("/"):
        stem = part.partition(".")[0].rstrip(" ")
        require(0 < len(part) <= 255 and not part.startswith(".")
                and not part.endswith((" ", ".")) and not DEVICE.fullmatch(stem)
                and all(" " <= c <= "~" and c not in '<>:"\\|?*~' for c in part),
                f"Unsafe asset path: {path!r}")
        require(not PRIVATE.match(part) and part != "titanium.stock", "Private path refused")
    suffix = Path(path.lower()).suffix
    require(suffix[1:] in ASSETS or path.lower() in TEXT_ASSETS, f"Unsupported asset: {path}")


def select(doc, paths):
    require(isinstance(doc, dict) and type(doc.get("schema")) is int and doc["schema"] == 1
            and isinstance(doc.get("files"), list) and isinstance(doc.get("components"), list),
            "Expected a schema 1 manifest")
    owners = set()
    for component in doc["components"]:
        name = component.get("id") if isinstance(component, dict) else None
        require(isinstance(name, str) and re.fullmatch(r"[a-zA-Z0-9_.-]+", name)
                and name not in owners, "Invalid or duplicate component")
        owners.add(name)
    require(isinstance(paths, list) and paths, "Provide a nonempty array of exact paths")
    wanted = {}
    dirs = {}
    for path in paths:
        safe_path(path)
        key = path.lower()
        require(key not in wanted, "Duplicate or case-aliased path")
        wanted[key] = path
        for i, char in enumerate(path):
            if char == "/":
                prefix = path[:i]
                require(dirs.setdefault(prefix.lower(), prefix) == prefix, "Directory case collision")
    require(not dirs.keys() & wanted.keys(), "Asset is also a directory")
    files = {}
    for entry in doc["files"]:
        require(isinstance(entry, dict) and set(entry) == {"path", "component", "kind", "size", "sha256"}
                and isinstance(entry["path"], str), "Invalid manifest file entry")
        path = entry["path"]
        if path.lower() not in wanted:
            continue
        require(wanted[path.lower()] == path and path not in files, f"Ambiguous asset: {path}")
        require(isinstance(entry["component"], str) and entry["component"] in owners
                and entry["kind"] == "required", f"Expected a required asset: {path}")
        require(type(entry["size"]) is int and 0 <= entry["size"] < 2**64
                and isinstance(entry["sha256"], str) and re.fullmatch(r"[a-f0-9]{64}", entry["sha256"]),
                f"Invalid size or SHA-256: {path}")
        files[path] = entry
    require(len(files) == len(wanted), "Missing allowlisted path in manifest")
    return [files[path] for path in sorted(files)]


def encode(value):
    """Canonical bencoding for the small set of types used here."""
    if isinstance(value, bytes):
        return str(len(value)).encode() + b":" + value
    if type(value) is int:
        return b"i%d" % value + b"e"
    if isinstance(value, list):
        return b"l" + b"".join(map(encode, value)) + b"e"
    if isinstance(value, dict):
        return b"d" + b"".join(encode(k) + encode(value[k]) for k in sorted(value)) + b"e"
    raise TypeError("Unexpected metainfo type")


def pieces(root, files):
    # BitTorrent v1 hashes a single concatenated stream, including pieces
    # spanning several files. SHA-256 verifies each complete input separately.
    piece = hashlib.sha1(usedforsecurity=False)
    used = 0
    hashes = bytearray()
    for entry in files:
        path = root / entry["path"]
        if os.name == "nt":
            current = root
            for part in entry["path"].split("/"):
                current /= part
                meta = current.lstat()
                require(not redirected(meta) and not meta.st_file_attributes &
                        (stat.FILE_ATTRIBUTE_HIDDEN | stat.FILE_ATTRIBUTE_SYSTEM),
                        "Hidden, redirected or system asset refused")
        digest = hashlib.sha256()
        with regular(path) as (stream, meta):
            remaining = entry["size"]
            require(meta.st_size == remaining, f"Wrong size: {entry['path']}")
            while remaining:
                block = stream.read(min(PIECE - used, remaining))
                require(block, "Unexpected end of asset")
                digest.update(block)
                piece.update(block)
                remaining -= len(block)
                used += len(block)
                if used == PIECE:
                    hashes.extend(piece.digest())
                    piece = hashlib.sha1(usedforsecurity=False)
                    used = 0
            require(not stream.read(1) and digest.hexdigest() == entry["sha256"],
                    f"SHA-256 mismatch: {entry['path']}")
    if used:
        hashes.extend(piece.digest())
    return bytes(hashes)


def build(manifest, source, allowlist, output):
    root, destination = local(source), local(output)
    directory(root)
    directory(destination.parent)
    require(not destination.is_relative_to(root), "Keep release outputs outside the source")
    require(not os.path.lexists(destination), "Choose a new output directory")
    files = select(read_json(manifest), read_json(allowlist))
    total = sum(f["size"] for f in files)
    count = (total + PIECE - 1) // PIECE
    require(0 < count <= LIMIT // 20, "Empty or oversized torrent")
    info = {
        b"name": NAME,
        b"private": 1,
        b"piece length": PIECE,
        b"files": [{b"length": f["size"], b"path": f["path"].encode("ascii").split(b"/")}
                   for f in files],
        b"pieces": b"",
    }
    metadata = {b"info": info}
    require(len(encode(metadata)) + count * 20 + len(str(count * 20)) - 1 <= LIMIT,
            "Metainfo exceeds 16 MiB")
    info[b"pieces"] = pieces(root, files)
    require(len(info[b"pieces"]) == count * 20, "Piece count mismatch")
    data = encode(metadata)
    pin = hashlib.sha256(data).hexdigest()
    # Only create outputs after all source bytes pass. Exclusive creation
    # leaves existing releases intact, including on a concurrent build.
    destination.mkdir(mode=0o700)
    with (destination / TORRENT).open("xb") as stream:
        stream.write(data)
    with (destination / (TORRENT + ".sha256")).open("xb") as stream:
        stream.write(f"{pin}  {TORRENT}\n".encode("ascii"))
    return pin


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--manifest", type=Path, required=True, help="Schema 1 manifest")
    parser.add_argument("--source", type=Path, required=True, help="Local donor directory")
    parser.add_argument("--allowlist", type=Path, required=True, help="JSON array of asset paths")
    parser.add_argument("--output", type=Path, required=True, help="New release directory")
    args = parser.parse_args()
    try:
        print(build(**vars(args)))
    except (OSError, ValueError, RecursionError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
