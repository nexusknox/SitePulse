//! Website availability checks.
//!
//! A check sends one `GET` request, times how long the server takes to
//! respond, and turns the outcome into a [`NewMonitoringResult`]. Every
//! failure (DNS, connection, TLS, timeout, too many redirects) becomes a
//! stored "down" result with a short explanation; a check never panics.
//!
//! # Network restrictions
//!
//! Unless private targets are explicitly allowed, checks may only reach
//! public internet addresses (see [`netguard`]). The rule is enforced on
//! the addresses the request actually connects to:
//!
//! - Host names are resolved by [`GuardedResolver`], which drops restricted
//!   addresses before reqwest sees them. Because the connection is made to
//!   exactly the addresses that were checked, a DNS server cannot answer
//!   "public" for the check and "private" for the connection (DNS
//!   rebinding).
//! - IP-address URLs skip DNS, so they are checked before the request is
//!   sent, and again for every redirect target.
//! - Proxy settings from the environment are ignored, so requests always
//!   go directly to the checked address.

use std::error::Error as StdError;
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use reqwest::Client;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::redirect::{Attempt, Policy};
use sqlx::SqlitePool;
use url::{Host, Url};

use crate::models::monitoring_result::{MonitoringResult, NewMonitoringResult};
use crate::models::website::Website;
use crate::services::netguard;

/// Identifies SitePulse to the servers it checks.
pub const USER_AGENT: &str = "SitePulse/0.1 (uptime monitor)";

/// Maximum number of redirects followed before a check fails.
pub const MAX_REDIRECTS: usize = 5;

/// Stored error messages are cut to this many characters.
pub const MAX_ERROR_CHARS: usize = 300;

/// Sends website checks. Create one with [`build_client`] at startup and
/// share it.
///
/// `reqwest::Client` keeps a connection pool internally and is cheap to
/// clone (it is an `Arc` inside), so cloning a `Checker` is cheap too.
#[derive(Debug, Clone)]
pub struct Checker {
    client: Client,
    allow_private_targets: bool,
}

impl Checker {
    /// Whether checks may reach private and local network addresses.
    pub fn allows_private_targets(&self) -> bool {
        self.allow_private_targets
    }
}

/// Builds the HTTP client shared by all checks.
///
/// With `allow_private_targets == false` (the default configuration) the
/// client refuses to connect to loopback, private, link-local and other
/// restricted addresses; see the module documentation.
pub fn build_client(timeout: Duration, allow_private_targets: bool) -> reqwest::Result<Checker> {
    let client = Client::builder()
        // Upper bound for the whole request: DNS, connect, TLS, headers.
        .timeout(timeout)
        // Fail fast on hosts that never accept the TCP connection.
        .connect_timeout(timeout.min(Duration::from_secs(10)))
        .redirect(redirect_policy(allow_private_targets))
        .dns_resolver(GuardedResolver {
            allow_private_targets,
        })
        // A proxy would make the connection on our behalf to an address we
        // never checked, so environment proxy settings are ignored.
        .no_proxy()
        .user_agent(USER_AGENT)
        .build()?;
    Ok(Checker {
        client,
        allow_private_targets,
    })
}

/// A check refused because its target is on a restricted network.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct BlockedTarget(String);

/// Why `url` may not be requested before any DNS lookup happens, if it
/// may not: a scheme other than HTTP(S), `localhost`, or an IP address in a
/// restricted range. Host names are checked later, after resolution.
pub fn precheck_url(url: &Url, allow_private_targets: bool) -> Result<(), BlockedTarget> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(BlockedTarget(format!(
            "only http and https URLs can be monitored, not {}",
            url.scheme()
        )));
    }
    if allow_private_targets {
        return Ok(());
    }
    let restricted = match url.host() {
        Some(Host::Ipv4(ip)) => netguard::is_restricted(IpAddr::V4(ip)),
        Some(Host::Ipv6(ip)) => netguard::is_restricted(IpAddr::V6(ip)),
        Some(Host::Domain(name)) => netguard::is_local_hostname(name),
        None => true,
    };
    if restricted {
        return Err(BlockedTarget(
            "the address is on a private or local network".to_owned(),
        ));
    }
    Ok(())
}

/// Follows up to [`MAX_REDIRECTS`] redirects, refusing any that lead to a
/// restricted address or a non-HTTP scheme.
fn redirect_policy(allow_private_targets: bool) -> Policy {
    Policy::custom(move |attempt: Attempt| {
        if attempt.previous().len() > MAX_REDIRECTS {
            return attempt.error("too many redirects");
        }
        match precheck_url(attempt.url(), allow_private_targets) {
            Ok(()) => attempt.follow(),
            Err(blocked) => {
                let reason = format!("redirect refused: {blocked}");
                attempt.error(BlockedTarget(reason))
            }
        }
    })
}

/// Resolves host names with the operating system's resolver and drops
/// restricted addresses, so reqwest can only connect to allowed ones.
#[derive(Debug, Clone, Copy)]
struct GuardedResolver {
    allow_private_targets: bool,
}

