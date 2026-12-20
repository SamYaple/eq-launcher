//! Check the complete ZIP namespace before writing any selected member.
use super::*;
use std::{
    fs::File,
    io::{BufReader, Seek, SeekFrom},
};
use zip::{CompressionMethod, HasZipMetadata, ZipArchive};

const BAD: &str = "Unsupported or inconsistent publisher ZIP";
const MAX_MEMBERS: u64 = 100_000;

fn word(b: &[u8], i: usize) -> usize {
    u16::from_le_bytes([b[i], b[i + 1]]) as usize
}
fn dword(b: &[u8], i: usize) -> u64 {
    u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as u64
}
fn qword(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().unwrap())
}

// zip::ZipArchive keys by name, coalescing exact duplicates. Check its
// cardinality against the original single-volume directory (incl. ZIP64).
fn directory(file: &mut File) -> Result<(usize, u64)> {
    let size = file.metadata()?.len();
    let mut tail = vec![0; size.min(65535 + 22 + 76) as usize];
    file.seek(SeekFrom::End(-(tail.len() as i64)))?;
    file.read_exact(&mut tail)?;
    let end = tail
        .windows(22)
        .rposition(|v| v.starts_with(b"PK\x05\x06"))
        .context(BAD)?;
    let e = &tail[end..];
    ensure!(
        e.len() == 22 + word(e, 20) && e[4..8] == [0; 4] && word(e, 8) == word(e, 10),
        BAD
    );
    let mut offset = size - e.len() as u64;
    let (count, length, start) = if end >= 20 && &tail[end - 20..end - 16] == b"PK\x06\x07" {
        ensure!(end >= 76, BAD);
        let record = &tail[end - 76..end];
        offset -= 76;
        ensure!(
            record.starts_with(b"PK\x06\x06")
                && qword(record, 4) == 44
                && record[16..24] == [0; 8]
                && qword(record, 24) == qword(record, 32)
                && dword(record, 60) == 0
                && qword(record, 64) == offset
                && dword(record, 72) == 1,
            BAD
        );
        (qword(record, 32), qword(record, 40), qword(record, 48))
    } else {
        (word(e, 10) as u64, dword(e, 12), dword(e, 16))
    };
    ensure!(
        (1..=MAX_MEMBERS).contains(&count)
            && length <= 32 << 20
            && start.checked_add(length) == Some(offset),
        BAD
    );
    Ok((count as usize, start))
}

// Accept sizes and timestamps only, never alternate paths or Unix link data.
fn extras(mut bytes: &[u8]) -> Result<()> {
    while !bytes.is_empty() {
        ensure!(bytes.len() >= 4, BAD);
        let len = word(bytes, 2);
        ensure!(
            matches!(
                (word(bytes, 0), len),
                (1, 8 | 16 | 24 | 28) | (0x000a, 32) | (0x5455, 5 | 9 | 13) | (0x7875, 11)
            ),
            BAD
        );
        bytes = bytes.get(4 + len..).context(BAD)?;
    }
    Ok(())
}

type Reader = ZipArchive<BufReader<File>>;
type Jobs<'a> = Vec<(usize, &'a Entry)>;

pub(super) fn inspect<'a>(
    file: &mut tempfile::NamedTempFile,
    mut wanted: BTreeMap<String, &'a Entry>,
    control: &Control<'_>,
) -> Result<(Reader, Jobs<'a>)> {
    let (count, start) = directory(file.as_file_mut())?;
    let mut zip = ZipArchive::new(BufReader::new(file.reopen()?))?;
    ensure!(
        zip.offset() == 0 && zip.central_directory_start() == start && zip.len() == count,
        BAD
    );
    let mut jobs = Vec::new();
    let mut seen = BTreeSet::new();
    let mut dirs = BTreeMap::new();
    let mut previous = 0;
    for i in 0..count {
        active(control)?;
        let item = zip.by_index_raw(i)?;
        let name = item.name();
        ensure!(
            name.len() <= 4096
                && name.as_bytes() == item.name_raw()
                && !item.encrypted()
                && !item.is_symlink()
                && matches!(
                    item.compression(),
                    CompressionMethod::Stored | CompressionMethod::Deflated
                ),
            BAD
        );
        let path = name.strip_suffix('/').unwrap_or(name);
        validate_path(path)?;
        ensure!(
            path.split('/').count() <= 64 && seen.insert(path.to_ascii_lowercase()),
            "Duplicate or overlong publisher ZIP path"
        );
        let attrs = item.get_metadata().external_attributes;
        let kind = (attrs >> 16) & 0o170000;
        ensure!(attrs & 0x448 == 0, BAD); // Reparse point, device or volume label.
        if item.is_dir() {
            ensure!(item.size() == 0 && matches!(kind, 0 | 0o040000), BAD);
        } else {
            ensure!(attrs & 0x10 == 0 && matches!(kind, 0 | 0o100000), BAD);
        }
        for (i, _) in name.match_indices('/') {
            let dir = &name[..i];
            let old = dirs
                .entry(dir.to_ascii_lowercase())
                .or_insert_with(|| Some(dir.to_owned()));
            ensure!(
                old.as_deref() == Some(dir),
                "Conflicting publisher ZIP directories"
            );
        }
        if !item.is_dir() {
            ensure!(
                dirs.insert(path.to_ascii_lowercase(), None).is_none(),
                "Publisher ZIP file masks a directory"
            );
        }
        extras(item.extra_data().unwrap_or_default())?;
        // Check the local path too. Never rely on central names alone, nor
        // interpret an arbitrary local name as a path on the filesystem.
        ensure!(item.header_start() == previous, BAD);
        let local = file.as_file_mut();
        local.seek(SeekFrom::Start(previous))?;
        let mut header = [0u8; 30];
        local.read_exact(&mut header)?;
        ensure!(
            header[..4] == *b"PK\x03\x04"
                && word(&header, 6) & !0x806 == 0
                && word(&header, 26) == name.len()
                && word(&header, 28) <= 1024,
            BAD
        );
        let mut fields = vec![0; name.len() + word(&header, 28)];
        local.read_exact(&mut fields)?;
        ensure!(
            &fields[..name.len()] == item.name_raw()
                && local.stream_position()? == item.data_start(),
            BAD
        );
        extras(&fields[name.len()..])?;
        previous = item
            .data_start()
            .checked_add(item.compressed_size())
            .filter(|&end| end <= start)
            .context(BAD)?;
        if let Some(entry) = wanted.remove(name) {
            ensure!(
                item.is_file() && item.size() == entry.size,
                "Publisher ZIP member size mismatch"
            );
            jobs.push((i, entry));
        }
    }
    ensure!(previous == start, BAD);
    ensure!(wanted.is_empty(), "Publisher ZIP is missing selected files");
    Ok((zip, jobs))
}
