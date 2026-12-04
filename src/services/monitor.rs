//! Website availability checks.
//!
//! A check sends one `GET` request, times how long the server takes to
//! respond, and turns the outcome into a [`NewMonitoringResult`]. Every
//! failure (DNS, connection, TLS, timeout, too many redirects) becomes a
//! stored "down" result with a short explanation; a check never panics.

use std::error::Error as StdError;
use std::io::ErrorKind;
use std::time::{Duration, Instant};

use reqwest::Client;
use reqwest::redirect::Policy;
use sqlx::SqlitePool;

use crate::models::monitoring_result::{MonitoringResult, NewMonitoringResult};
use crate::models::website::Website;

/// Identifies SitePulse to the servers it checks.
pub const USER_AGENT: &str = "SitePulse/0.1 (uptime monitor)";

/// Maximum number of redirects followed before a check fails.
pub const MAX_REDIRECTS: usize = 5;

/// Stored error messages are cut to this many characters.
pub const MAX_ERROR_CHARS: usize = 300;

/// Builds the HTTP client shared by all checks.
///
/// `reqwest::Client` keeps a connection pool internally and is cheap to
/// clone (it is an `Arc` inside), so one client is created at startup and
/// shared rather than building a new one per check.
pub fn build_client(timeout: Duration) -> reqwest::Result<Client> {
    Client::builder()
        // Upper bound for the whole request: DNS, connect, TLS, headers.
        .timeout(timeout)
        // Fail fast on hosts that never accept the TCP connection.
        .connect_timeout(timeout.min(Duration::from_secs(10)))
        .redirect(Policy::limited(MAX_REDIRECTS))
        .user_agent(USER_AGENT)
        .build()
}

/// Outcome of requesting a URL, before it is tied to a website.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckOutcome {
    pub status_code: Option<u16>,
    pub response_time_ms: i64,
    pub is_available: bool,
    pub error_message: Option<String>,
}

/// Requests `url` and reports whether it is available.
///
/// `send()` completes once the status line and headers arrive; the body is
/// never read, so large pages don't slow checks down or use memory. The
/// response is dropped immediately, which closes that connection.
pub async fn check_url(client: &Client, url: &str) -> CheckOutcome {
    let started = Instant::now();
    let result = client.get(url).send().await;
    let response_time_ms = millis(started.elapsed());

    match result {
        Ok(response) => {
            let status = response.status();
            let is_available = (200..=399).contains(&status.as_u16());
            let error_message = (!is_available).then(|| {
                format!(
                    "HTTP {} {}",
                    status.as_u16(),
                    status.canonical_reason().unwrap_or("")
                )
                .trim_end()
                .to_owned()
            });
            CheckOutcome {
                status_code: Some(status.as_u16()),
                response_time_ms,
                is_available,
                error_message,
            }
        }
        Err(err) => CheckOutcome {
            status_code: err.status().map(|s| s.as_u16()),
            response_time_ms,
            is_available: false,
            error_message: Some(describe_error(&err)),
        },
    }
}

/// Checks a website and stores the result.
///
/// Only the database write can fail; network problems are part of the
/// returned result, not an error.
pub async fn check_website(
    pool: &SqlitePool,
    client: &Client,
    website: &Website,
) -> Result<MonitoringResult, sqlx::Error> {
    let outcome = check_url(client, &website.url).await;

    if outcome.is_available {
        tracing::info!(
            website_id = website.id,
            status = ?outcome.status_code,
            ms = outcome.response_time_ms,
            "website up"
        );
    } else {
        tracing::warn!(
            website_id = website.id,
            status = ?outcome.status_code,
            ms = outcome.response_time_ms,
            error = outcome.error_message.as_deref().unwrap_or(""),
            "website down"
        );
    }

    let new = NewMonitoringResult {
        website_id: website.id,
        status_code: outcome.status_code,
        response_time_ms: Some(outcome.response_time_ms),
        is_available: outcome.is_available,
        error_message: outcome.error_message,
    };
    MonitoringResult::insert(pool, &new).await
}

