//! End-to-end tests that send requests through the full router.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use sitepulse::services::monitor;
use sitepulse::{AppState, db, handlers};
// `oneshot` sends a single request to a service without starting a real server.
use tower::ServiceExt;

/// Builds the app against a fresh database in a unique temp directory.
async fn test_app(name: &str) -> (Router, PathBuf) {
    let dir = std::env::temp_dir().join(format!("sitepulse-http-{}-{name}", std::process::id()));
    let pool = db::connect(&dir.join("test.db")).await.unwrap();
    let static_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("static");
    let http = monitor::build_client(Duration::from_secs(2), true).unwrap();
    (
        common::signed_in(handlers::router(
            AppState {
                pool,
                http,
                in_flight: Default::default(),
                admin: common::admin(),
            },
            &static_dir,
        )),
        dir,
    )
}

async fn get(app: Router, uri: &str) -> (StatusCode, String, String) {
    let response = app
        .oneshot(Request::get(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (
        status,
        content_type,
        String::from_utf8_lossy(&body).into_owned(),
    )
}

#[tokio::test]
async fn homepage_renders_dashboard() {
    let (app, dir) = test_app("home").await;
    let (status, content_type, body) = get(app, "/").await;

    assert_eq!(status, StatusCode::OK);
    assert!(content_type.starts_with("text/html"), "{content_type}");
    assert!(body.contains("<title>Dashboard · SitePulse</title>"));
    assert!(body.contains(r#"href="/static/css/style.css""#));
    // Counts come from the (empty) websites table.
    assert!(body.contains(r#"id="stat-total">0</span>"#));
    assert!(body.contains("No websites registered yet"));

    let _ = tokio::fs::remove_dir_all(dir).await;
}

#[tokio::test]
async fn serves_stylesheet() {
    let (app, dir) = test_app("css").await;
    let (status, content_type, body) = get(app, "/static/css/style.css").await;

    assert_eq!(status, StatusCode::OK);
    assert!(content_type.starts_with("text/css"), "{content_type}");
    assert!(body.contains(".site-header"));

    let _ = tokio::fs::remove_dir_all(dir).await;
}

#[tokio::test]
async fn unknown_route_returns_html_404() {
    let (app, dir) = test_app("404").await;
    let (status, content_type, body) = get(app, "/does-not-exist").await;

    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(content_type.starts_with("text/html"), "{content_type}");
    assert!(body.contains("404"));

    let _ = tokio::fs::remove_dir_all(dir).await;
}
