//! Authenticate a release offline using a dedicated, caller-supplied Ed25519
//! key allowlist. The detached signature covers the exact UTF-8 JSON bytes,
//! including whitespace. The index contains no keys or download locations.
//!
//! Limit reads before calling this API. Supply a trusted clock and the last
//! accepted checkpoint for this channel. Persist the new checkpoint only
//! after validating the manifest and catalog schemas and their relationship.
//! Reverify cached releases on reuse so expiry and key removal still apply.
use anyhow::{Context, Result, ensure};
use ring::{digest, signature};
use serde::{Deserialize, Serialize};
use std::fmt::Write;

pub const MAX_INDEX_BYTES: usize = 4096;
pub const MAX_ARTIFACT_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct TrustedKey<'a> {
    pub id: &'a str,
    pub public_key: [u8; 32],
}

/// Trusted inputs, kept independent of the release and its transport.
/// All timestamps and lifetimes are in seconds. The Unix epoch is the origin.
pub struct Policy<'a> {
    pub keys: &'a [TrustedKey<'a>],
    pub channel: &'a str,
    pub now: u64,
    pub max_lifetime: u64,
    /// None only on first use. A missing/corrupt established checkpoint
    /// must be handled by the caller before invoking verification.
    pub previous: Option<&'a Checkpoint>,
}

/// High-water mark for one channel, independent of signing-key rotation.
/// Keep in trusted storage. This record does not authenticate a release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    channel: String,
    version: u64,
    index_sha256: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    schema: u32,
    key_id: String,
    channel: String,
    version: u64,
    issued_at: u64,
    expires_at: u64,
    manifest_sha256: String,
    catalog_sha256: String,
}

/// The precise authenticated byte slices. Parse these directly instead of
/// reopening files that could have changed after verification.
#[derive(Debug)]
pub struct VerifiedRelease<'a> {
    index: Index,
    checkpoint: Checkpoint,
    manifest: &'a [u8],
    catalog: &'a [u8],
}

impl<'a> VerifiedRelease<'a> {
    pub fn version(&self) -> u64 {
        self.index.version
    }

    pub fn channel(&self) -> &str {
        &self.index.channel
    }

    pub fn key_id(&self) -> &str {
        &self.index.key_id
    }

    pub fn expires_at(&self) -> u64 {
        self.index.expires_at
    }

    pub fn manifest(&self) -> &'a [u8] {
        self.manifest
    }

    pub fn catalog(&self) -> &'a [u8] {
        self.catalog
    }

    pub fn manifest_sha256(&self) -> &str {
        &self.index.manifest_sha256
    }

    pub fn catalog_sha256(&self) -> &str {
        &self.index.catalog_sha256
    }

    pub fn checkpoint(&self) -> &Checkpoint {
        &self.checkpoint
    }
}

