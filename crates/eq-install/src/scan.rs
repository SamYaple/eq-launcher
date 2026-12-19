//! Read-only inspection.
use crate::{Control, Report, Selection};
use anyhow::Result;
use std::path::Path;

pub fn inspect(_root: &Path, _selected: &Selection, _control: &Control<'_>) -> Result<Report> {
    anyhow::bail!("inspection is unavailable")
}