/// Failure categories shown to users.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailureKind {
    Timeout,
    Dns,
    ConnectionRefused,
    Connection,
    Tls,
    TooManyRedirects,
    Other,
}

impl FailureKind {
    pub fn label(self) -> &'static str {
        match self {
            FailureKind::Timeout => "Request timed out",
            FailureKind::Dns => "DNS lookup failed",
            FailureKind::ConnectionRefused => "Connection refused",
            FailureKind::Connection => "Connection failed",
            FailureKind::Tls => "TLS/certificate error",
            FailureKind::TooManyRedirects => "Too many redirects",
            FailureKind::Other => "Request failed",
        }
    }
}

/// Classifies a reqwest error.
///
/// reqwest exposes helpers for timeouts, redirects and connect errors, but
/// not for DNS or TLS failures. Those are found by walking the error's
/// `source()` chain: each layer (reqwest → hyper → DNS resolver / rustls /
/// the OS) wraps the error below it.
pub fn classify(err: &reqwest::Error) -> FailureKind {
    if err.is_timeout() {
        return FailureKind::Timeout;
    }
    if err.is_redirect() {
        return FailureKind::TooManyRedirects;
    }

    let mut refused = false;
    let mut text = String::new();
    for cause in chain(err) {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            match io.kind() {
                ErrorKind::ConnectionRefused => refused = true,
                ErrorKind::TimedOut => return FailureKind::Timeout,
                _ => {}
            }
        }
        text.push_str(&cause.to_string().to_lowercase());
        text.push('\n');
    }

    let mentions = |needles: &[&str]| needles.iter().any(|n| text.contains(n));
    if mentions(&[
        "dns error",
        "failed to lookup address",
        "no such host",
        "name or service not known",
        "nodename nor servname",
    ]) {
        FailureKind::Dns
    } else if refused || mentions(&["connection refused", "actively refused"]) {
        FailureKind::ConnectionRefused
    } else if mentions(&[
        "certificate",
        "tls",
        "handshake",
        "invalid peer",
        "received corrupt message",
        "unexpected message",
    ]) {
        FailureKind::Tls
    } else if err.is_connect() {
        FailureKind::Connection
    } else {
        FailureKind::Other
    }
}

/// A short, human-readable description: the category plus the innermost
/// cause (which usually holds the useful detail), truncated for storage.
pub fn describe_error(err: &reqwest::Error) -> String {
    let kind = classify(err);
    let detail = chain(err).last().map(|e| e.to_string()).unwrap_or_default();
    let message = if detail.is_empty() || kind == FailureKind::Timeout {
        kind.label().to_owned()
    } else {
        format!("{}: {detail}", kind.label())
    };
    truncate(&message, MAX_ERROR_CHARS)
}

/// Iterates over an error and all of its sources, outermost first.
fn chain<'a>(
    err: &'a (dyn StdError + 'static),
) -> impl Iterator<Item = &'a (dyn StdError + 'static)> {
    std::iter::successors(Some(err), |e: &&'a (dyn StdError + 'static)| (*e).source())
}

fn truncate(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((byte_index, _)) => format!("{}…", &text[..byte_index]),
        None => text.to_owned(),
    }
}

fn millis(elapsed: Duration) -> i64 {
    i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate("short", 10), "short");
        assert_eq!(truncate("ééééé", 3), "ééé…");
        assert_eq!(
            truncate(&"x".repeat(400), MAX_ERROR_CHARS).chars().count(),
            MAX_ERROR_CHARS + 1
        );
    }

    #[test]
    fn millis_saturates() {
        assert_eq!(millis(Duration::from_millis(1234)), 1234);
        assert_eq!(millis(Duration::MAX), i64::MAX);
    }
}
