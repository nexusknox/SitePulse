//! Tests for the monitoring engine against local HTTP servers.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use axum::Router;
use axum::http::StatusCode;
use axum::response::Redirect;
use axum::routing::get;
use sitepulse::db;
use sitepulse::models::monitoring_result::MonitoringResult;
use sitepulse::models::website::{Website, WebsiteInput};
use sitepulse::services::monitor::{self, CheckOutcome};
use tokio::net::TcpListener;

/// Starts a small HTTP server on a random local port and returns its address.
async fn spawn_target() -> SocketAddr {
    let app = Router::new()
        .route("/ok", get(|| async { "fine" }))
        .route("/moved", get(|| async { Redirect::permanent("/ok") }))
        .route("/loop", get(|| async { Redirect::temporary("/loop") }))
        .route(
            "/to-ftp",
            get(|| async { Redirect::temporary("ftp://example.com/file") }),
        )
        .route("/missing", get(|| async { StatusCode::NOT_FOUND }))
        .route(
            "/broken",
            get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        )
        .route(
            "/pause",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                "paused"
            }),
        )
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_secs(3)).await;
                "late"
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

/// A client with a short timeout so the slow-server test stays fast.
fn client() -> monitor::Checker {
    monitor::build_client(Duration::from_millis(500), true).unwrap()
}

async fn check(url: &str) -> CheckOutcome {
    monitor::check_url(&client(), url).await
}

#[tokio::test]
async fn ok_response_is_available() {
    let addr = spawn_target().await;
    let outcome = check(&format!("http://{addr}/ok")).await;
    assert_eq!(outcome.status_code, Some(200));
    assert!(outcome.is_available);
    assert_eq!(outcome.error_message, None);
    assert!(outcome.response_time_ms >= 0);
}

#[tokio::test]
async fn redirects_are_followed() {
    let addr = spawn_target().await;
    let outcome = check(&format!("http://{addr}/moved")).await;
    assert_eq!(outcome.status_code, Some(200), "{outcome:?}");
    assert!(outcome.is_available);
}

#[tokio::test]
async fn redirect_loop_is_reported() {
    let addr = spawn_target().await;
    let outcome = check(&format!("http://{addr}/loop")).await;
    assert!(!outcome.is_available);
    let message = outcome.error_message.unwrap();
    assert!(message.starts_with("Too many redirects"), "{message}");
}

#[tokio::test]
async fn client_and_server_errors_are_unavailable() {
    let addr = spawn_target().await;
    for (path, code) in [("missing", 404), ("broken", 500)] {
        let outcome = check(&format!("http://{addr}/{path}")).await;
        assert_eq!(outcome.status_code, Some(code));
        assert!(!outcome.is_available, "{path}");
        let message = outcome.error_message.unwrap();
        assert!(message.starts_with(&format!("HTTP {code}")), "{message}");
    }
}

#[tokio::test]
async fn slow_server_times_out() {
    let addr = spawn_target().await;
    let outcome = check(&format!("http://{addr}/slow")).await;
    assert!(!outcome.is_available);
    assert_eq!(outcome.status_code, None);
    assert_eq!(outcome.error_message.as_deref(), Some("Request timed out"));
    // Elapsed time reflects the timeout, not the server's 3 s delay.
    assert!(
        (400..2500).contains(&outcome.response_time_ms),
        "{}",
        outcome.response_time_ms
    );
}

#[tokio::test]
async fn closed_port_is_connection_refused() {
    // Bind to get a free port, then close it so nothing is listening.
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    // Windows retries a refused connection for about two seconds before
    // reporting it, so this test needs a longer timeout than the others.
    let client = monitor::build_client(Duration::from_secs(5), true).unwrap();
    let outcome = monitor::check_url(&client, &format!("http://127.0.0.1:{port}/")).await;
    assert!(!outcome.is_available);
    assert_eq!(outcome.status_code, None);
    let message = outcome.error_message.unwrap();
    assert!(message.starts_with("Connection refused"), "{message}");
}

/// A client that, like the default configuration, refuses private targets.
fn public_only_client() -> monitor::Checker {
    monitor::build_client(Duration::from_millis(500), false).unwrap()
}

#[tokio::test]
async fn private_ip_addresses_are_blocked_without_a_request() {
    let addr = spawn_target().await;
    let checker = public_only_client();
    for url in [
        format!("http://{addr}/ok"),
        format!("http://[::1]:{}/ok", addr.port()),
        "http://169.254.169.254/latest/meta-data/".to_owned(),
        "http://10.0.0.1/".to_owned(),
        "http://[::ffff:127.0.0.1]/".to_owned(),
    ] {
        let outcome = monitor::check_url(&checker, &url).await;
        assert!(!outcome.is_available, "{url}");
        assert_eq!(outcome.status_code, None, "{url}");
        let message = outcome.error_message.unwrap();
        assert!(message.starts_with("Blocked:"), "{url}: {message}");
    }
}

