//! Resolve a profile and optional components into a validated file list.
use crate::Selection;
use anyhow::Result;

pub fn resolve(_json: &[u8], _profile: &str, _extras: &[String]) -> Result<Selection> {
    anyhow::bail!("manifest resolution is unavailable")
}
