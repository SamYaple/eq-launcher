use super::*;
use std::sync::atomic::AtomicBool;

const GOOD: &[u8] = b"abcdef";
const ETAG: &str = "\"version-a\"";
const HASH: &str = "bef57ec7f53a6d40beb640a780a639c83bc29ac8a9816f1fc6c5c6dcd93c4721";

fn job<'a>(
    parent: &'a Path,
    dest: &'a Path,
    reviewed: Option<&'a Record>,
    control: &'a Control<'a>,
) -> Job<'a> {
    Job {
        parent,
        dest,
        reviewed,
        control,
        size: GOOD.len() as u64,
        expected: HASH,
        stage: &|_| {},
    }
}

fn control() -> Control<'static> {
    static STOP: AtomicBool = AtomicBool::new(false);
    Control {
        cancel: &STOP,
        progress: &|_, _| {},
    }
}

fn interrupted(parent: &Path, initial: &[u8]) -> Result<Record> {
    assert!(review(parent)?.is_none());
    let dest = parent.join("media.zip");
    let mut offsets = Vec::new();
    let result = job(parent, &dest, None, &control()).run(Pace::new(None)?, |offset, validator| {
        offsets.push(offset);
        assert_eq!(validator, (offset > 0).then_some(ETAG));
        Ok(Reply::Body(&initial[offset as usize..], Some(ETAG.into())))
    });
    assert!(result.is_err() && !dest.exists());
    assert_eq!(offsets, [0, initial.len() as u64, initial.len() as u64]);
    review(parent)?.context("Missing checkpoint")
}

#[test]
fn restart_verifies_prefix_drops_uncommitted_tail_and_preserves_neighbors() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let parent = tmp.path().canonicalize()?;
    let dest = parent.join("media.zip");
    let saved = interrupted(&parent, b"abc")?;
    let cache = parent.join(DIR);
    fs::write(cache.join(PART), b"abcJUNK")?;
    fs::write(cache.join("keep"), b"private")?;
    let plan = crate::space::with_available(&[u64::MAX], || {
        crate::titanium::preview(&parent.join("new"), crate::titanium::Source::Archive)
    })?;
    assert_eq!(plan.saved_archive_bytes(), 3);
    assert_eq!(fs::read(cache.join(PART))?, b"abcJUNK");
    job(&parent, &dest, Some(&saved), &control()).run(Pace::new(None)?, |offset, validator| {
        assert_eq!((offset, validator), (3, Some(ETAG)));
        Ok(Reply::Body(&GOOD[3..], Some(ETAG.into())))
    })?;
    assert_eq!(fs::read(&dest)?, GOOD);
    assert_eq!(fs::read(cache.join("keep"))?, b"private");
    assert!(!cache.join(PART).exists() && !cache.join(RECEIPT).exists());
    Ok(())
}

#[test]
fn cancelled_transfer_can_finish_offline_after_restart() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let parent = tmp.path().canonicalize()?;
    let dest = parent.join("media.zip");
    let stop = AtomicBool::new(false);
    let ctl = Control {
        cancel: &stop,
        progress: &|done, total| {
            if done == total {
                stop.store(true, Ordering::Relaxed);
            }
        },
    };
    let result =
        job(&parent, &dest, None, &ctl).run(Pace::new(None)?, |_, _| Ok(Reply::Body(GOOD, None)));
    assert!(result.is_err() && !dest.exists());
    let saved = review(&parent)?.unwrap();
    assert_eq!(saved.bytes, 6);
    job(&parent, &dest, Some(&saved), &control())
        .run(Pace::new(None)?, |_, _| -> Result<Reply<&[u8]>> {
            panic!("complete checkpoint contacted the server")
        })?;
    assert_eq!(fs::read(&dest)?, GOOD);
    assert!(!parent.join(DIR).exists());
    Ok(())
}

#[test]
fn damaged_or_truncated_prefix_restarts_before_request() -> Result<()> {
    for damage in [&b"BAD"[..], &b"a"[..]] {
        let tmp = tempfile::tempdir()?;
        let parent = tmp.path().canonicalize()?;
        let dest = parent.join("media.zip");
        let saved = interrupted(&parent, b"abc")?;
        fs::write(parent.join(DIR).join(PART), damage)?;
        job(&parent, &dest, Some(&saved), &control()).run(
            Pace::new(None)?,
            |offset, validator| {
                assert_eq!((offset, validator), (0, None));
                Ok(Reply::Body(GOOD, None))
            },
        )?;
        assert_eq!(fs::read(&dest)?, GOOD);
    }
    Ok(())
}

