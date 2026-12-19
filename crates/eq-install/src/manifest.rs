//! Resolve a profile and optional components into a validated file list.
use crate::Selection;
use anyhow::Result;

pub fn resolve(_json: &[u8], _profile: &str, _extras: &[String]) -> Result<Selection> {
    anyhow::bail!("manifest resolution is unavailable")
}

/// Validate a portable manifest path lexically. Callers must still check the
/// actual filesystem for links and reparse points when reading or writing.
pub fn validate_path(path: &str) -> Result<()> {
    for part in path.split('/') {
        let name = part.to_ascii_lowercase();
        let stem = name
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end_matches(' ');
        let device = matches!(stem, "con" | "aux" | "nul" | "prn" | "conin$" | "conout$")
            || ["com", "lpt"].iter().any(|prefix| {
                stem.strip_prefix(prefix)
                    .is_some_and(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_digit())
            });
        // Forbid short-name aliases, NTFS streams, device paths and Win32
        // normalization. ASCII makes case folding deterministic on all hosts.
        anyhow::ensure!(
            !part.is_empty()
                && part.len() <= 255
                && !part.ends_with([' ', '.'])
                && !name.starts_with(".eq-launcher-")
                && name != ".git"
                && !device
                && part
                    .bytes()
                    .all(|b| { (b' '..=b'~').contains(&b) && !b"<>:\"\\|?*~".contains(&b) }),
            "invalid manifest path {path:?}"
        );
    }
    Ok(())
}

#[cfg(test)]
mod path_tests {
    use super::*;

    #[test]
    fn portable_names() {
        for path in [
            "bazaar.eqg",
            "maps/Arena 2.txt",
            "uifiles/default/123_ui.xml",
        ] {
            validate_path(path).unwrap();
        }
    }

    #[test]
    fn unsafe_names() {
        for path in [
            "",
            "/",
            "/etc/passwd",
            "a//b",
            "a/",
            "./b",
            "../x",
            "a/../x",
            "C:/x",
            "C:x",
            r"maps\x",
            r"\\host\share",
            "x:stream",
            "x.",
            "x /b",
            "maps/.git/a",
            "AUX",
            "con.txt",
            "Nul .txt",
            "PrN.bin",
            "a/com1.txt",
            "LPT9",
            "COM²",
            "conin$",
            "CONOUT$.ini",
            "FOOBA~1.TXT",
            ".eq-LAUNCHER-stage/x",
            "ab\0c",
            "a\nb",
            "a*b",
            "a?b",
            "a|b",
            "é",
        ] {
            assert!(validate_path(path).is_err(), "accepted {path:?}");
        }
        assert!(validate_path(&"a".repeat(256)).is_err());
    }
}
