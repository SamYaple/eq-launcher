use super::*;
use std::{io::Cursor, sync::atomic::AtomicBool};
use zip::{ZipWriter, write::SimpleFileOptions};

const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
const DEF: &str = "cb8379ac2098aa165029e3938a51da0bcecfc008fd6795f401178647f96c5b34";
const IMAGES: [Disc<'static>; 5] = [
    ("set/1.iso", 3, ABC),
    ("set/2.iso", 3, DEF),
    ("set/3.iso", 3, ABC),
    ("set/4.iso", 3, DEF),
    ("set/5.iso", 3, ABC),
];

fn fixture() -> Vec<u8> {
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, _, hash) in IMAGES {
        writer.start_file(name, options).unwrap();
        writer
            .write_all(if hash == ABC { b"abc" } else { b"def" })
            .unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn control() -> Control<'static> {
    static CANCEL: AtomicBool = AtomicBool::new(false);
    Control {
        cancel: &CANCEL,
        progress: &|_, _| {},
    }
}

struct Job {
    _root: tempfile::TempDir,
    source: PathBuf,
    work: PathBuf,
}

impl Job {
    fn new() -> Result<Self> {
        let root = tempfile::tempdir()?;
        let base = root.path().canonicalize()?;
        let work = base.join("work");
        fs::create_dir(&work)?;
        Ok(Self {
            _root: root,
            source: base.join("source.zip"),
            work,
        })
    }

    fn reject(&self, bytes: &[u8], discs: &[Disc<'_>; 5]) -> String {
        fs::write(&self.source, bytes).unwrap();
        let error = extract(&self.source, &self.work, &control(), discs).unwrap_err();
        assert_eq!(fs::read_dir(&self.work).unwrap().count(), 0);
        assert_eq!(fs::read(&self.source).unwrap(), bytes);
        format!("{error:#}")
    }
}

#[test]
fn preserves_disc_order_and_existing_files() -> Result<()> {
    let job = Job::new()?;
    fs::write(&job.source, fixture())?;
    let events = std::cell::RefCell::new(Vec::new());
    let paths = extract(
        &job.source,
        &job.work,
        &Control {
            progress: &|done, total| events.borrow_mut().push((done, total)),
            ..control()
        },
        &IMAGES,
    )?;
    assert_eq!(paths.len(), 5);
    assert!(!job.work.join("set").exists());
    for (path, (_, _, expected)) in paths.iter().zip(IMAGES) {
        assert_eq!(path.parent(), Some(job.work.as_path()));
        assert_eq!(hash_file(path, &control())?, expected);
    }
    let events = events.into_inner();
    assert_eq!(events.first(), Some(&(0, 15)));
    assert_eq!(events.last(), Some(&(15, 15)));
    assert!(events.windows(2).all(|w| w[0].0 < w[1].0));
    assert!(extract(&job.source, &job.work, &control(), &IMAGES).is_err());
    assert_eq!(fs::read(&paths[0])?, b"abc");
    Ok(())
}

#[test]
fn rejects_missing_duplicate_redirected_or_ambiguous_members() -> Result<()> {
    let job = Job::new()?;
    let original = fixture();
    let end = original.len() - 22;
    let first = u32_at(&original, end + 16) as usize;
    let second = first + 46 + IMAGES[0].0.len();
    for index in [
        end + 10,    // member count
        second + 42, // overlapping or misaligned local header
        first + 8,   // encrypted
        first + 10,  // unsupported method
        first + 24,  // untrusted size
        30,          // local / central name disagreement
    ] {
        let mut bytes = original.clone();
        bytes[index] ^= 1;
        job.reject(&bytes, &IMAGES);
    }
    let mut duplicate = original.clone();
    duplicate[second + 46 + 4] = b'1';
    job.reject(&duplicate, &IMAGES);
    let mut traversal = original.clone();
    for pos in [30, first + 46] {
        traversal[pos..pos + 9].copy_from_slice(b"../ax.iso");
    }
    job.reject(&traversal, &IMAGES);
    assert!(!job.work.parent().unwrap().join("ax.iso").exists());
    let mut symlink = original.clone();
    symlink[first + 5] = 3; // Unix
    symlink[first + 40..first + 42].copy_from_slice(&0o120777u16.to_le_bytes());
    job.reject(&symlink, &IMAGES);
    job.reject(&original[..original.len() - 1], &IMAGES);
    Ok(())
}

#[test]
fn rejects_bad_crc_short_and_excess_output_and_bad_final_digest() -> Result<()> {
    let job = Job::new()?;
    let original = fixture();
    let first = u32_at(&original, original.len() - 6) as usize;
    let mut crc = original.clone();
    crc[first + 16] ^= 1;
    crc[14] ^= 1;
    assert!(
        job.reject(&crc, &IMAGES)
            .to_lowercase()
            .contains("checksum")
    );
    for (declared, message) in [(2u32, "oversized"), (4, "short")] {
        let mut bytes = original.clone();
        let mut discs = IMAGES;
        discs[0].1 = declared.into();
        for pos in [first + 24, 22] {
            bytes[pos..pos + 4].copy_from_slice(&declared.to_le_bytes());
        }
        assert!(job.reject(&bytes, &discs).contains(message));
    }
    let mut wrong = IMAGES;
    wrong[4].2 = DEF;
    assert!(
        job.reject(&original, &wrong)
            .contains("verify disc image 5")
    );
    Ok(())
}

#[test]
fn cancellation_discards_current_and_previous_images() -> Result<()> {
    let job = Job::new()?;
    fs::write(&job.source, fixture())?;
    let cancel = AtomicBool::new(false);
    let control = Control {
        cancel: &cancel,
        progress: &|done, _| {
            if done > 3 {
                cancel.store(true, Ordering::Relaxed);
            }
        },
    };
    let result = extract(&job.source, &job.work, &control, &IMAGES);
    assert_eq!(result.unwrap_err().to_string(), "cancelled");
    assert_eq!(fs::read_dir(&job.work)?.count(), 0);
    Ok(())
}
