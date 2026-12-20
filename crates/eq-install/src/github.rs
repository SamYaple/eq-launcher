//! Shared HTTPS policy for launcher-managed release downloads.
use anyhow::{Result, ensure};
use reqwest::{
    StatusCode, Url,
    blocking::{Client, Response},
    header, redirect,
};
use std::time::Duration;

pub(crate) fn permitted(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some(
                "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            )
        )
}

pub(crate) fn request(url: &str, max_len: u64, exact: bool) -> Result<Response> {
    let url = Url::parse(url)?;
    ensure!(
        permitted(&url) && url.domain() == Some("github.com"),
        "Invalid release URL"
    );
    #[allow(
        deprecated,
        reason = "Use the same configured TLS provider as the other launcher downloads"
    )]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder()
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
                attempt.error("Refused GitHub release redirect")
            }
        }))
        .build()?;
    let response = client
        .get(url)
        .header(header::ACCEPT_ENCODING, "identity")
        .send()
        .map_err(|e| e.without_url())?;
    ensure!(
        response.status() == StatusCode::OK,
        "GitHub release request returned HTTP {}",
        response.status()
    );
    let headers = response.headers();
    ensure!(
        !headers.contains_key(header::CONTENT_RANGE)
            && headers
                .get(header::CONTENT_ENCODING)
                .is_none_or(|v| v == "identity"),
        "Unexpected GitHub response encoding or range"
    );
    if let Some(length) = headers.get(header::CONTENT_LENGTH) {
        let size = length.to_str()?.parse::<u64>()?;
        ensure!(
            size <= max_len && (!exact || size == max_len),
            "Unexpected GitHub asset length"
        );
    }
    Ok(response)
}