#[test]
fn changed_entity_or_failed_pin_never_mixes_releases() -> Result<()> {
    for changed in [false, true] {
        let tmp = tempfile::tempdir()?;
        let parent = tmp.path().canonicalize()?;
        let dest = parent.join("media.zip");
        let saved = interrupted(&parent, b"abc")?;
        let mut requests = Vec::new();
        job(&parent, &dest, Some(&saved), &control()).run(Pace::new(None)?, |offset, _| {
            requests.push(offset);
            if offset == 0 {
                return Ok(Reply::Body(GOOD, None));
            }
            if changed {
                return Ok(Reply::Restart);
            }
            Ok(Reply::Body(&b"BAD"[..], Some(ETAG.into())))
        })?;
        assert_eq!(requests, [3, 0]);
        assert_eq!(fs::read(&dest)?, GOOD);
    }
    Ok(())
}

#[test]
fn wrong_whole_archive_does_not_loop_or_reach_staging() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let parent = tmp.path().canonicalize()?;
    let dest = parent.join("media.zip");
    let mut count = 0;
    let result = job(&parent, &dest, None, &control()).run(Pace::new(None)?, |_, _| {
        count += 1;
        Ok(Reply::Body(&b"xxxxxx"[..], None))
    });
    assert!(result.is_err() && !dest.exists());
    assert_eq!(count, 1);
    assert_eq!(review(&parent)?.unwrap().bytes, 0);
    Ok(())
}

#[test]
fn locked_and_changed_downloads_block_cleanup_and_network() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let parent = tmp.path().canonicalize()?;
    let saved = interrupted(&parent, b"abc")?;
    let mut owner = Cache::open(&parent, Some(&saved))?;
    assert!(discard(&parent, &saved).is_err());
    owner.reset()?;
    drop(owner);
    assert!(discard(&parent, &saved).is_err());
    let result = job(&parent, &parent.join("media.zip"), Some(&saved), &control())
        .run(Pace::new(None)?, |_, _| -> Result<Reply<&[u8]>> {
            panic!("stale plan attempted transfer")
        });
    assert!(result.is_err());
    let plan = crate::space::with_available(&[u64::MAX], || {
        crate::titanium::preview(&parent.join("new"), crate::titanium::Source::Archive)
    })?;
    plan.discard_archive()?;
    assert!(!parent.join(DIR).exists());
    Ok(())
}

#[test]
fn no_space_blocks_install_but_allows_reviewed_discard_only() -> Result<()> {
    use crate::titanium::{Source, preview, review_archive_discard};
    let tmp = tempfile::tempdir()?;
    let parent = tmp.path().canonicalize()?;
    let target = parent.join("new");
    assert!(review_archive_discard(&target).is_err());
    assert_eq!(parent.read_dir()?.count(), 0);
    let saved = interrupted(&parent, b"abc")?;
    let cache = parent.join(DIR);
    fs::write(cache.join(PART), b"abcTAIL")?;
    fs::write(cache.join("keep"), b"keep")?;
    let marker = fs::read(cache.join(RECEIPT))?;
    let token = crate::space::with_available(&[0], || {
        let error = preview(&target, Source::Archive).unwrap_err();
        assert!(error.to_string().contains("Insufficient disk space"));
        review_archive_discard(&target)
    })?;
    assert_eq!(token.destination(), target);
    assert_eq!(token.cache_directory(), cache.canonicalize()?);
    assert_eq!(token.bytes(), 7);
    assert_eq!(review(&parent)?, Some(saved));
    assert_eq!(fs::read(cache.join(RECEIPT))?, marker);
    assert_eq!(fs::read(cache.join(PART))?, b"abcTAIL");
    token.discard()?;
    assert!(review_archive_discard(&target).is_err());
    assert!(!cache.join(PART).exists() && !cache.join(RECEIPT).exists());
    assert_eq!(fs::read(cache.join("keep"))?, b"keep");
    assert!(!target.exists());
    Ok(())
}

#[test]
fn discard_refuses_changed_target_cache_file_and_locked_transfer() -> Result<()> {
    use crate::titanium::review_archive_discard;
    let tmp = tempfile::tempdir()?;
    let parent = tmp.path().canonicalize()?;
    let target = parent.join("new");
    let saved = interrupted(&parent, b"abc")?;
    let part = parent.join(DIR).join(PART);
    let review = || review_archive_discard(&target);
    let stale = review()?;
    fs::create_dir(&target)?;
    assert!(stale.discard().is_err());
    fs::remove_dir(&target)?;
    let stale = review()?;
    let owner = Cache::open(&parent, Some(&saved))?;
    assert!(stale.discard().is_err());
    drop(owner);
    for file in [part.clone(), parent.join(DIR).join(RECEIPT)] {
        let stale = review()?;
        let original = file.with_extension("old");
        fs::rename(&file, &original)?;
        fs::copy(&original, &file)?;
        assert!(stale.discard().is_err());
        assert_eq!(fs::read(&file)?, fs::read(original)?);
    }
    let stale = review()?;
    fs::write(&part, b"longer")?;
    assert!(stale.discard().is_err());
    assert_eq!(fs::read(&part)?, b"longer");
    Ok(())
}

