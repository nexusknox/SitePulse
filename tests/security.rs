//! Tests for the admin login, cross-site request protection, security
//! headers and request size limits.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use sitepulse::models::website::Website;
use sitepulse::services::monitor;
use sitepulse::{AppState, db, handlers};
use sqlx::SqlitePool;
use tower::ServiceExt;

/// The real router, without the test helper that signs requests in.
async fn app(name: &str) -> (Router, SqlitePool, PathBuf) {
    let dir =
        std::env::temp_dir().join(format!("sitepulse-security-{}-{name}", std::process::id()));
    let _ = tokio::fs::remove_dir_all(&dir).await;
    let pool = db::connect(&dir.join("test.db")).await.unwrap();
    let static_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("static");
    let state = AppState {
        pool: pool.clone(),
        http: monitor::build_client(Duration::from_secs(2), false).unwrap(),
        in_flight: Default::default(),
        admin: common::admin(),
    };
    (handlers::router(state, &static_dir), pool, dir)
}

async fn send(router: &Router, request: Request<Body>) -> Response {
    router.clone().oneshot(request).await.unwrap()
}

async fn body_text(response: Response) -> String {
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    String::from_utf8_lossy(&bytes).into_owned()
}

fn add_site_request(extra: &[(&'static str, &'static str)]) -> Request<Body> {
    let mut builder = Request::post("/websites")
        .header(header::AUTHORIZATION, common::ADMIN_AUTH)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(header::HOST, "127.0.0.1:3000");
    for (name, value) in extra {
        builder = builder.header(*name, *value);
    }
    builder
        .body(Body::from(
            "name=Example&url=https%3A%2F%2Fexample.com&monitoring_interval=60&enabled=on",
        ))
        .unwrap()
}

async fn cleanup(pool: SqlitePool, dir: PathBuf) {
    pool.close().await;
    let _ = tokio::fs::remove_dir_all(dir).await;
}

#[tokio::test]
async fn pages_require_the_admin_login() {
    let (router, pool, dir) = app("login").await;

    for uri in ["/", "/websites", "/websites/new", "/websites/1"] {
        let response = send(&router, Request::get(uri).body(Body::empty()).unwrap()).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{uri}");
        let challenge = response.headers()[header::WWW_AUTHENTICATE]
            .to_str()
            .unwrap();
        assert!(
            challenge.starts_with("Basic realm=\"SitePulse\""),
            "{challenge}"
        );
    }

    // "admin:wrong-password"
    let wrong = Request::get("/")
        .header(header::AUTHORIZATION, "Basic YWRtaW46d3JvbmctcGFzc3dvcmQ=")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        send(&router, wrong).await.status(),
        StatusCode::UNAUTHORIZED
    );

    let right = Request::get("/")
        .header(header::AUTHORIZATION, common::ADMIN_AUTH)
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(&router, right).await.status(), StatusCode::OK);

    cleanup(pool, dir).await;
}

#[tokio::test]
async fn changes_require_the_admin_login() {
    let (router, pool, dir) = app("login-post").await;
    let request = Request::post("/websites")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(
            "name=Sneaky&url=https%3A%2F%2Fexample.com&monitoring_interval=60",
        ))
        .unwrap();
    assert_eq!(
        send(&router, request).await.status(),
        StatusCode::UNAUTHORIZED
    );
    assert!(Website::list(&pool).await.unwrap().is_empty());
    cleanup(pool, dir).await;
}

#[tokio::test]
async fn static_files_and_unknown_paths_need_no_login() {
    let (router, pool, dir) = app("public").await;
    let css = send(
        &router,
        Request::get("/static/css/style.css")
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(css.status(), StatusCode::OK);
    let missing = send(&router, Request::get("/nope").body(Body::empty()).unwrap()).await;
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
    cleanup(pool, dir).await;
}

#[tokio::test]
async fn cross_site_form_submissions_are_refused() {
    let (router, pool, dir) = app("csrf").await;

    for extra in [
        &[("sec-fetch-site", "cross-site")][..],
        &[("sec-fetch-site", "same-site")][..],
        &[("origin", "https://evil.example")][..],
        &[("origin", "null")][..],
    ] {
        let response = send(&router, add_site_request(extra)).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{extra:?}");
        assert!(body_text(response).await.contains("another website"));
    }
    assert!(
        Website::list(&pool).await.unwrap().is_empty(),
        "nothing was added"
    );

    // The same form submitted from SitePulse itself works.
    for extra in [
        &[("sec-fetch-site", "same-origin")][..],
        &[("origin", "http://127.0.0.1:3000")][..],
    ] {
        let response = send(&router, add_site_request(extra)).await;
        assert_eq!(response.status(), StatusCode::SEE_OTHER, "{extra:?}");
    }
    assert_eq!(Website::list(&pool).await.unwrap().len(), 2);

    cleanup(pool, dir).await;
}

#[tokio::test]
async fn private_urls_are_rejected_by_the_form() {
    let (router, pool, dir) = app("private-url").await;
    let request = Request::post("/websites")
        .header(header::AUTHORIZATION, common::ADMIN_AUTH)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(
            "name=Metadata&url=http%3A%2F%2F169.254.169.254%2F&monitoring_interval=60",
        ))
        .unwrap();
    let response = send(&router, request).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        body_text(response)
            .await
            .contains("private or local network")
    );
    assert!(Website::list(&pool).await.unwrap().is_empty());
    cleanup(pool, dir).await;
}

#[tokio::test]
async fn responses_carry_security_headers() {
    let (router, pool, dir) = app("headers").await;
    for request in [
        Request::get("/")
            .header(header::AUTHORIZATION, common::ADMIN_AUTH)
            .body(Body::empty())
            .unwrap(),
        Request::get("/").body(Body::empty()).unwrap(),
    ] {
        let response = send(&router, request).await;
        let headers = response.headers();
        let csp = headers[header::CONTENT_SECURITY_POLICY].to_str().unwrap();
        assert!(csp.contains("default-src 'self'"), "{csp}");
        assert!(csp.contains("frame-ancestors 'none'"), "{csp}");
        assert_eq!(headers[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(headers[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(headers[header::REFERRER_POLICY], "same-origin");
    }
    cleanup(pool, dir).await;
}

#[tokio::test]
async fn oversized_request_bodies_are_refused() {
    let (router, pool, dir) = app("body-limit").await;
    let huge = format!(
        "name={}&url=https%3A%2F%2Fexample.com&monitoring_interval=60",
        "x".repeat(handlers::MAX_BODY_BYTES + 1)
    );
    let request = Request::post("/websites")
        .header(header::AUTHORIZATION, common::ADMIN_AUTH)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(huge))
        .unwrap();
    assert_eq!(
        send(&router, request).await.status(),
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert!(Website::list(&pool).await.unwrap().is_empty());
    cleanup(pool, dir).await;
}
