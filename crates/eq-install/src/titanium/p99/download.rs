//! Check the official homepage for a version hint. Only a caller-selected
//! numeric version goes into a request, never a URL supplied by page content.
//! The caller still has to authenticate and validate the returned archive.
use super::super::{active, fetch::Pace};
use crate::{Control, transfers::Settings};
use anyhow::{Context, Result, ensure};
use reqwest::{
    StatusCode,
    blocking::Client,
    header::{self, HeaderMap},
    redirect,
};
use std::{io::Read, time::Duration};

const HOME: &str = "https://www.project1999.com/";
const PAGE_LIMIT: usize = 2 * 1024 * 1024;
const ZIP_LIMIT: usize = 64 * 1024 * 1024;
const MANUAL: &str = "Open https://www.project1999.com/ in your browser, save the official P99 ZIP in the launcher's working directory with its original filename, then retry.";

pub fn latest(control: &Control<'_>) -> Result<u32> {
    active(control)?;
    let settings = crate::transfers::load(&crate::transfer_settings_path()?)?;
    latest_with_settings(settings, control)
}

pub(super) fn latest_with_settings(settings: Settings, control: &Control<'_>) -> Result<u32> {
    let page = request(None, settings, control)?;
    newest(&page)
}

/// Fetch this exact version even if the homepage has changed since review.
pub(super) fn fetch(version: u32, settings: Settings, control: &Control<'_>) -> Result<Vec<u8>> {
    ensure!(version > 0, "Invalid P99 files version");
    request(Some(version), settings, control)
}

fn request(version: Option<u32>, settings: Settings, control: &Control<'_>) -> Result<Vec<u8>> {
    active(control)?;
    settings.validate()?;
    let url = match version {
        None => HOME.to_owned(),
        Some(v) => format!("{HOME}files/P99FilesV{v}.zip"),
    };
    #[allow(
        deprecated,
        reason = "Use the same TLS provider as other launcher downloads"
    )]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder()
        .https_only(true)
        .no_proxy()
        .referer(false)
        .redirect(redirect::Policy::none())
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .no_zstd()
        .connect_timeout(Duration::from_secs(12))
        .timeout(Duration::from_secs(25))
        .build()?;
    let response = client
        .get(url)
        .header(header::ACCEPT_ENCODING, "identity")
        .send()
        .map_err(|e| e.without_url())
        .with_context(|| format!("Could not reach Project 1999. {MANUAL}"))?;
    active(control)?;
    let expected = validate(response.status(), response.headers(), version)?;
    read_body(
        response,
        version,
        expected,
        Pace::new(settings.bytes_per_second())?,
        control,
    )
}

fn limit(version: Option<u32>) -> usize {
    match version {
        None => PAGE_LIMIT,
        Some(62) => super::SIZE as usize,
        Some(_) => ZIP_LIMIT,
    }
}

fn validate(
    status: StatusCode,
    headers: &HeaderMap,
    version: Option<u32>,
) -> Result<Option<usize>> {
    ensure!(
        status == StatusCode::OK,
        "Project 1999 returned HTTP {status}. The site may require browser verification. {MANUAL}"
    );
    ensure!(
        !headers.contains_key(header::CONTENT_RANGE)
            && headers
                .get_all(header::CONTENT_ENCODING)
                .iter()
                .all(|value| value == "identity"),
        "Expected a complete unencoded response from Project 1999. {MANUAL}"
    );
    if version.is_some()
        && headers.get(header::CONTENT_TYPE).is_some_and(|v| {
            v.as_bytes()
                .get(..9)
                .is_some_and(|s| s.eq_ignore_ascii_case(b"text/html"))
        })
    {
        anyhow::bail!("Project 1999 returned a web page instead of a ZIP. {MANUAL}");
    }
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .map(|value| {
            value
                .to_str()?
                .parse::<usize>()
                .map_err(anyhow::Error::from)
        })
        .transpose()?;
    if let Some(size) = declared {
        ensure!(
            size > 0 && size <= limit(version) && (version != Some(62) || size == limit(version)),
            "Unexpected Project 1999 response size ({size} bytes). {MANUAL}"
        );
    }
    Ok(declared.or_else(|| (version == Some(62)).then(|| limit(version))))
}

