//! A tracker base must leave the entire query string to the announce client.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Deserializer};

pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let value = String::deserialize(d)?;
    validate_tracker_url(&value).map_err(serde::de::Error::custom)?;
    Ok(Some(value))
}

/// Validate both the signed manifest setting and a catalog-pinned descriptor.
/// Match the original bytes so parsers cannot silently normalize a different URL.
pub fn validate_tracker_url(value: &str) -> Result<()> {
    let (host, path) = value
        .strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
        .context("Expected an HTTPS tracker with an announce path")?;
    ensure!(
        value.len() <= 2048
            && host.len() <= 253
            && host.rsplit_once('.').is_some_and(|(_, suffix)| {
                suffix.len() >= 2 && suffix.bytes().all(|b| b.is_ascii_lowercase())
            })
            && host.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            })
            && host != "home.arpa"
            && ![
                ".localhost",
                ".local",
                ".internal",
                ".home",
                ".lan",
                ".home.arpa",
                ".invalid"
            ]
            .iter()
            .any(|suffix| host.ends_with(suffix)),
        "Expected a canonical public tracker host"
    );
    ensure!(
        path.split('/').all(|part| {
            !matches!(part, "" | "." | "..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
        }),
        "Expected a canonical tracker path without a query or fragment"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn optional_setting_validates_without_using_a_local_inventory_as_authority() -> Result<()> {
        let demo = include_bytes!("../../../../fixtures/demo.json");
        assert_eq!(super::super::release_settings(demo, &[])?.1, None);
        let mut doc: Value = serde_json::from_slice(demo)?;
        let url = "https://tracker-2.example.org/bit.torrent/~announce";
        doc["tracker"] = json!(url);
        let settings = super::super::release_settings(&serde_json::to_vec(&doc)?, &[])?;
        assert_eq!(settings.1.as_deref(), Some(url));
        for invalid in [
            Value::Null,
            json!(false),
            json!(""),
            json!("http://tracker.example.org/a"),
        ] {
            doc["tracker"] = invalid;
            assert!(super::super::profiles(&serde_json::to_vec(&doc)?).is_err());
        }
        Ok(())
    }

    #[test]
    fn tracker_rejects_ambiguous_hosts_and_announce_parameters() {
        for invalid in [
            "http://tracker.example.org/a",
            "https://127.0.0.1/a",
            "https://[::1]/a",
            "https://example.org:443/a",
            "https://user@example.org/a",
            "https://host.local/a",
            "https://localhost/a",
            "https://host.home.arpa/a",
            "https://.example.org/a",
            "https://example.org./a",
            "https://-bad.example.org/a",
            "https://a..org/a",
            "https://EXAMPLE.org/a",
            "https://example.org",
            "https://example.org/",
            "https://example.org//a",
            "https://example.org/a/",
            "https://example.org/a/../x",
            "https://example.org/%2e/x",
            "https://example.org/a?passkey=x",
            "https://example.org/a#b",
            "https://example.org/a\nb",
            "https://example.org/a\\b",
        ] {
            assert!(validate_tracker_url(invalid).is_err(), "{invalid:?}");
        }
        assert!(
            validate_tracker_url(&format!("https://example.org/{}", "x".repeat(2048))).is_err()
        );
        assert!(validate_tracker_url(&format!("https://{}.org/a", "x".repeat(64))).is_err());
    }
}
