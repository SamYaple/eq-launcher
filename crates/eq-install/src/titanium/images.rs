//! Stream the previously authenticated five-disc ZIP into a fresh private
//! workspace. Never derive a destination path from a ZIP entry.
use crate::{Control, hash_file};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File},
    io::{BufReader, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::atomic::Ordering,
};
use zip::{CompressionMethod, ZipArchive};

#[cfg(test)]
mod tests;

type Disc<'a> = (&'a str, u64, &'a str);

pub(super) fn unpack(zip_path: &Path, work: &Path, control: &Control<'_>) -> Result<Vec<PathBuf>> {
    extract(zip_path, work, control, &super::DISCS)
}

fn check(control: &Control<'_>) -> Result<()> {
    ensure!(!control.cancel.load(Ordering::Relaxed), "cancelled");
    Ok(())
}

fn check_work(work: &Path) -> Result<PathBuf> {
    let work = std::path::absolute(work)?;
    for parent in work.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let meta = fs::symlink_metadata(parent)?;
        ensure!(
            meta.is_dir() && !meta.is_symlink(),
            "invalid image staging directory"
        );
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(
                meta.file_attributes() & 0x400 == 0,
                "image staging directory is redirected"
            );
        }
    }
    ensure!(
        fs::read_dir(&work)?.next().is_none(),
        "image staging directory must be empty"
    );
    Ok(work)
}

fn u32_at(bytes: &[u8], i: usize) -> u64 {
    u64::from(u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap()))
}

// The pinned archive is ordinary single-disk ZIP32 with no comments, extra
// fields, data descriptors or padding. Check the five raw records before
// ZipArchive indexes names (which can coalesce duplicates). Only trusted
// name lengths drive allocations. Verify local and central records agree.
fn layout(file: &mut File, discs: &[Disc<'_>; 5]) -> Result<()> {
    let end = file.seek(SeekFrom::End(-22))?;
    let mut footer = [0; 22];
    file.read_exact(&mut footer)?;
    let start = u32_at(&footer, 16);
    ensure!(
        footer[..12] == *b"PK\x05\x06\0\0\0\0\x05\0\x05\0"
            && footer[20..] == [0; 2]
            && start + u32_at(&footer, 12) == end,
        "unexpected disc ZIP directory"
    );
    let mut central = start;
    let mut local = 0;
    for &(name, size, _) in discs {
        let len = u16::try_from(name.len())?.to_le_bytes();
        let mut raw_name = vec![0; name.len()];
        let mut record = [0; 46];
        file.seek(SeekFrom::Start(central))?;
        file.read_exact(&mut record)?;
        file.read_exact(&mut raw_name)?;
        ensure!(
            record[..4] == *b"PK\x01\x02"
                && record[8..12] == [0, 0, 8, 0] // no flags, Deflate
                && u32_at(&record, 24) == size
                && record[28..30] == len
                && record[30..36] == [0; 6] // no extra, comment or other disk
                && u32_at(&record, 42) == local
                && raw_name == name.as_bytes(),
            "unexpected disc ZIP member or offset"
        );
        central = file.stream_position()?;
        let mut header = [0; 30];
        file.seek(SeekFrom::Start(local))?;
        file.read_exact(&mut header)?;
        file.read_exact(&mut raw_name)?;
        ensure!(
            header[..4] == *b"PK\x03\x04"
                && header[4..] == record[6..32]
                && raw_name == name.as_bytes(),
            "inconsistent disc ZIP local header"
        );
        local = file
            .stream_position()?
            .checked_add(u32_at(&record, 20))
            .context("disc ZIP range overflow")?;
        ensure!(local <= start, "disc ZIP entry overlaps directory");
    }
    ensure!(
        local == start && central == end,
        "unexpected disc ZIP layout"
    );
    file.rewind()?;
    Ok(())
}

fn extract(
    zip_path: &Path,
    work: &Path,
    control: &Control<'_>,
    discs: &[Disc<'_>; 5],
) -> Result<Vec<PathBuf>> {
    check(control)?;
    let work = check_work(work)?;
    let mut file = File::open(zip_path)?;
    ensure!(file.metadata()?.is_file(), "expected a ZIP file");
    layout(&mut file, discs)?;
    let mut archive = ZipArchive::new(BufReader::new(file))?;
    ensure!(
        archive.len() == discs.len() && archive.offset() == 0,
        "unexpected ZIP index"
    );
    let total = discs
        .iter()
        .try_fold(0usize, |sum, &(_, n, _)| {
            sum.checked_add(usize::try_from(n).ok()?)
        })
        .context("disc sizes exceed platform limits")?;
    let mut done = 0;
    let mut images = Vec::with_capacity(discs.len());
    let mut buffer = vec![0; 256 * 1024];
    (control.progress)(done, total);
    for (index, &(name, size, digest)) in discs.iter().enumerate() {
        check(control)?;
        let mut member = archive.by_index(index)?;
        ensure!(
            member.is_file()
                && member
                    .unix_mode()
                    .is_none_or(|mode| matches!(mode & 0o170000, 0 | 0o100000))
                && !member.encrypted()
                && member.compression() == CompressionMethod::Deflated
                && member.name_raw() == name.as_bytes()
                && member.size() == size,
            "unsupported ZIP entry for disc {}",
            index + 1
        );
        let mut image = tempfile::Builder::new()
            .prefix("disc-")
            .suffix(".iso")
            .tempfile_in(&work)?;
        let mut remaining = usize::try_from(size)?;
        while remaining > 0 {
            check(control)?;
            let requested = buffer.len().min(remaining);
            let n = member.read(&mut buffer[..requested])?;
            ensure!(n > 0, "short disc image {}", index + 1);
            image.write_all(&buffer[..n])?;
            done += n;
            remaining -= n;
            (control.progress)(done, total);
        }
        check(control)?;
        // A non-empty read at EOF asks the ZIP reader to validate the CRC.
        ensure!(
            member.read(&mut [0])? == 0,
            "oversized disc image {}",
            index + 1
        );
        image.as_file().sync_all()?;
        ensure!(
            image.as_file().metadata()?.len() == size
                && hash_file(image.path(), control)? == digest,
            "failed to verify disc image {}",
            index + 1
        );
        images.push(image);
    }
    check(control)?;
    // Keep staged images temporary until every member passes verification.
    images
        .into_iter()
        .map(|image| Ok(image.keep()?.1))
        .collect()
}
