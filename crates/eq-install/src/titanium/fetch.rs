//! Download only the Internet Archive ZIP authorized by the signed resource
//! list. The caller also checks compatibility before opening the ZIP.
//! The optional byte rate limits response body reads. TLS and socket buffers
//! may read ahead, and headers, retransmissions and other traffic are extra.
pub(super) mod resume;
use super::{ZIP_HASH, ZIP_SIZE};
use crate::Control;
use anyhow::{Context, Result, ensure};
use reqwest::{
    StatusCode, Url,
    blocking::{Client, Response},
    header::{self, HeaderMap},
    redirect,
};
use std::{
    io::Read,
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

fn strong(value: &str) -> bool {
    (2..=256).contains(&value.len())
        && value.starts_with('"')
        && value.ends_with('"')
        && value.as_bytes()[1..value.len() - 1]
            .iter()
            .all(|b| b.is_ascii_graphic() && *b != b'"')
}

fn date(value: &str) -> bool {
    // Only forward a single, printable IMF-fixdate, never arbitrary saved headers.
    let template = b"AAA, 00 AAA 0000 00:00:00 GMT";
    value.len() == template.len()
        && value.bytes().zip(template).all(|(b, token)| match token {
            b'A' => b.is_ascii_alphabetic(),
            b'0' => b.is_ascii_digit(),
            c => b == *c,
        })
}

fn valid_validator(value: &str) -> bool {
    strong(value) || date(value)
}

enum Reply<R> {
    Restart,
    Body(R, Option<String>),
}

fn archive_url(raw: &str, size: u64, digest: &str) -> Result<Url> {
    // The offline preview, resume checkpoint and unpacker all describe the
    // same five-disc layout. A signed URL change cannot change that contract.
    ensure!(
        size == ZIP_SIZE && digest == ZIP_HASH,
        "This Titanium archive requires a newer launcher"
    );
    let url = Url::parse(raw)?;
    ensure!(
        permitted(&url) && url.as_str() == raw && url.query().is_none() && url.fragment().is_none(),
        "Invalid Titanium archive URL"
    );
    Ok(url)
}

fn request(
    client: &Client,
    url: &Url,
    start: u64,
    validator: Option<&str>,
) -> Result<Reply<Response>> {
    ensure!(
        permitted(url) && start < ZIP_SIZE,
        "invalid archive request"
    );
    let mut req = client
        .get(url.clone())
        .header(header::ACCEPT_ENCODING, "identity");
    if start > 0 {
        req = req.header(header::RANGE, format!("bytes={start}-{}", ZIP_SIZE - 1));
        if let Some(value) = validator {
            ensure!(valid_validator(value), "Invalid resume validator");
            req = req.header(header::IF_RANGE, value);
        }
    }
    let response = req.send().map_err(|error| error.without_url())?;
    let headers = response.headers().clone();
    qualify(response.status(), &headers, start, validator, response)
}

fn qualify<R>(
    status: StatusCode,
    headers: &HeaderMap,
    start: u64,
    prior: Option<&str>,
    body: R,
) -> Result<Reply<R>> {
    // An ignored range or failed If-Range must never be appended. Recheck
    // free space before making an entirely new request from byte zero.
    if start > 0 && matches!(status, StatusCode::OK | StatusCode::RANGE_NOT_SATISFIABLE) {
        return Ok(Reply::Restart);
    }
    for key in [
        header::CONTENT_RANGE,
        header::CONTENT_LENGTH,
        header::CONTENT_ENCODING,
        header::ETAG,
        header::LAST_MODIFIED,
    ] {
        ensure!(
            headers.get_all(key).iter().count() <= 1,
            "Repeated Archive response header"
        );
    }
    validate(status, headers, start, ZIP_SIZE)?;
    let validator = headers
        .get(header::ETAG)
        .and_then(|v| v.to_str().ok())
        .filter(|s| strong(s))
        .or_else(|| {
            headers
                .get(header::LAST_MODIFIED)
                .and_then(|v| v.to_str().ok())
                .filter(|s| date(s))
        });
    if start > 0 && prior != validator {
        return Ok(Reply::Restart);
    }
    Ok(Reply::Body(body, validator.map(str::to_owned)))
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

/// Keep at most 50 ms of credit (at least one byte), even after a stall.
/// Credit uses billionths of a byte to retain fractions between short reads.
pub(crate) struct Pace {
    budget: crate::transfers::DownloadBudget,
    rate: Option<u64>,
    credit: u128,
    measured: Duration,
    started: Instant,
    paused: Duration,
}

impl Pace {
    const BYTE: u128 = 1_000_000_000;

    pub(crate) fn new(rate: Option<u64>) -> Result<Self> {
        ensure!(rate != Some(0), "Download rate must be positive");
        Ok(Self {
            budget: crate::transfers::DownloadBudget::new(rate)?,
            rate,
            credit: 0,
            measured: Duration::ZERO,
            started: Instant::now(),
            paused: Duration::ZERO,
        })
    }

    fn check(&self, control: &Control<'_>) -> Result<()> {
        ensure!(!control.cancel.load(Ordering::Relaxed), "cancelled");
        ensure!(
            !self.expired(self.started.elapsed()),
            "archive download timed out"
        );
        Ok(())
    }

    fn expired(&self, elapsed: Duration) -> bool {
        elapsed.saturating_sub(self.paused) >= Duration::from_secs(24 * 3600)
    }

    /// Return bytes permitted now, or the wait for the next small batch.
    fn allowance(&mut self, elapsed: Duration, max: usize) -> Result<usize, Duration> {
        let Some(rate) = self.rate else {
            return Ok(max);
        };
        let rate = u128::from(rate);
        let capacity = (rate / 20).max(1) * Self::BYTE;
        let nanos = elapsed.saturating_sub(self.measured).as_nanos();
        self.measured = elapsed;
        self.credit = self
            .credit
            .saturating_add(nanos.saturating_mul(rate))
            .min(capacity);
        // Wait for a useful batch instead of spinning on one-byte reads.
        let batch = (rate / 40).max(1).min(max as u128) * Self::BYTE;
        if self.credit >= batch {
            return Ok((self.credit / Self::BYTE).min(max as u128) as usize);
        }
        let nanos = (batch - self.credit).div_ceil(rate);
        Err(Duration::from_nanos(nanos as u64))
    }

    pub(crate) fn charge(&mut self, bytes: usize, control: &Control<'_>) -> Result<()> {
        if self.rate.is_some() {
            self.credit -= bytes as u128 * Self::BYTE;
            let start = Instant::now();
            self.budget
                .charge(bytes, || control.cancel.load(Ordering::Relaxed))?;
            self.paused += start.elapsed();
        }
        Ok(())
    }

    pub(crate) fn limit(
        &mut self,
        control: &Control<'_>,
        max: usize,
        mut sleep: impl FnMut(Duration),
    ) -> Result<usize> {
        loop {
            self.check(control)?;
            let wait = match self.allowance(self.started.elapsed(), max) {
                Ok(bytes) => return Ok(bytes),
                Err(wait) => wait,
            };
            // Sleep outside reqwest's blocking read timeout, and exclude only
            // intentional waits from the job's network time budget.
            let before = Instant::now();
            sleep(wait.min(Duration::from_millis(25)));
            self.paused += before.elapsed();
        }
    }
}

// Read exactly one bounded response. A short response can be continued
// with a new request. Never append an overrun, even before final hashing.
fn pump(
    mut input: impl Read,
    mut append: impl FnMut(&[u8]) -> Result<()>,
    control: &Control<'_>,
    size: usize,
    mut done: usize,
    pace: &mut Pace,
) -> Result<bool> {
    let mut buffer = vec![0; 128 * 1024];
    let mut reported = done;
    let report_step = pace.rate.unwrap_or(u64::MAX).min(256 * 1024) as usize;
    (control.progress)(done, size);
    loop {
        let max = buffer.len().min((size - done).saturating_add(1));
        let limit = pace.limit(control, max, std::thread::sleep)?;
        let n = match input.read(&mut buffer[..limit]) {
            Ok(0) => {
                pace.check(control)?;
                return Ok(done == size);
            }
            Err(_) if done < size => return Ok(false),
            Err(e) => return Err(e).context("Could not read the Titanium ZIP"),
            Ok(n) => n,
        };
        pace.check(control)?;
        pace.charge(n, control)?;
        ensure!(
            n <= size - done,
            "Internet Archive sent more than the expected ZIP size"
        );
        append(&buffer[..n])?;
        done += n;
        if done == size || done - reported >= report_step {
            (control.progress)(done, size);
            reported = done;
        }
    }
}

pub(super) fn download(
    plan: &super::Plan,
    dest: &std::path::Path,
    control: &Control<'_>,
    stage: &dyn Fn(&'static str),
) -> Result<()> {
    let pace = Pace::new(plan.settings.bytes_per_second())?;
    pace.check(control)?;
    // Reauthorize each approved job, including a complete saved download.
    // Keep this one signed URL through all range requests and retries.
    (stage)("Checking signed Titanium download");
    let resources = crate::resources::load(control)?;
    let media = resources.archive()?;
    pace.check(control)?;
    let url = archive_url(&media.url, media.size, &media.sha256)?;
    let client = client()?;
    resume::Job {
        parent: &plan.parent,
        reviewed: plan.saved.as_ref(),
        dest,
        control,
        stage,
        size: media.size,
        expected: &media.sha256,
    }
    .run(pace, |offset, validator| {
        plan.archive_budget(offset)?;
        request(&client, &url, offset, validator)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::io::Write;

    fn transfer<R: Read>(
        mut output: impl Write,
        control: &Control<'_>,
        total: u64,
        mut pace: Pace,
        mut open: impl FnMut(u64) -> Result<R>,
    ) -> Result<()> {
        let mut offset = 0;
        for _ in 0..3 {
            pace.check(control)?;
            let start = offset;
            if pump(
                open(start as u64)?,
                |bytes| {
                    output.write_all(bytes)?;
                    offset += bytes.len();
                    Ok(())
                },
                control,
                total as usize,
                start,
                &mut pace,
            )? {
                return Ok(());
            }
        }
        anyhow::bail!("archive download interrupted")
    }
    use std::sync::atomic::AtomicBool;

    fn control() -> Control<'static> {
        static CANCEL: AtomicBool = AtomicBool::new(false);
        Control {
            cancel: &CANCEL,
            progress: &|_, _| {},
        }
    }

    #[test]
    fn configured_decimal_rate_bounds_a_fast_synthetic_source() -> Result<()> {
        let prefs = crate::transfers::Settings {
            max_download_mb_per_sec: 60,
            ..Default::default()
        };
        let bytes = 12_000_000;
        let start = Instant::now();
        transfer(
            std::io::sink(),
            &control(),
            bytes,
            Pace::new(prefs.bytes_per_second())?,
            |offset| Ok(std::io::repeat(0).take(bytes - offset)),
        )?;
        assert!(start.elapsed() >= Duration::from_millis(200));
        Ok(())
    }

    #[test]
    fn unlimited_is_unpaced_and_zero_is_invalid() {
        let mut unlimited = Pace::new(None).unwrap();
        assert_eq!(
            unlimited.allowance(Duration::ZERO, 128 * 1024),
            Ok(128 * 1024)
        );
        unlimited.charge(128 * 1024, &control()).unwrap();
        assert_eq!(unlimited.allowance(Duration::ZERO, 10), Ok(10));
        assert!(Pace::new(Some(0)).is_err());
    }

    #[test]
    fn pace_limits_bursts_and_keeps_partial_read_credit_across_retries() {
        let mut pace = Pace::new(Some(1000)).unwrap();
        let ms = Duration::from_millis;
        assert_eq!(pace.allowance(ms(0), 256), Err(ms(25)));
        assert_eq!(pace.allowance(ms(25), 256), Ok(25));
        // A short read before an interruption charges only bytes received.
        pace.charge(20, &control()).unwrap();
        assert_eq!(pace.allowance(ms(25), 256), Err(ms(20)));
        assert_eq!(pace.allowance(ms(45), 256), Ok(25));
        // A long reconnect cannot bank an unlimited burst.
        assert_eq!(pace.allowance(ms(60_000), 256), Ok(50));
        pace.charge(50, &control()).unwrap();
        assert_eq!(pace.allowance(ms(60_000), 5), Err(ms(5)));
        assert_eq!(pace.allowance(ms(60_010), 5), Ok(5));
    }

    #[test]
    fn concurrent_http_and_torrent_payloads_share_the_limit() -> Result<()> {
        let rate = Some(1_000_000);
        let start = Instant::now();
        let peer = std::thread::spawn(move || -> Result<()> {
            let budget = crate::transfers::DownloadBudget::new(rate)?;
            for _ in 0..16 {
                budget.charge(16_000, || false)?;
            }
            Ok(())
        });
        transfer(
            std::io::sink(),
            &control(),
            256_000,
            Pace::new(rate)?,
            |offset| Ok(std::io::repeat(1).take(256_000 - offset)),
        )?;
        peer.join().unwrap()?;
        assert!(start.elapsed() >= Duration::from_millis(512));
        Ok(())
    }

    #[test]
    fn waits_check_cancellation_and_do_not_consume_the_transfer_budget() {
        let cancel = AtomicBool::new(false);
        let control = Control {
            cancel: &cancel,
            progress: &|_, _| {},
        };
        let mut pace = Pace::new(Some(1)).unwrap();
        let result = pace.limit(&control, 128, |delay| {
            assert!(delay <= Duration::from_millis(25));
            cancel.store(true, Ordering::Relaxed);
        });
        assert_eq!(result.unwrap_err().to_string(), "cancelled");
        let day = Duration::from_secs(24 * 3600);
        pace.paused = day;
        assert!(!pace.expired(day + Duration::from_secs(1)));
        assert!(pace.expired(day + day));
    }

    #[test]
    fn slow_and_extreme_rates_keep_integer_precision() {
        let mut slow = Pace::new(Some(3)).unwrap();
        let nanos = Duration::from_nanos;
        assert_eq!(slow.allowance(nanos(0), 32), Err(nanos(333_333_334)));
        assert_eq!(slow.allowance(nanos(333_333_333), 32), Err(nanos(1)));
        assert_eq!(slow.allowance(nanos(333_333_334), 32), Ok(1));
        let mut fast = Pace::new(Some(u64::MAX)).unwrap();
        assert_eq!(fast.allowance(Duration::MAX, 4096), Ok(4096));
    }

    #[test]
    fn signed_location_can_change_but_media_must_match_the_reviewed_layout() -> Result<()> {
        for location in [
            "https://archive.org/download/demo/discs.zip",
            "https://archive.org/download/moved/Five%20Discs.zip",
        ] {
            assert_eq!(
                archive_url(location, ZIP_SIZE, ZIP_HASH)?.as_str(),
                location
            );
            assert!(archive_url(location, ZIP_SIZE - 1, ZIP_HASH).is_err());
            assert!(archive_url(location, ZIP_SIZE, &"0".repeat(64)).is_err());
        }
        for raw in [
            "https://archive.org/download/demo/a.zip?mirror=1",
            "https://archive.org/download/demo/a.zip#other",
            "https://archive.org/download/x/../demo/a.zip",
            "https://example.invalid/download/demo/a.zip",
        ] {
            assert!(archive_url(raw, ZIP_SIZE, ZIP_HASH).is_err());
        }
        Ok(())
    }

    #[test]
    fn only_archive_https_and_credential_free_mirrors_are_permitted() {
        assert!(permitted(
            &Url::parse("https://archive.org/download/demo/media.zip").unwrap()
        ));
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
            Pace::new(Some(100_000)).unwrap(),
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
            transfer(
                std::io::sink(),
                &control(),
                3,
                Pace::new(None).unwrap(),
                |_| {
                    tries += 1;
                    Ok(std::io::empty())
                }
            )
            .is_err()
        );
        assert_eq!(tries, 3);
        let mut bytes = Vec::new();
        assert!(
            transfer(&mut bytes, &control(), 3, Pace::new(None).unwrap(), |_| Ok(
                &b"abcd"[..]
            ))
            .is_err()
        );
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
                Pace::new(None).unwrap(),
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
        let plan = crate::space::with_available(&[u64::MAX], || {
            crate::titanium::preview(&tmp.path().join("new"), crate::titanium::Source::Archive)
        })
        .unwrap();
        assert!(
            download(
                &plan,
                &zip,
                &Control {
                    cancel: &cancelled,
                    progress: &|_, _| {}
                },
                &|_| panic!("cancelled job attempted a request")
            )
            .is_err()
        );
        assert!(!zip.exists());
    }
}