#[test]
fn linked_files_and_broken_metadata_are_never_replaced() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let parent = tmp.path().canonicalize()?;
    let saved = interrupted(&parent, b"abc")?;
    let dir = parent.join(DIR);
    let other = parent.join("other");
    fs::hard_link(dir.join(PART), &other)?;
    assert!(review(&parent).is_err() && discard(&parent, &saved).is_err());
    assert_eq!(fs::read(&other)?, b"abc");
    fs::remove_file(&other)?;
    fs::write(dir.join(RECEIPT), b"unrelated")?;
    assert!(review(&parent).is_err() && discard(&parent, &saved).is_err());
    assert_eq!(fs::read(dir.join(PART))?, b"abc");
    Ok(())
}

#[test]
fn if_range_requires_matching_validators_and_bounded_ranges() -> Result<()> {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_RANGE,
        format!("bytes 3-{}/{ZIP_SIZE}", ZIP_SIZE - 1).parse()?,
    );
    let partial = StatusCode::PARTIAL_CONTENT;
    let restart = |headers: &HeaderMap, status| -> Result<bool> {
        Ok(matches!(
            qualify(status, headers, 3, Some(ETAG), ())?,
            Reply::Restart
        ))
    };
    assert!(restart(&headers, partial)?);
    headers.insert(header::ETAG, ETAG.parse()?);
    assert!(!restart(&headers, partial)?);
    assert!(restart(&headers, StatusCode::OK)?);
    assert!(restart(&headers, StatusCode::RANGE_NOT_SATISFIABLE)?);
    assert!(restart(&headers, StatusCode::NOT_FOUND).is_err());
    headers.insert(header::ETAG, "\"other\"".parse()?);
    assert!(restart(&headers, partial)?);
    headers.insert(header::ETAG, "W/\"version-a\"".parse()?);
    assert!(restart(&headers, partial)?);
    let modified = "Wed, 21 Oct 2015 07:28:00 GMT";
    headers.insert(header::LAST_MODIFIED, modified.parse()?);
    assert!(matches!(
        qualify(partial, &headers, 3, Some(modified), ())?,
        Reply::Body(_, Some(_))
    ));
    headers.append(header::ETAG, ETAG.parse()?);
    assert!(restart(&headers, partial).is_err());
    assert!(!valid_validator("W/\"weak\"") && !valid_validator("\"x\"\r\nfoo"));
    Ok(())
}
#[test]
fn midstream_cancel_and_cancel_during_resume_preserve_checkpoint() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let parent = tmp.path().canonicalize()?;
    let dest = parent.join("media.zip");
    let stop = AtomicBool::new(false);
    let ctl = Control {
        cancel: &stop,
        progress: &|done, _| {
            if done > 0 {
                stop.store(true, Ordering::Relaxed);
            }
        },
    };
    let mut download = job(&parent, &dest, None, &ctl);
    download.size = 512 * 1024;
    assert!(
        download
            .run(Pace::new(None)?, |_, _| Ok(Reply::Body(
                std::io::repeat(1),
                None
            )))
            .is_err()
    );
    let saved = review(&parent)?.unwrap();
    assert_eq!(saved.bytes, 256 * 1024);
    stop.store(false, Ordering::Relaxed);
    let mut retry = job(&parent, &dest, Some(&saved), &ctl);
    retry.size = download.size;
    assert!(
        retry
            .run(Pace::new(None)?, |_, _| -> Result<Reply<&[u8]>> {
                panic!("cancelled recovery contacted the server")
            })
            .is_err()
    );
    assert_eq!(review(&parent)?.as_ref(), Some(&saved));
    assert!(!dest.exists());
    Ok(())
}

#[test]
fn hard_stop_recovers_last_durable_checkpoint() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let parent = tmp.path().canonicalize()?;
    let mut cache = Cache::open(&parent, None)?;
    cache.append(&vec![7; INTERVAL as usize])?;
    cache.append(b"unflushed")?;
    drop(cache);
    let saved = review(&parent)?.unwrap();
    assert_eq!(saved.bytes, INTERVAL);
    let mut cache = Cache::open(&parent, Some(&saved))?;
    assert!(cache.recover(&control())?);
    assert_eq!(cache.file.metadata()?.len(), INTERVAL);
    Ok(())
}

#[test]
fn completed_download_cannot_overwrite_a_staged_file() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let parent = tmp.path().canonicalize()?;
    let dest = parent.join("media.zip");
    fs::write(&dest, b"keep")?;
    let result = job(&parent, &dest, None, &control())
        .run(Pace::new(None)?, |_, _| Ok(Reply::Body(GOOD, None)));
    assert!(result.is_err());
    assert_eq!(fs::read(&dest)?, b"keep");
    assert_eq!(review(&parent)?.unwrap().bytes, 6);
    Ok(())
}