fn read_body(
    mut body: impl Read,
    version: Option<u32>,
    expected: Option<usize>,
    mut pace: Pace,
    control: &Control<'_>,
) -> Result<Vec<u8>> {
    let cap = expected.unwrap_or_else(|| limit(version));
    let mut bytes = Vec::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut reported = 0;
    if version.is_some() {
        (control.progress)(0, cap);
    }
    loop {
        let max = buffer.len().min(cap - bytes.len() + 1);
        let n = pace.limit(control, max, std::thread::sleep)?;
        let n = body
            .read(&mut buffer[..n])
            .context("Reading Project 1999 response")?;
        active(control)?;
        if n == 0 {
            break;
        }
        pace.charge(n, control)?;
        ensure!(
            n <= cap - bytes.len(),
            "Project 1999 response exceeds {cap} bytes"
        );
        bytes.extend_from_slice(&buffer[..n]);
        if version.is_some() && bytes.len() - reported >= 256 * 1024 {
            reported = bytes.len();
            (control.progress)(reported, cap);
        }
    }
    ensure!(
        expected.is_none_or(|n| bytes.len() == n),
        "Incomplete Project 1999 response. {MANUAL}"
    );
    if version.is_some() {
        ensure!(
            bytes.starts_with(b"PK\x03\x04"),
            "Project 1999 did not return a ZIP. {MANUAL}"
        );
        (control.progress)(bytes.len(), bytes.len());
    }
    active(control)?;
    Ok(bytes)
}

// A narrow recognizer for anchor href attributes, not a browser. Keep the
// official path and filename case-sensitive, ignoring unrelated page text.
fn newest(page: &[u8]) -> Result<u32> {
    let page = String::from_utf8_lossy(page);
    let mut rest: &str = &page;
    let mut latest = None;
    while let Some((_, tag)) = rest.split_once('<') {
        if tag.starts_with("!--") {
            rest = tag.split_once("-->").map_or("", |(_, tail)| tail);
            continue;
        }
        let Some((tag, tail)) = tag.split_once('>') else {
            break;
        };
        rest = tail;
        let (name, attrs) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
        // A literal anchor in a script, style or text field isn't a link.
        if ["script", "style", "textarea", "title"]
            .iter()
            .any(|raw| name.eq_ignore_ascii_case(raw))
        {
            let close = format!("</{name}>");
            rest = rest
                .match_indices("</")
                .find_map(|(i, _)| {
                    let tail = &rest[i..];
                    tail.get(..close.len())?
                        .eq_ignore_ascii_case(&close)
                        .then(|| &tail[close.len()..])
                })
                .unwrap_or_default();
            continue;
        }
        if !name.eq_ignore_ascii_case("a") {
            continue;
        }
        let Some(href) = href(attrs) else { continue };
        let link = href.trim().split(['?', '#']).next().unwrap_or_default();
        let path = link
            .strip_prefix(HOME)
            .or_else(|| link.strip_prefix("//www.project1999.com/"))
            .or_else(|| link.strip_prefix('/'))
            .or_else(|| link.strip_prefix("./"))
            .unwrap_or(link);
        let Some(digits) = path
            .strip_prefix("files/P99FilesV")
            .and_then(|s| s.strip_suffix(".zip"))
        else {
            continue;
        };
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            let v: u32 = digits.parse().context("P99 files version out of range")?;
            if v > 0 {
                latest = Some(v.max(latest.unwrap_or_default()));
            }
        }
    }
    latest.with_context(|| format!("No P99 files link found on the official homepage. {MANUAL}"))
}

