//! Download a single authenticated publisher ZIP into private scratch.
//! No archive-supplied name, mode, command or link is applied to disk.
mod layout;
#[cfg(test)]
mod tests;

use crate::{
    Control, Entry,
    manifest::{Archive, validate_path},
    repair::{Root, check_mounts, torrent},
    space::{self, Allocation},
    titanium::fetch::Pace,
    transfers::Settings,
};
use anyhow::{Context, Result, ensure};
use reqwest::{
    StatusCode,
    blocking::{Client, Response},
    header::{self, HeaderMap},
    redirect,
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    io::{Read, Write},
    path::Path,
    sync::atomic::Ordering,
    time::Duration,
};

fn active(control: &Control<'_>) -> Result<()> {
    ensure!(
        !control.cancel.load(Ordering::Relaxed),
        "Pack installation cancelled"
    );
    Ok(())
}

fn headers(status: StatusCode, h: &HeaderMap, size: u64) -> Result<()> {
    ensure!(status == StatusCode::OK, "Publisher returned HTTP {status}");
    ensure!(
        !h.contains_key(header::CONTENT_RANGE)
            && h.get_all(header::CONTENT_ENCODING)
                .iter()
                .all(|v| v == "identity")
            && h.get_all(header::CONTENT_TYPE).iter().all(|v| !v
                .as_bytes()
                .get(..9)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"text/html"))),
        "Expected a complete ZIP response"
    );
    for value in h.get_all(header::CONTENT_LENGTH) {
        ensure!(
            value.to_str()?.parse::<u64>()? == size,
            "Unexpected publisher ZIP length"
        );
    }
    Ok(())
}

fn request(archive: &Archive, control: &Control<'_>) -> Result<Response> {
    #[allow(deprecated, reason = "Use the existing TLS provider when configured")]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder()
        .https_only(true)
        .no_proxy()
        .referer(false)
        .redirect(redirect::Policy::none())
        .no_gzip()
        .no_deflate()
        .no_brotli()
        .no_zstd()
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(25))
        .build()?;
    active(control)?;
    let response = client
        .get(archive.url.as_str())
        .header(header::ACCEPT_ENCODING, "identity")
        .send()
        .map_err(|e| e.without_url())
        .context("Cannot download the publisher ZIP")?;
    active(control)?;
    headers(response.status(), response.headers(), archive.size)?;
    Ok(response)
}

fn hex(digest: Sha256) -> String {
    let mut out = String::with_capacity(64);
    for byte in digest.finalize() {
        write!(out, "{byte:02x}").unwrap();
    }
    out
}

// Read at most one extra byte to force EOF (including the ZIP CRC check).
// Don't publish partially verified files even inside the staging directory.
fn copy_verified(
    mut input: impl Read,
    out: &mut impl Write,
    size: u64,
    pin: &str,
    control: &Control<'_>,
    mut transfer: Option<(&mut Pace, &mut space::Plan)>,
) -> Result<()> {
    let mut buf = vec![0; 128 * 1024];
    let mut hash = Sha256::new();
    let mut done = 0u64;
    let mut checked = 0;
    let mut reported = 0;
    loop {
        active(control)?;
        let left = size - done;
        let mut n = left.saturating_add(1).min(buf.len() as u64) as usize;
        if let Some((pace, plan)) = &mut transfer {
            if done - checked >= 8 << 20 {
                plan.zip[0].present = done;
                space::check(plan)?;
                checked = done;
            }
            n = pace.limit(control, n, std::thread::sleep)?;
        }
        let n = input.read(&mut buf[..n])?;
        active(control)?;
        if n == 0 {
            break;
        }
        if let Some((pace, _)) = &mut transfer {
            pace.charge(n, control)?;
        }
        ensure!(n as u64 <= left, "Pack data exceeds the expected length");
        out.write_all(&buf[..n])?;
        hash.update(&buf[..n]);
        done += n as u64;
        if transfer.is_some() && done - reported >= 256 * 1024 {
            (control.progress)(done as usize, size as usize);
            reported = done;
        }
    }
    ensure!(
        done == size && hex(hash) == pin,
        "Pack size or SHA-256 mismatch"
    );
    out.flush()?;
    active(control)
}

