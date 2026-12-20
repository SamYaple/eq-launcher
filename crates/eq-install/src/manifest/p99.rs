//! P99 package metadata is authoritative only in an authenticated data
//! release or the built-in fallback. A player inventory cannot grant trust.
use super::Manifest;
use anyhow::{Result, ensure};
use serde::Deserialize;

const FALLBACK: &[u8] = include_bytes!("../../../../manifests/p99.json");
const DRIVE: &str = "https://drive.usercontent.google.com/download?id=";
const QUERY: &str = "&export=download&confirm=t";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct P99Release {
    pub version: u32,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

impl P99Release {
    pub fn validate(&self) -> Result<()> {
        ensure!(self.version >= 62, "Unsupported P99 ZIP version");
        ensure!(
            (1..=64 * 1024 * 1024).contains(&self.size),
            "Invalid P99 ZIP size"
        );
        ensure!(
            self.sha256.len() == 64
                && self
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "Invalid P99 ZIP SHA-256"
        );
        // Compare the original spelling. Reject URLs that only match after
        // normalization, duplicate query parameters, fragments or credentials.
        let drive = self
            .url
            .strip_prefix(DRIVE)
            .and_then(|rest| rest.strip_suffix(QUERY))
            .is_some_and(|id| {
                (1..=128).contains(&id.len())
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            });
        ensure!(
            drive
                || self.url
                    == format!(
                        "https://www.project1999.com/files/P99FilesV{}.zip",
                        self.version
                    ),
            "Unsupported P99 ZIP URL"
        );
        Ok(())
    }
}

/// Parse a complete manifest. Authenticate its source before using any URL.
pub fn p99_release(json: &[u8]) -> Result<Option<P99Release>> {
    Ok(Manifest::parse(json)?.p99)
}

/// Use only when the active trusted metadata provides no P99 release.
pub fn bundled_p99() -> Result<P99Release> {
    let release: P99Release = serde_json::from_slice(FALLBACK)?;
    release.validate()?;
    Ok(release)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const DEMO: &[u8] = include_bytes!("../../../../manifests/demo.json");

    #[test]
    fn fallback_and_optional_signed_override() -> Result<()> {
        let bundled = bundled_p99()?;
        assert_eq!((bundled.version, bundled.size), (62, 33_569_567));
        assert!(bundled.url.starts_with(DRIVE));
        assert_eq!(p99_release(DEMO)?, None);
        let mut doc: Value = serde_json::from_slice(DEMO)?;
        doc["p99"] = serde_json::from_slice(FALLBACK)?;
        assert_eq!(p99_release(&serde_json::to_vec(&doc)?)?, Some(bundled));
        doc["p99"]["version"] = json!(63);
        doc["p99"]["url"] = json!("https://www.project1999.com/files/P99FilesV63.zip");
        doc["p99"]["size"] = json!(64 << 20);
        assert_eq!(
            p99_release(&serde_json::to_vec(&doc)?)?.unwrap().version,
            63
        );
        doc["schema"] = json!(2);
        assert!(p99_release(&serde_json::to_vec(&doc)?).is_err());
        Ok(())
    }

    #[test]
    fn bad_pins_reject_the_entire_manifest() -> Result<()> {
        for (field, bad) in [
            ("version", json!(61)),
            ("size", json!(0)),
            ("size", json!((64 << 20) + 1)),
            ("sha256", json!("A".repeat(64))),
            ("sha256", json!("g".repeat(64))),
            ("sha256", json!("0".repeat(63))),
            ("unexpected", json!(1)),
        ] {
            let mut doc: Value = serde_json::from_slice(DEMO)?;
            doc["p99"] = serde_json::from_slice(FALLBACK)?;
            doc["p99"][field] = bad;
            let raw = serde_json::to_vec(&doc)?;
            assert!(p99_release(&raw).is_err(), "{field}");
            assert!(crate::manifest::profiles(&raw).is_err(), "{field}");
        }
        Ok(())
    }

    #[test]
    fn only_canonical_versioned_or_drive_download_urls() -> Result<()> {
        let mut release = bundled_p99()?;
        for url in [
            "http://www.project1999.com/files/P99FilesV62.zip",
            "https://www.project1999.com/files/P99FilesV63.zip",
            "https://www.project1999.com/files/P99FilesV062.zip",
            "https://www.project1999.com/files/../files/P99FilesV62.zip",
            "https://www.project1999.com/files/P99FilesV62.zip?mirror=1",
            "https://www.project1999.com@other.example/files/P99FilesV62.zip",
            "https://drive.usercontent.google.com.other.example/download?id=abc&export=download&confirm=t",
            "https://drive.usercontent.google.com/download?id=&export=download&confirm=t",
            "https://drive.usercontent.google.com/download?id=abc%26&export=download&confirm=t",
            "https://drive.usercontent.google.com/download?id=abc&id=xyz&export=download&confirm=t",
            "https://drive.usercontent.google.com/download?id=abc&export=download",
            "https://drive.usercontent.google.com/download?id=abc&export=download&confirm=t#other",
        ] {
            release.url = url.into();
            assert!(release.validate().is_err(), "{url}");
        }
        Ok(())
    }
}