fn href(mut attrs: &str) -> Option<&str> {
    while !attrs.is_empty() {
        attrs = attrs.trim_start();
        let end = attrs
            .find(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or(attrs.len());
        let name = &attrs[..end];
        attrs = attrs[end..].trim_start();
        let Some(value) = attrs.strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let (value, rest) = match value.chars().next()? {
            quote @ ('"' | '\'') => value[1..].split_once(quote)?,
            _ => value.split_once(char::is_whitespace).unwrap_or((value, "")),
        };
        if name.eq_ignore_ascii_case("href") {
            return Some(value);
        }
        attrs = rest;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn version_page_consumes_its_download_budget() -> Result<()> {
        let control = Control {
            cancel: &AtomicBool::new(false),
            progress: &|_, _| {},
        };
        let mut page = vec![b' '; 80_000];
        page.extend_from_slice(br#"<a href="files/P99FilesV62.zip">"#);
        let start = std::time::Instant::now();
        let bytes = read_body(
            page.as_slice(),
            None,
            None,
            Pace::new(Some(1_000_000))?,
            &control,
        )?;
        assert_eq!(newest(&bytes)?, 62);
        assert!(start.elapsed() >= Duration::from_millis(80));
        Ok(())
    }

    #[test]
    fn newest_official_link_wins_in_any_order() {
        let page = br#"
            <a href="https://www.project1999.com/files/P99FilesV62.zip">v62</a>
            <A class="file download" HREF = '/files/P99FilesV102.zip?download'>new</A>
            <a href=files/P99FilesV99.zip>old</a>"#;
        assert_eq!(newest(page).unwrap(), 102);
        assert_eq!(
            newest(br#"<a href="//www.project1999.com/files/P99FilesV62.zip">"#).unwrap(),
            62
        );
        assert_eq!(
            newest(br#"<a href="https://www.project1999.com/files/P99FilesV62.zip">"#).unwrap(),
            62
        );
    }

    #[test]
    fn ignore_unofficial_links_comments_and_unrelated_text() {
        let page = br#"
            <!-- <a href="/files/P99FilesV92.zip"> -->
            <SCRIPT type="text/javascript">const text = '<a href="/files/P99FilesV93.zip">';</script>
            <textarea><a href="/files/P99FilesV94.zip"></textarea>
            /files/P99FilesV200.zip
            <img href="/files/P99FilesV105.zip">
            <a data-href="/files/P99FilesV106.zip">
            <a href="//example.com/files/P99FilesV107.zip">
            <a href="https://www.project1999.com.evil.example/files/P99FilesV108.zip">
            <a href="/files/P99FilesV109.zip.exe">
            <a href="/other/files/P99FilesV111.zip">
            <a href="/files/P99FilesV+123.zip">
            <a href="/files/P99FilesV.zip">"#;
        assert!(newest(page).unwrap_err().to_string().contains(MANUAL));
    }

    #[test]
    fn browser_challenges_redirects_and_partial_responses_are_rejected() {
        let mut h = HeaderMap::new();
        for status in [
            StatusCode::FORBIDDEN,
            StatusCode::FOUND,
            StatusCode::PARTIAL_CONTENT,
        ] {
            for version in [None, Some(62)] {
                let message = validate(status, &h, version).unwrap_err().to_string();
                assert!(message.contains(MANUAL));
                assert!(message.contains(status.as_str()));
            }
        }
        h.insert(
            header::CONTENT_TYPE,
            "text/html; charset=UTF-8".parse().unwrap(),
        );
        assert!(validate(StatusCode::OK, &h, Some(63)).is_err());
        h.insert(header::CONTENT_RANGE, "bytes 0-3/4".parse().unwrap());
        assert!(validate(StatusCode::OK, &h, None).is_err());
    }

    #[test]
    fn response_sizes_are_bounded_even_without_content_length() {
        let mut h = HeaderMap::new();
        assert_eq!(
            validate(StatusCode::OK, &h, Some(62)).unwrap(),
            Some(33_569_567)
        );
        h.insert(header::CONTENT_LENGTH, "33569566".parse().unwrap());
        assert!(validate(StatusCode::OK, &h, Some(62)).is_err());
        assert!(validate(StatusCode::OK, &h, None).is_err());
        assert!(validate(StatusCode::OK, &h, Some(63)).is_ok());
        h.insert(header::CONTENT_LENGTH, "67108865".parse().unwrap());
        assert!(validate(StatusCode::OK, &h, Some(63)).is_err());

        let control = Control {
            cancel: &AtomicBool::new(false),
            progress: &|_, _| {},
        };
        let mut input = std::io::repeat(0).take(PAGE_LIMIT as u64 + 100);
        assert!(read_body(&mut input, None, None, Pace::new(None).unwrap(), &control).is_err());
        assert_eq!(input.limit(), 99);
        let read = |n| {
            read_body(
                &b"PK\x03\x04abc"[..],
                Some(63),
                n,
                Pace::new(None).unwrap(),
                &control,
            )
        };
        assert!(read(Some(6)).is_err());
        assert!(read(Some(8)).is_err());
        assert_eq!(read(Some(7)).unwrap(), read(None).unwrap());
    }

    #[test]
    fn cancel_before_request_and_during_transfer() {
        let cancel = AtomicBool::new(true);
        let control = Control {
            cancel: &cancel,
            progress: &|done, _| {
                if done > 0 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        };
        assert!(latest(&control).is_err());
        assert!(fetch(62, Settings::default(), &control).is_err());
        cancel.store(false, Ordering::Relaxed);
        let mut input = std::io::repeat(0).take(500_000);
        let error = read_body(
            &mut input,
            Some(63),
            None,
            Pace::new(None).unwrap(),
            &control,
        )
        .unwrap_err();
        assert!(error.to_string().contains("cancel"));
        assert!(input.limit() > 0);
    }
}
