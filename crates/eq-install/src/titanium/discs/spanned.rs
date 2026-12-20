//! Two tiny ISO fixtures with a length-prefixed MSZIP chunk straddling
//! adjacent InstallShield 7 volumes. No real disc data or external tools.
use super::*;
use cabriolet::installshield::{FILE_COMPRESSED, FILE_DESCRIPTOR_SIZE_V6, FILE_SPLIT};

const SECTOR: usize = 2048;
const ROOT: usize = 18;
pub(super) const TEXT: &[u8] = b"hello world";
// Little-endian chunk size, then a single final DEFLATE stored block.
pub(super) const STREAM: &[u8] = b"\x10\x00\x01\x0b\x00\xf4\xffhello world";
const MD5: [u8; 16] = [
    0x5e, 0xb6, 0x3b, 0xbb, 0xe0, 0x1e, 0xee, 0xd0, 0x93, 0xcb, 0x22, 0xbb, 0x8f, 0x5a, 0xcd, 0xc3,
];
pub(super) const SHA256: &str = "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9";

fn put(buf: &mut [u8], offset: usize, value: &[u8]) {
    buf[offset..offset + value.len()].copy_from_slice(value);
}

fn common(buf: &mut [u8]) {
    put(buf, 0, b"ISc(");
    put(buf, 4, &0x0200_02bc_u32.to_le_bytes()); // 700 = version 7
}

pub(super) fn header() -> Vec<u8> {
    let mut hdr = vec![0; 1024];
    common(&mut hdr);
    put(&mut hdr, 12, &20u32.to_le_bytes());
    put(&mut hdr, 16, &768u32.to_le_bytes());
    let desc = &mut hdr[20..];
    put(desc, 0x0c, &768u32.to_le_bytes()); // first file table (relative to descriptor)
    put(desc, 0x1c, &1u32.to_le_bytes()); // root directory
    put(desc, 0x28, &2u32.to_le_bytes()); // slot zero unused
    put(desc, 0x2c, &12u32.to_le_bytes()); // second table (relative to first)
    // One group containing descriptor 1 only.
    put(desc, 0x3e, &640u32.to_le_bytes());
    put(desc, 640, &656u32.to_le_bytes());
    put(desc, 644, &672u32.to_le_bytes());
    put(desc, 656, b"EQ Files\0");
    put(desc, 672 + 22, &1u32.to_le_bytes());
    put(desc, 672 + 26, &1u32.to_le_bytes());

    let table = &mut desc[768..];
    put(table, 200, b"sample.dat\0");
    let file = &mut table[12 + FILE_DESCRIPTOR_SIZE_V6..];
    put(file, 0, &(FILE_COMPRESSED | FILE_SPLIT).to_le_bytes());
    put(file, 2, &(TEXT.len() as u64).to_le_bytes());
    put(file, 10, &(STREAM.len() as u64).to_le_bytes());
    put(file, 18, &84u64.to_le_bytes());
    put(file, 26, &MD5);
    put(file, 58, &200u32.to_le_bytes());
    put(file, 85, &2u16.to_le_bytes()); // data2.cab is on the first disc
    hdr
}

// Volume 2 ends with record 1. Volume 3 begins with the continuation.
// Sizes in the volume header describe just the local portion of the stream.
pub(super) fn volume(last: bool, part: &[u8]) -> Vec<u8> {
    let mut cab = vec![0; 84];
    common(&mut cab);
    let vol = &mut cab[20..];
    put(vol, 0, &84u64.to_le_bytes());
    let (id, range) = if last { (12, 40) } else { (8, 16) };
    put(vol, id, &1u32.to_le_bytes());
    put(vol, range, &84u64.to_le_bytes());
    put(vol, range + 16, &(part.len() as u64).to_le_bytes());
    cab.extend_from_slice(part);
    cab
}

fn both16(buf: &mut [u8], at: usize, n: u16) {
    put(buf, at, &n.to_le_bytes());
    put(buf, at + 2, &n.to_be_bytes());
}

fn both32(buf: &mut [u8], at: usize, n: u32) {
    put(buf, at, &n.to_le_bytes());
    put(buf, at + 4, &n.to_be_bytes());
}

fn record(dst: &mut [u8], name: &[u8], sector: usize, len: usize) -> usize {
    let size = (33 + name.len()).next_multiple_of(2);
    dst[0] = size as u8;
    both32(dst, 2, sector as u32);
    both32(dst, 10, len as u32);
    put(dst, 18, &[124, 1, 1, 0, 0, 0, 0]);
    dst[25] = if sector == ROOT { 2 } else { 0 };
    both16(dst, 28, 1);
    dst[32] = name.len() as u8;
    put(dst, 33, name);
    size
}

