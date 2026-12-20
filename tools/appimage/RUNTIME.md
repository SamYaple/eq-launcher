# AppImage runtime and relinking

This image includes the [AppImage type 2 runtime](https://github.com/AppImage/type2-runtime/tree/20251108)
from commit `dd6cebedcbddde9c82f89b011e8e1d40b6e43868`. The MIT license for
the runtime code is in `LICENSE` and `runtime-copyright.txt`. Its statically
linked components retain their own terms. The launcher is a separate
executable in `usr/bin/eq-launcher`.

* The runtime includes libfuse 3.15.0 under GNU LGPL 2.1. See
  `libfuse-LICENSE`, `libfuse-LGPL2.txt` and `libfuse-AUTHORS`.
  AppImage upstream [modified lib/mount.c on 2024-11-24](https://github.com/AppImage/type2-runtime/commit/f5636118e0d8645e7f572771b5ac98b6da931f95)
  to take the fusermount helper from `FUSERMOUNT_PROG`. The runtime source
  includes that change as `patches/libfuse/mount.c.diff`. The original
  libfuse source archive includes its own license files for the other tools.
* The accompanying notices cover squashfuse 0.5.2, zstd 1.5.6, zlib 1.3.1,
  musl 1.2.5 and mimalloc 2.1.7. The runtime build uses Alpine Linux 3.21.

You may modify this runtime for personal use and reverse engineer it to
debug those modifications. The runtime and library source, patches and
build scripts are in this image. To inspect them without using FUSE, run
`./launcher.AppImage --appimage-extract` and open
`squashfs-root/usr/share/doc/appimage-runtime/`.

## Rebuilding with a modified library

From a copy of this directory, unpack the source on x86-64 Linux.

```sh
mkdir runtime
tar -xzf source/type2-runtime.tar.gz --strip-components=1 -C runtime
cd runtime
printf '%s\n' 'https://github.com/AppImage/type2-runtime/commit/dd6cebe' > src/runtime/version
```

Edit `patches/libfuse/mount.c.diff` or add your changes after the patch
step in `scripts/common/install-dependencies.sh`. The upstream Docker
recipe retrieves libfuse and squashfuse, verifies their checksums, applies
the patch and links the runtime statically. To use the shipped archives,
copy `source/fuse-3.15.0.tar.xz` and `source/squashfuse-0.5.2.tar.gz` into
the Docker build context, add a `COPY` step before dependency installation
and replace the two `wget` commands with copies into the temporary build
folder named `fuse-3.15.0.tar.xz` and `0.5.2.tar.gz`. The Docker base and
Alpine development packages still require a local cache or network access.

```sh
mkdir -p out
(cd out && ARCH=x86_64 bash ../scripts/docker/build-with-docker.sh)
```

Repackage the extracted tree with the rebuilt runtime. Use
[appimagetool 1.9.1](https://github.com/AppImage/appimagetool/releases/tag/1.9.1)
and substitute the actual path to your extracted tree.

```sh
ARCH=x86_64 appimagetool --appimage-extract-and-run --no-appstream \
  --runtime-file "$PWD/out/runtime-x86_64" /path/to/squashfs-root modified.AppImage
```
