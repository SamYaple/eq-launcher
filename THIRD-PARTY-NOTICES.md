# Third-party notices

Packaged builds include `DEPENDENCIES.txt` with the locked Rust packages,
their sources, authors where supplied, license terms and bundled notices.
Windows embeds these texts in the signed executable. Select **More → Save
licenses** on Play to export them. The list includes build dependencies. The named upstream packages and
their source archives are available at the linked crates.io pages.
The sources for the launcher and its lockfile are at the revision recorded
in `SOURCE_COMMIT` in [eq-launcher](https://github.com/eq-p99-tools/eq-launcher).
The AppImage includes separate runtime notices under `usr/share/doc`.

The unchanged [option-ext 0.2.0 source](https://crates.io/api/v1/crates/option-ext/0.2.0/download)
is available under the Mozilla Public License 2.0, reproduced in
`DEPENDENCIES.txt`. You can obtain the source for each dependency
by downloading the listed version from crates.io. For `self_cell`,
this distribution uses the Apache 2.0 option.

EverQuest and related game assets belong to their respective owners.
The launcher packages contain no game data, client or proxy downloads.
Names are used to identify compatible software. No affiliation or
endorsement is implied.

## MIT notices for macOS packages

Both the Apple Silicon and Intel builds include these crates. Their Cargo
archives omit a top-level license file. The MIT terms appear under
“Standard MIT terms” in `DEPENDENCIES.txt`. Each link points to the
upstream revision recorded in the crate’s `.cargo_vcs_info.json`.

The following releases share this notice from their upstream MIT licenses.

Copyright (c) Steven Sheldon

- [block2 0.5.1 and objc-sys 0.3.5](https://github.com/madsmtm/objc2/blob/4fc083f1c6d6784577e38b0ee8dbd344481e2fd2/LICENSE.txt)
- [objc2 0.5.3](https://github.com/madsmtm/objc2/blob/5237cbf081d04ef75a1f6a207b4018e7c1ae7438/LICENSE.txt)
- [objc2-app-kit 0.2.2 and objc2-foundation 0.2.2](https://github.com/madsmtm/objc2/blob/e282618be4c3a3b9542957e0c8540e9588472ce8/LICENSE.txt)

[governor 0.10.4](https://github.com/boinkor-net/governor/blob/9f3a79dd47dd32acd589c562b8d4fefe99b93372/LICENSE) carries the following notice, also
included in `DEPENDENCIES.txt`.

Copyright (c) 2023 Andreas Fuchs

These upstream revisions specify the MIT license without a separate
copyright line.

- [block2 0.6.2](https://github.com/madsmtm/objc2/blob/b4167b582b2f75f9a1be75495c41b765344fd03c/LICENSE.md)
- [dispatch 0.2.0](https://github.com/SSheldon/rust-dispatch/blob/82d6c7a5b75dc0c71c3f46f87bb6c16a476f7748/Cargo.toml) lists Steven Sheldon as its author.
- [objc2 0.6.5](https://github.com/madsmtm/objc2/blob/d7d2fa23ceaa5e6096c923b081040e5d81b3b9df/LICENSE.md)
- [objc2-encode 4.1.0](https://github.com/madsmtm/objc2/blob/8d214f5477365ffcbcbb7de058c86ed9a518efb7/LICENSE.md)
- [objc2-foundation 0.3.2](https://github.com/madsmtm/objc2/blob/7b1abfd750a2cacaea71d6a56ecfb83cb7de560b/LICENSE.md)