// Only the ISO9660 fields read by the production adapter are needed. Each
// member fits in one sector. Pad it so over-reading also fails the test.
fn image(members: &[(&str, &[u8])]) -> Vec<u8> {
    let sectors = ROOT + 1 + members.len();
    let mut disc = vec![0; SECTOR * sectors];
    let primary = &mut disc[16 * SECTOR..17 * SECTOR];
    put(primary, 0, b"\x01CD001\x01");
    both32(primary, 80, sectors as u32);
    both16(primary, 120, 1);
    both16(primary, 124, 1);
    both16(primary, 128, SECTOR as u16);
    record(&mut primary[156..], &[0], ROOT, SECTOR);
    for offset in [813, 830, 847, 864] {
        put(primary, offset, b"2024010100000000");
    }
    primary[881] = 1;
    put(&mut disc, 17 * SECTOR, b"\xffCD001\x01");
    let mut dir = ROOT * SECTOR;
    for name in [0, 1] {
        dir += record(&mut disc[dir..], &[name], ROOT, SECTOR);
    }
    for (i, (name, bytes)) in members.iter().enumerate() {
        let sector = ROOT + 1 + i;
        assert!(bytes.len() <= SECTOR);
        dir += record(&mut disc[dir..], name.as_bytes(), sector, bytes.len());
        disc[sector * SECTOR..(sector + 1) * SECTOR].fill(0xaa);
        put(&mut disc, sector * SECTOR, bytes);
    }
    disc
}

pub(super) fn control() -> Control<'static> {
    static CANCEL: AtomicBool = AtomicBool::new(false);
    Control {
        cancel: &CANCEL,
        progress: &|_, _| {},
    }
}

fn stage_disc(
    work: &Path,
    name: &str,
    members: &[(&str, &[u8])],
    expected: &[(&str, u32)],
) -> Result<()> {
    let disc = image(members);
    let iso = work.join(name);
    fs::write(&iso, &disc)?;
    let result = stage(&iso, expected, work, &control());
    assert_eq!(fs::read(iso)?, disc);
    result
}

fn first_disc(work: &Path, cut: usize) -> Result<InstallShieldCabinet> {
    let hdr = header();
    let first = volume(true, &STREAM[..cut]);
    stage_disc(
        work,
        "first.iso",
        &[
            ("DATA1.HDR;1", &hdr),
            ("DATA2.CAB;1", &first),
            ("UNLISTED.DAT;1", b"skip"),
        ],
        &[
            ("data1.hdr", hdr.len() as u32),
            ("data2.cab", first.len() as u32),
        ],
    )?;
    assert_eq!(fs::read_dir(work)?.count(), 3); // ISO + the two allowed files
    assert_eq!(fs::read(work.join("data2.cab"))?, first);
    let cab = parse_header_file(&work.join("data1.hdr"))?;
    assert_eq!(cab.major_version, 7);
    assert_eq!((cab.raw_file_count, cab.files.len()), (2, 1));
    assert_eq!(cab.file_groups[0].name, "EQ Files");
    assert!(cab.file_groups[0].includes(1));
    assert!(cab.files[0].is_split() && cab.files[0].is_compressed());
    assert_eq!(cab.files[0].index, 1);
    // Never relax the production qualification gate for the miniature.
    assert!(game_files(&cab).is_err());
    Ok(cab)
}

fn continuation(work: &Path, bytes: &[u8]) -> Result<()> {
    stage_disc(
        work,
        "next.iso",
        &[("DATA3.CAB;1", bytes)],
        &[("data3.cab", bytes.len() as u32)],
    )
}

#[test]
fn compressed_record_spans_iso_images_inside_length_or_payload() -> Result<()> {
    for cut in [1, 10] {
        let dir = tempfile::tempdir()?;
        let work = dir.path();
        let cab = first_disc(work, cut)?;
        let out = work.join("result");
        assert!(cab.extract_file(1, &out, None).is_err());
        assert!(!out.exists());
        continuation(work, &volume(false, &STREAM[cut..]))?;
        assert_eq!(cab.extract_file(1, &out, None)?, TEXT.len() as u64);
        assert_eq!(fs::read(&out)?, TEXT);
        assert_eq!(fingerprint(&out, &control())?.sha256, SHA256);
    }
    Ok(())
}

#[test]
fn incomplete_wrong_or_corrupt_continuation_fails_without_output() -> Result<()> {
    let good = volume(false, &STREAM[10..]);
    let mut truncated = good.clone();
    truncated.pop();
    let mut wrong = good.clone();
    put(&mut wrong, 20 + 8, &2u32.to_le_bytes());
    let mut corrupt = good;
    *corrupt.last_mut().unwrap() ^= 1;
    for (bytes, reason) in [
        (truncated, "out of bounds"),
        (wrong, "neither the first nor the last"),
        (corrupt, "MD5 checksum failure"),
    ] {
        let dir = tempfile::tempdir()?;
        let work = dir.path();
        let cab = first_disc(work, 10)?;
        continuation(work, &bytes)?;
        let out = work.join("result");
        let err = cab.extract_file(1, &out, None).unwrap_err();
        assert!(err.to_string().contains(reason), "{err}");
        assert!(!out.exists());
    }
    Ok(())
}

#[test]
fn cabinet_must_be_unique_and_match_the_expected_disc_and_length() -> Result<()> {
    let data = volume(false, &STREAM[10..]);
    let bytes = data.as_slice();
    let entry = ("DATA3.CAB;1", bytes);
    let size = bytes.len() as u32;
    for (members, expected) in [
        (vec![entry], ("data2.cab", size)),
        (vec![entry], ("data3.cab", size + 1)),
        (vec![entry, ("data3.cab;2", bytes)], ("data3.cab", size)),
    ] {
        let dir = tempfile::tempdir()?;
        assert!(stage_disc(dir.path(), "disc.iso", &members, &[expected]).is_err());
    }
    Ok(())
}
