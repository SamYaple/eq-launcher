//! The fixed Internet Archive item only. The caller verifies the complete
//! ZIP digest before opening the archive and owns failed-job cleanup.
use super::{URL, ZIP_SIZE};
use crate::Control;
use anyhow::{Context, Result, ensure};
use reqwest::{
    StatusCode, Url,
    blocking::{Client, Response},
    header::{self, HeaderMap},
    redirect,
};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

fn permitted(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url
            .host_str()
            .is_some_and(|host| host == "archive.org" || host.ends_with(".archive.org"))
}

fn client() -> Result<Client> {
    // Respect a provider installed by the host application. Concurrent
    // callers can safely race to install the same default.
    #[allow(
        deprecated,
        reason = "Use the configured ring provider for conventional TLS with platform certificate verification"
    )]
    let _ = rustls::crypto::ring::default_provider().install_default();
    Ok(Client::builder()
        .https_only(true)
        .no_proxy()
        .referer(false)
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(25))
        .redirect(redirect::Policy::custom(|attempt| {
            if attempt.previous().len() <= 5 && permitted(attempt.url()) {
                attempt.follow()
            } else {
                attempt.error("Internet Archive redirect refused")
            }
        }))
        .build()?)
}

fn request(client: &Client, start: u64, end: u64) -> Result<Response> {
    let url = Url::parse(URL)?;
    ensure!(
        permitted(&url) && start < end && end <= ZIP_SIZE,
        "invalid archive request"
    );
    let mut req = client.get(url).header(header::ACCEPT_ENCODING, "identity");
    if start != 0 || end != ZIP_SIZE {
        req = req.header(header::RANGE, format!("bytes={start}-{}", end - 1));
    }
    let response = req.send().map_err(|error| error.without_url())?;
    validate(response.status(), response.headers(), start, end)?;
    Ok(response)
}

fn validate(status: StatusCode, headers: &HeaderMap, start: u64, end: u64) -> Result<()> {
    if status == StatusCode::PARTIAL_CONTENT {
        let range = format!("bytes {start}-{}/{ZIP_SIZE}", end - 1);
        ensure!(
            headers
                .get(header::CONTENT_RANGE)
                .is_some_and(|value| value == range.as_str()),
            "Internet Archive returned an unexpected byte range"
        );
    } else {
        ensure!(
            status == StatusCode::OK
                && start == 0
                && end == ZIP_SIZE
                && !headers.contains_key(header::CONTENT_RANGE),
            "Expected the requested archive bytes, received HTTP {status}"
        );
    }
    if let Some(len) = headers.get(header::CONTENT_LENGTH) {
        ensure!(
            len.to_str()?.parse::<u64>()? == end - start,
            "unexpected archive length"
        );
    }
    ensure!(
        headers
            .get(header::CONTENT_ENCODING)
            .is_none_or(|v| v == "identity"),
        "unexpected archive encoding"
    );
    Ok(())
}

fn check(control: &Control<'_>, since: Instant) -> Result<()> {
    ensure!(!control.cancel.load(Ordering::Relaxed), "cancelled");
    ensure!(
        since.elapsed() < Duration::from_secs(24 * 3600),
        "archive download timed out"
    );
    Ok(())
}

/// Only retry interrupted reads within this job. Never reuse bytes from an
/// earlier download. A resumed response must cover precisely the remainder.
fn transfer<R: Read>(
    mut output: impl Write,
    control: &Control<'_>,
    total: u64,
    mut open: impl FnMut(u64) -> Result<R>,
) -> Result<()> {
    let since = Instant::now();
    let size = usize::try_from(total)?;
    let mut buffer = vec![0; 128 * 1024];
    let mut done = 0;
    let mut reported = 0;
    (control.progress)(0, size);
    for attempt in 0..3 {
        check(control, since)?;
        let mut input = open(done as u64).context("Could not fetch the Titanium ZIP")?;
        loop {
            check(control, since)?;
            let limit = buffer.len().min((size - done).saturating_add(1));
            let n = match input.read(&mut buffer[..limit]) {
                Ok(0) if done == size => return check(control, since),
                Ok(0) | Err(_) if attempt < 2 && done < size => break,
                Ok(0) => anyhow::bail!("Internet Archive transfer ended early after {done} bytes"),
                Err(e) => return Err(e).context("Could not read the Titanium ZIP"),
                Ok(n) => n,
            };
            check(control, since)?;
            ensure!(
                n <= size - done,
                "Internet Archive sent more than the expected ZIP size"
            );
            output.write_all(&buffer[..n])?;
            done += n;
            if done == size || done - reported >= 256 * 1024 {
                (control.progress)(done, size);
                reported = done;
            }
        }
    }
    anyhow::bail!("archive download interrupted")
}