impl Resolve for GuardedResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let allow_private = self.allow_private_targets;
        let host = name.as_str().to_owned();
        Box::pin(async move {
            // RFC 6761: names under `.invalid` must never resolve. Answering
            // here keeps the result independent of DNS servers that invent
            // answers for unknown names.
            let bare = host.trim_end_matches('.').to_ascii_lowercase();
            if bare == "invalid" || bare.ends_with(".invalid") {
                return Err(std::io::Error::new(
                    ErrorKind::NotFound,
                    "no such host (names ending in .invalid never resolve)",
                )
                .into());
            }

            // `lookup_host` runs the blocking system resolver on Tokio's
            // blocking thread pool. Port 0 is replaced by the URL's port.
            let resolved: Vec<SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            if resolved.is_empty() {
                return Err(std::io::Error::new(ErrorKind::NotFound, "no addresses found").into());
            }
            let allowed: Vec<SocketAddr> = resolved
                .into_iter()
                .filter(|addr| allow_private || !netguard::is_restricted(addr.ip()))
                .collect();
            if allowed.is_empty() {
                return Err(BlockedTarget(format!(
                    "{host} resolves to a private or local network address"
                ))
                .into());
            }
            let addrs: Addrs = Box::new(allowed.into_iter());
            Ok(addrs)
        })
    }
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
pub async fn check_url(checker: &Checker, url: &str) -> CheckOutcome {
    let blocked = |reason: String| CheckOutcome {
        status_code: None,
        response_time_ms: 0,
        is_available: false,
        error_message: Some(truncate(
            &format!("{}: {reason}", FailureKind::Blocked.label()),
            MAX_ERROR_CHARS,
        )),
    };
    let parsed = match Url::parse(url) {
        Ok(parsed) => parsed,
        Err(err) => return blocked(format!("invalid URL ({err})")),
    };
    if let Err(reason) = precheck_url(&parsed, checker.allow_private_targets) {
        return blocked(reason.0);
    }

    let started = Instant::now();
    let result = checker.client.get(parsed).send().await;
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
/// returned result, not an error. Returns `Ok(None)` when the website was
/// deleted while it was being checked; the result is then discarded.
pub async fn check_website(
    pool: &SqlitePool,
    checker: &Checker,
    website: &Website,
) -> Result<Option<MonitoringResult>, sqlx::Error> {
    let outcome = check_url(checker, &website.url).await;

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
    let saved = MonitoringResult::insert(pool, &new).await?;
    if saved.is_none() {
        tracing::info!(
            website_id = website.id,
            "website was deleted during its check; result discarded"
        );
    }
    Ok(saved)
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
    Blocked,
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
            FailureKind::Blocked => "Blocked",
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
    // Checked first: a refused redirect is also reported as a redirect error.
    if chain(err).any(|cause| cause.is::<BlockedTarget>()) {
        return FailureKind::Blocked;
    }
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

    fn url(raw: &str) -> Url {
        Url::parse(raw).unwrap()
    }

    #[test]
    fn precheck_blocks_restricted_hosts_and_schemes() {
        for raw in [
            "http://127.0.0.1/",
            "http://localhost/",
            "https://192.168.1.10:8443/",
            "http://[fe80::1]/",
            "http://169.254.169.254/",
        ] {
            assert!(precheck_url(&url(raw), false).is_err(), "{raw}");
            assert!(precheck_url(&url(raw), true).is_ok(), "{raw}");
        }
        for raw in ["ftp://example.com/", "file:///etc/passwd", "gopher://x/"] {
            assert!(precheck_url(&url(raw), true).is_err(), "{raw}");
        }
        // Host names pass here; they are checked after DNS resolution.
        assert!(precheck_url(&url("https://example.com/"), false).is_ok());
        assert!(precheck_url(&url("http://8.8.8.8/"), false).is_ok());
    }

    #[tokio::test]
    async fn resolver_drops_restricted_addresses() {
        let public_only = GuardedResolver {
            allow_private_targets: false,
        };
        let err = match public_only.resolve("localhost".parse().unwrap()).await {
            Ok(_) => panic!("localhost must not resolve to an allowed address"),
            Err(err) => err,
        };
        assert!(err.is::<BlockedTarget>(), "{err}");

        let permissive = GuardedResolver {
            allow_private_targets: true,
        };
        let addrs: Vec<SocketAddr> = match permissive.resolve("localhost".parse().unwrap()).await {
            Ok(addrs) => addrs.collect(),
            Err(err) => panic!("{err}"),
        };
        assert!(addrs.iter().all(|a| a.ip().is_loopback()), "{addrs:?}");
    }

    #[tokio::test]
    async fn resolver_never_resolves_invalid_names() {
        let resolver = GuardedResolver {
            allow_private_targets: true,
        };
        assert!(
            resolver
                .resolve("x.invalid".parse().unwrap())
                .await
                .is_err()
        );
    }

    #[test]
    fn millis_saturates() {
        assert_eq!(millis(Duration::from_millis(1234)), 1234);
        assert_eq!(millis(Duration::MAX), i64::MAX);
    }
}