fn selection<'a>(
    archive: &Archive,
    wanted: &'a [Entry],
    root: &Root,
    control: &Control<'_>,
) -> Result<(BTreeMap<String, &'a Entry>, space::Plan)> {
    ensure!(!wanted.is_empty(), "Empty pack selection");
    let id = ["uifiles/", "maps/packs/", "graphics/packs/"]
        .into_iter()
        .find_map(|prefix| archive.destination.strip_prefix(prefix))
        .context("Expected a separate pack folder")?;
    crate::packs::validate_pack_id(id)?;
    ensure!(
        !archive.destination.eq_ignore_ascii_case("uifiles/default"),
        "Cannot replace the default UI"
    );
    let allocation = |bytes| Allocation {
        directory: root.path.clone(),
        bytes,
        present: 0,
    };
    let mut plan = space::Plan {
        zip: vec![allocation(archive.size)],
        ..Default::default()
    };
    let mut names = BTreeSet::new();
    let mut dirs = BTreeSet::new();
    let mut selected = BTreeMap::new();
    let target = format!("{}/", archive.destination);
    for entry in wanted {
        active(control)?;
        validate_path(&entry.path)?;
        ensure!(
            torrent::eligible(entry)
                && names.insert(entry.path.to_ascii_lowercase())
                && entry.sha256.len() == 64
                && entry
                    .sha256
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "Invalid or duplicate pack selection"
        );
        let suffix = entry
            .path
            .strip_prefix(&target)
            .context("Selected file lies outside the pack")?;
        let name = if archive.strip_prefix.is_empty() {
            suffix.to_owned()
        } else {
            format!("{}/{suffix}", archive.strip_prefix)
        };
        check_mounts(root, entry)?;
        ensure!(
            root.size(entry, false)?.is_none(),
            "Pack staging path already exists"
        );
        selected.insert(name, entry);
        plan.scratch.push(allocation(entry.size));
        for (i, _) in entry.path.match_indices('/') {
            if dirs.insert(&entry.path[..i]) {
                plan.scratch.push(allocation(0));
            }
        }
    }
    Ok((selected, plan))
}

/// Call on a blocking worker after approval. Supply an authenticated manifest
/// and only the selected files assigned to this ZIP. The caller owns the
/// private stage returned by Plan::create_stage and must discard it on error.
pub fn stage(
    archive: &Archive,
    wanted: &[Entry],
    stage: &Path,
    settings: Settings,
    control: &Control<'_>,
) -> Result<()> {
    run(archive, wanted, stage, settings, control, || {
        request(archive, control)
    })
}

fn run<R: Read>(
    archive: &Archive,
    wanted: &[Entry],
    stage: &Path,
    settings: Settings,
    control: &Control<'_>,
    open: impl FnOnce() -> Result<R>,
) -> Result<()> {
    active(control)?;
    archive.validate()?;
    settings.validate()?;
    let total = usize::try_from(archive.size)?;
    let root = Root::open(stage)?;
    let (selected, mut budget) = selection(archive, wanted, &root, control)?;
    space::check(&budget)?;
    (control.progress)(0, total);
    active(control)?;
    let mut zip = tempfile::NamedTempFile::new_in(&root.path)?;
    let body = open()?;
    let mut pace = Pace::new(settings.bytes_per_second())?;
    copy_verified(
        body,
        zip.as_file_mut(),
        archive.size,
        &archive.sha256,
        control,
        Some((&mut pace, &mut budget)),
    )?;
    (control.progress)(total, total);
    active(control)?;
    root.check()?;
    budget.zip.clear(); // The authenticated ZIP is now reflected in free space.
    space::check(&budget)?;
    let (mut reader, jobs) = layout::inspect(&mut zip, selected, control)?;
    let mut done = Vec::with_capacity(jobs.len());
    for (index, entry) in jobs {
        active(control)?;
        let member = reader.by_index(index)?;
        let mut temp = tempfile::NamedTempFile::new_in(&root.path)?;
        copy_verified(
            member,
            temp.as_file_mut(),
            entry.size,
            &entry.sha256,
            control,
            None,
        )
        .with_context(|| format!("Cannot verify {}", entry.path))?;
        done.push((entry, temp.into_temp_path()));
    }
    drop(reader);
    zip.close()?;
    active(control)?;
    for (entry, temp) in done {
        active(control)?;
        root.check()?;
        check_mounts(&root, entry)?;
        ensure!(
            root.size(entry, true)?.is_none(),
            "Pack staging path changed"
        );
        temp.persist_noclobber(root.path.join(&entry.path))?;
    }
    active(control)
}