fn identifier(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn sha256(bytes: &[u8]) -> String {
    let mut hex = String::with_capacity(64);
    for byte in digest::digest(&digest::SHA256, bytes).as_ref() {
        write!(hex, "{byte:02x}").expect("writing to a String");
    }
    hex
}

/// Verify a schema 1 release and both SHA-256 pins. Versions are positive.
/// A same-version retry must use the identical signed index. The validity
/// interval includes issued_at and excludes expires_at.
pub fn verify<'a>(
    policy: &Policy<'_>,
    index_bytes: &[u8],
    signature_bytes: &[u8],
    manifest: &'a [u8],
    catalog: &'a [u8],
) -> Result<VerifiedRelease<'a>> {
    ensure!(
        (1..=MAX_INDEX_BYTES).contains(&index_bytes.len()),
        "Invalid release index size"
    );
    ensure!(
        signature_bytes.len() == 64,
        "Expected a raw Ed25519 signature"
    );
    for bytes in [manifest, catalog] {
        ensure!(
            (1..=MAX_ARTIFACT_BYTES).contains(&bytes.len()),
            "Invalid release artifact size"
        );
    }
    ensure!(identifier(policy.channel), "Invalid release channel");
    ensure!(
        (1..=64).contains(&policy.keys.len()),
        "Invalid trusted release key count"
    );
    for (i, key) in policy.keys.iter().enumerate() {
        ensure!(
            identifier(key.id)
                && policy.keys[..i]
                    .iter()
                    .all(|other| other.id != key.id && other.public_key != key.public_key),
            "Invalid or ambiguous release key allowlist"
        );
    }

    // Only use the untrusted key ID to look up a preconfigured key.
    let index: Index = serde_json::from_slice(index_bytes).context("Invalid release index")?;
    let key = policy
        .keys
        .iter()
        .find(|k| k.id == index.key_id)
        .context("Release signing key is not trusted")?;
    signature::UnparsedPublicKey::new(&signature::ED25519, key.public_key)
        .verify(index_bytes, signature_bytes)
        .map_err(|_| anyhow::anyhow!("Invalid release signature"))?;
    ensure!(
        index.schema == 1 && index.version > 0,
        "Unsupported release schema or version"
    );
    ensure!(index.channel == policy.channel, "Wrong release channel");
    ensure!(
        index.issued_at <= policy.now && policy.now < index.expires_at,
        "Release is not yet valid or has expired"
    );
    ensure!(
        index.expires_at - index.issued_at <= policy.max_lifetime,
        "Release validity period exceeds policy"
    );

    let checkpoint = Checkpoint {
        channel: index.channel.clone(),
        version: index.version,
        index_sha256: sha256(index_bytes),
    };
    if let Some(prior) = policy.previous {
        ensure!(
            prior.channel == index.channel
                && prior.version > 0
                && prior.index_sha256.len() == 64
                && prior
                    .index_sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "Invalid release checkpoint for this channel"
        );
        ensure!(
            index.version > prior.version || checkpoint == *prior,
            "Release rollback or conflicting version"
        );
    }
    ensure!(
        sha256(manifest) == index.manifest_sha256,
        "Manifest SHA-256 mismatch"
    );
    ensure!(
        sha256(catalog) == index.catalog_sha256,
        "Layer catalog SHA-256 mismatch"
    );
    Ok(VerifiedRelease {
        index,
        checkpoint,
        manifest,
        catalog,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::{
        rand::SystemRandom,
        signature::{Ed25519KeyPair, KeyPair},
    };
    use serde_json::{Value, json};

    const MANIFEST: &[u8] = br#"{"schema":1,"files":[]}"#;
    const CATALOG: &[u8] = br#"{"schema":1,"layers":[]}"#;

    fn signer() -> Ed25519KeyPair {
        let secret = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        Ed25519KeyPair::from_pkcs8(secret.as_ref()).unwrap()
    }

    fn key<'a>(id: &'a str, pair: &Ed25519KeyPair) -> TrustedKey<'a> {
        TrustedKey {
            id,
            public_key: pair.public_key().as_ref().try_into().unwrap(),
        }
    }

    fn policy<'a>(keys: &'a [TrustedKey<'a>]) -> Policy<'a> {
        Policy {
            keys,
            channel: "stable",
            now: 1000,
            max_lifetime: 60,
            previous: None,
        }
    }

    fn index() -> Value {
        json!({
            "schema": 1, "key_id": "first", "channel": "stable", "version": 2,
            "issued_at": 1000, "expires_at": 1060,
            "manifest_sha256": sha256(MANIFEST), "catalog_sha256": sha256(CATALOG)
        })
    }

    fn signed(
        pair: &Ed25519KeyPair,
        policy: &Policy<'_>,
        index: &Value,
    ) -> Result<VerifiedRelease<'static>> {
        let bytes = serde_json::to_vec(index)?;
        verify(
            policy,
            &bytes,
            pair.sign(&bytes).as_ref(),
            MANIFEST,
            CATALOG,
        )
    }

    #[test]
    fn signature_and_pins_cover_exact_bytes() -> Result<()> {
        let pair = signer();
        let keys = [key("first", &pair)];
        let p = policy(&keys);
        let mut bytes = serde_json::to_vec(&index())?;
        let sig = pair.sign(&bytes);
        let sig = sig.as_ref();
        let release = verify(&p, &bytes, sig, MANIFEST, CATALOG)?;
        assert_eq!(release.key_id(), "first");
        assert_eq!(release.channel(), "stable");
        assert_eq!(release.version(), 2);
        assert_eq!(release.expires_at(), 1060);
        assert_eq!(release.manifest(), MANIFEST);
        assert_eq!(release.catalog(), CATALOG);
        assert!(verify(&p, &bytes, sig, CATALOG, CATALOG).is_err());
        assert!(verify(&p, &bytes, sig, MANIFEST, b"{}").is_err());
        assert!(verify(&p, &bytes, &sig[..63], MANIFEST, CATALOG).is_err());
        assert!(verify(&p, &bytes, &[0; 64], MANIFEST, CATALOG).is_err());
        bytes.push(b'\n');
        assert!(verify(&p, &bytes, sig, MANIFEST, CATALOG).is_err());
        Ok(())
    }

    #[test]
    fn key_rotation_preserves_rollback_protection() -> Result<()> {
        let first = signer();
        let next = signer();
        let keys = [key("first", &first), key("next", &next)];
        let mut p = policy(&keys);
        let release = signed(&first, &p, &index())?;
        let checkpoint = serde_json::from_slice(&serde_json::to_vec(release.checkpoint())?)?;
        p.previous = Some(&checkpoint);
        signed(&first, &p, &index())?;
        assert!(signed(&next, &p, &index()).is_err());
        p.keys = &keys[1..];
        assert!(signed(&first, &p, &index()).is_err());
        let mut rotated = index();
        rotated["key_id"] = "next".into();
        for version in [1, 2] {
            rotated["version"] = version.into();
            assert!(signed(&next, &p, &rotated).is_err());
        }
        rotated["version"] = 3.into();
        signed(&next, &p, &rotated)?;
        let duplicate = [keys[0], key("first", &next)];
        assert!(signed(&first, &policy(&duplicate), &index()).is_err());
        assert!(signed(&first, &policy(&[]), &index()).is_err());
        Ok(())
    }

    #[test]
    fn invalid_signed_fields_and_bounds_are_rejected() {
        let pair = signer();
        let keys = [key("first", &pair)];
        let p = policy(&keys);
        for (field, value) in [
            ("schema", json!(2)),
            ("version", json!(0)),
            ("channel", json!("beta")),
            ("issued_at", json!(1001)),
            ("expires_at", json!(1000)),
            ("expires_at", json!(1061)),
            ("expires_at", json!(0)),
            ("catalog_sha256", json!("invalid")),
            ("unexpected", json!(true)),
        ] {
            let mut changed = index();
            changed[field] = value;
            assert!(signed(&pair, &p, &changed).is_err(), "{field}");
        }
        let mut bytes = serde_json::to_vec(&index()).unwrap();
        let sig = pair.sign(&bytes);
        assert!(verify(&p, &bytes, sig.as_ref(), &[0; 0], CATALOG).is_err());
        let huge = vec![0; MAX_ARTIFACT_BYTES + 1];
        assert!(verify(&p, &bytes, sig.as_ref(), MANIFEST, &huge).is_err());
        bytes.resize(MAX_INDEX_BYTES + 1, b' ');
        assert!(verify(&p, &bytes, pair.sign(&bytes).as_ref(), MANIFEST, CATALOG).is_err());
        let duplicate = index().to_string().replacen('{', "{\"schema\":1,", 1);
        let bytes = duplicate.as_bytes();
        assert!(verify(&p, bytes, pair.sign(bytes).as_ref(), MANIFEST, CATALOG).is_err());
    }
}
