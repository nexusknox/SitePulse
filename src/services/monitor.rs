//! Website availability checks.

use std::time::Duration;

use reqwest::Client;
use reqwest::redirect::Policy;

/// Identifies SitePulse to the servers it checks.
pub const USER_AGENT: &str = "SitePulse/0.1 (uptime monitor)";

/// Maximum number of redirects followed before a check fails.
pub const MAX_REDIRECTS: usize = 5;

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