pub(super) fn download(dest: &Path, control: &Control<'_>) -> Result<()> {
    check(control, Instant::now())?;
    let client = client()?;
    let mut output = File::create_new(dest)?;
    transfer(&mut output, control, ZIP_SIZE, |start| {
        request(&client, start, ZIP_SIZE)
    })?;
    output.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::sync::atomic::AtomicBool;

    fn control() -> Control<'static> {
        static CANCEL: AtomicBool = AtomicBool::new(false);
        Control {
            cancel: &CANCEL,
            progress: &|_, _| {},
        }
    }

    #[test]
    fn only_archive_https_and_credential_free_mirrors_are_permitted() {
        assert!(permitted(&Url::parse(URL).unwrap()));
        assert!(permitted(
            &Url::parse("https://ia123.us.archive.org/data").unwrap()
        ));
        for url in [
            "http://archive.org/test",
            "https://archive.org.example/test",
            "https://notarchive.org/test",
            "https://archive.org:8080/test",
            "https://name:pass@ia.archive.org/test",
            "https://archive.org@elsewhere.test/",
            "file:///sample.zip",
        ] {
            assert!(!permitted(&Url::parse(url).unwrap()), "{url}");
        }
    }

    #[test]
    fn range_response_must_match_offset_length_and_total() {
        let mut headers = HeaderMap::new();
        let ok = StatusCode::OK;
        let partial = StatusCode::PARTIAL_CONTENT;
        assert!(validate(ok, &headers, 0, ZIP_SIZE).is_ok());
        assert!(validate(StatusCode::NOT_FOUND, &headers, 0, ZIP_SIZE).is_err());
        assert!(validate(ok, &headers, 10, ZIP_SIZE).is_err());
        assert!(validate(partial, &headers, 10, ZIP_SIZE).is_err());
        headers.insert(
            header::CONTENT_RANGE,
            format!("bytes 10-19/{ZIP_SIZE}").parse().unwrap(),
        );
        headers.insert(header::CONTENT_LENGTH, "10".parse().unwrap());
        assert!(validate(partial, &headers, 10, 20).is_ok());
        assert!(validate(partial, &headers, 11, 21).is_err());
        headers.insert(header::CONTENT_LENGTH, "11".parse().unwrap());
        assert!(validate(partial, &headers, 10, 20).is_err());
        headers.insert(header::CONTENT_LENGTH, "10".parse().unwrap());
        headers.insert(header::CONTENT_ENCODING, "gzip".parse().unwrap());
        assert!(validate(partial, &headers, 10, 20).is_err());
    }

    #[test]
    fn truncated_response_resumes_without_appending_duplicate_bytes() {
        let mut offsets = Vec::new();
        let mut bytes = Vec::new();
        let progress = Cell::new((0, 0));
        transfer(
            &mut bytes,
            &Control {
                cancel: control().cancel,
                progress: &|n, total| progress.set((n, total)),
            },
            6,
            |offset| {
                offsets.push(offset);
                Ok(if offset == 0 {
                    &b"ab"[..]
                } else {
                    &b"cdef"[..]
                })
            },
        )
        .unwrap();
        assert_eq!(offsets, [0, 2]);
        assert_eq!(bytes, b"abcdef");
        assert_eq!(progress.get(), (6, 6));
    }

    #[test]
    fn bounded_output_retries_and_cancellation() {
        let mut tries = 0;
        assert!(
            transfer(std::io::sink(), &control(), 3, |_| {
                tries += 1;
                Ok(std::io::empty())
            })
            .is_err()
        );
        assert_eq!(tries, 3);
        let mut bytes = Vec::new();
        assert!(transfer(&mut bytes, &control(), 3, |_| Ok(&b"abcd"[..])).is_err());
        assert!(bytes.len() <= 3);
        let cancel = AtomicBool::new(false);
        assert!(
            transfer(
                &mut bytes,
                &Control {
                    cancel: &cancel,
                    progress: &|_, _| {}
                },
                3,
                |_| {
                    cancel.store(true, Ordering::Relaxed);
                    Ok(&b"abc"[..])
                }
            )
            .is_err()
        );
        assert!(bytes.is_empty());
    }

    #[test]
    fn cancelled_job_never_creates_a_zip() {
        let tmp = tempfile::tempdir().unwrap();
        let zip = tmp.path().join("archive.zip");
        let cancelled = AtomicBool::new(true);
        assert!(
            download(
                &zip,
                &Control {
                    cancel: &cancelled,
                    progress: &|_, _| {}
                }
            )
            .is_err()
        );
        assert!(!zip.exists());
    }
}