#[tokio::test]
async fn localhost_names_are_blocked() {
    let addr = spawn_target().await;
    let checker = public_only_client();
    for host in ["localhost", "LocalHost.", "app.localhost"] {
        let url = format!("http://{host}:{}/ok", addr.port());
        let outcome = monitor::check_url(&checker, &url).await;
        assert!(!outcome.is_available, "{url}");
        let message = outcome.error_message.unwrap();
        assert!(message.starts_with("Blocked:"), "{url}: {message}");
    }
}

#[tokio::test]
async fn redirect_to_non_http_scheme_is_refused() {
    let addr = spawn_target().await;
    let outcome = check(&format!("http://{addr}/to-ftp")).await;
    assert!(!outcome.is_available);
    let message = outcome.error_message.unwrap();
    assert!(
        message.starts_with("Blocked: redirect refused"),
        "{message}"
    );
}

#[tokio::test]
async fn unknown_host_is_dns_failure() {
    // `.invalid` is reserved (RFC 6761) and never resolves; SitePulse answers
    // it locally, so the result doesn't depend on the network's DNS server.
    let outcome = check("http://sitepulse-test.invalid/").await;
    assert!(!outcome.is_available);
    assert_eq!(outcome.status_code, None);
    let message = outcome.error_message.unwrap();
    assert!(message.starts_with("DNS lookup failed"), "{message}");
}

#[tokio::test]
async fn tls_failure_is_reported() {
    // Speaking HTTPS to a plain-HTTP server makes the TLS handshake fail.
    let addr = spawn_target().await;
    let outcome = check(&format!("https://{addr}/ok")).await;
    assert!(!outcome.is_available);
    assert_eq!(outcome.status_code, None);
    let message = outcome.error_message.unwrap();
    assert!(message.starts_with("TLS/certificate error"), "{message}");
}

#[tokio::test]
async fn results_persist_across_restarts() {
    let dir =
        std::env::temp_dir().join(format!("sitepulse-monitor-{}-persist", std::process::id()));
    let path: PathBuf = dir.join("test.db");
    let addr = spawn_target().await;

    let pool = db::connect(&path).await.unwrap();
    let id = Website::create(
        &pool,
        &WebsiteInput {
            name: "Local".into(),
            url: format!("http://{addr}/ok"),
            monitoring_interval: 60,
            enabled: true,
        },
    )
    .await
    .unwrap();
    let site = Website::find(&pool, id).await.unwrap().unwrap();
    let saved = monitor::check_website(&pool, &client(), &site)
        .await
        .unwrap()
        .expect("website exists, so the result is stored");
    assert!(saved.is_available);
    assert_eq!(saved.status_code, Some(200));
    pool.close().await;

    // Reopen the database file, as after an application restart.
    let pool = db::connect(&path).await.unwrap();
    let latest = MonitoringResult::latest_for_website(&pool, id)
        .await
        .unwrap()
        .expect("result should survive a restart");
    assert_eq!(latest.id, saved.id);
    assert_eq!(latest.response_time_ms, saved.response_time_ms);
    pool.close().await;

    let _ = tokio::fs::remove_dir_all(dir).await;
}

#[tokio::test]
async fn result_discarded_when_website_deleted_during_check() {
    let dir =
        std::env::temp_dir().join(format!("sitepulse-monitor-{}-deleted", std::process::id()));
    let _ = tokio::fs::remove_dir_all(&dir).await;
    let pool = db::connect(&dir.join("test.db")).await.unwrap();
    let addr = spawn_target().await;
    let id = Website::create(
        &pool,
        &WebsiteInput {
            name: "Short-lived".into(),
            url: format!("http://{addr}/pause"),
            monitoring_interval: 60,
            enabled: true,
        },
    )
    .await
    .unwrap();
    let site = Website::find(&pool, id).await.unwrap().unwrap();

    let check = {
        let pool = pool.clone();
        tokio::spawn(async move { monitor::check_website(&pool, &client(), &site).await })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(Website::delete(&pool, id).await.unwrap());

    let saved = check.await.unwrap().expect("no database error");
    assert!(saved.is_none(), "result for a deleted website is discarded");
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM monitoring_results")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);

    pool.close().await;
    let _ = tokio::fs::remove_dir_all(dir).await;
}
