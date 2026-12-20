# Preparing signed launcher data

Use `data_release` offline to prepare or audit one flat release directory.
The tool never signs, publishes, reads a private key, starts a torrent or
opens a network connection. Run from the launcher repository with the
locked Cargo dependencies already available.

## Review the inputs

Keep the reviewed inventory sources, pack provenance and publisher links in
this repository. Stage only these files in a fresh release directory.

* `manifest.json` is a schema 1 launcher manifest.
* `catalog.json` is the schema 1 layer catalog. Every listed file must also
  appear in the manifest with the same component, path, kind, size and hash.
  The manifest may also describe local-only files.
* Include exactly the listed `<layer-id>.torrent` files. The generator's
  `catalog.json.sha256` is optional and must match if present. It does not
  establish trust.

Keep game payloads, installer media, user files, secrets, and development
fixtures outside the release directory. Publisher links record provenance.
The launcher uses a separately
provisioned HTTPS directory and data-only Ed25519 public keys. It currently
requires those settings to be provisioned in a trusted build before a live
channel is enabled.

## Prepare and sign

Choose an unused positive numeric version higher than the previous stable
index, including when reverting content or renewing expiry. Set UTC Unix
timestamps in seconds. The validity interval includes the issue time and
excludes expiry. Its maximum length is 31 days. Use the ID of a previously
provisioned public key.

```text
cargo run --locked --offline -p eq-install --example data_release -- prepare DIR KEY_ID VERSION ISSUED_AT EXPIRES_AT
```

The helper checks the inventory, layer membership, exact filename set and
each torrent SHA-256, then exclusively creates `index.json`. It prints the
catalog SHA-256. Use that digest to check the public torrents' actual
bencoded contents, infohashes, discovery mode and complete membership with
the transfer engine before signing.

```text
cargo run --locked --offline -p eq-torrent --example check_catalog -- --public DIR CATALOG_SHA256
```

For a private development catalog omit `--public` and keep it separate from
the stable channel. [Seed tree verification](REPAIR_TORRENTS.md) separately
covers the game bytes on the seed host.

Hand the exact `index.json` bytes, including the final LF, to the authorized
offline signer. Place the returned 64 raw Ed25519 signature bytes in
`index.sig`. Any change to the index invalidates that signature. Changing
a manifest, catalog or torrent requires updating its pins and signing a
new, higher-version index in a fresh directory. Preserve bytes across Git
checkouts and deployment, including JSON line endings.

## Verify independently

Use the public key from the trusted launcher configuration as 64 hex
characters. Supply a minimum version from independent release records.
For a new release use at least the prior published version plus one.
The tool has no persistent publisher state.

```text
cargo run --locked --offline -p eq-install --example data_release -- verify DIR KEY_ID PUBLIC_KEY_HEX MIN_VERSION
```

Verify again on the exact staged publishing tree. Promote the complete
reviewed directory together. After initial provisioning, ordinary data
revisions need no launcher rebuild. The launcher accepts a same-version
retry only for exactly the same signed index. It rechecks expiry and
revocation on cached scans. Rotate by provisioning overlapping public keys
before signing a higher version with the replacement. Removing a compromised
key or raising the minimum accepted version requires a trusted launcher
configuration update.

The example opts into the workspace test suite. Run its synthetic tests
alone with `cargo test --locked --offline -p eq-install --example data_release`.
