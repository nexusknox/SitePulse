//! End-to-end tests for the website management pages.

use std::path::{Path, PathBuf};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use sitepulse::models::website::Website;
use sitepulse::{AppState, db, handlers};
use sqlx::SqlitePool;
use tower::ServiceExt;

struct TestApp {
    router: Router,
    pool: SqlitePool,
    dir: PathBuf,
}

impl TestApp {
    async fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("sitepulse-websites-{}-{name}", std::process::id()));
        let pool = db::connect(&dir.join("test.db")).await.unwrap();
        let static_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("static");
        let router = handlers::router(AppState { pool: pool.clone() }, &static_dir);
        Self { router, pool, dir }
    }

    /// Sends a request and returns (status, Location header, body).
    async fn send(&self, request: Request<Body>) -> (StatusCode, Option<String>, String) {
        // Router is cheap to clone; `oneshot` consumes the clone.
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let location = response
            .headers()
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (
            status,
            location,
            String::from_utf8_lossy(&body).into_owned(),
        )
    }

    async fn get(&self, uri: &str) -> (StatusCode, Option<String>, String) {
        self.send(Request::get(uri).body(Body::empty()).unwrap())
            .await
    }

    async fn post_form(&self, uri: &str, form: &str) -> (StatusCode, Option<String>, String) {
        let request = Request::post(uri)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form.to_owned()))
            .unwrap();
        self.send(request).await
    }

    async fn cleanup(self) {
        self.pool.close().await;
        let _ = tokio::fs::remove_dir_all(self.dir).await;
    }
}

const VALID_FORM: &str =
    "name=Example&url=https%3A%2F%2Fexample.com&monitoring_interval=300&enabled=on";

#[tokio::test]
async fn empty_list_shows_prompt() {
    let app = TestApp::new("empty").await;
    let (status, _, body) = app.get("/websites").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("No websites registered yet"));
    app.cleanup().await;
}

#[tokio::test]
async fn new_form_has_defaults() {
    let app = TestApp::new("new").await;
    let (status, _, body) = app.get("/websites/new").await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(r#"action="/websites""#));
    assert!(body.contains(r#"value="300""#));
    assert!(body.contains(" checked"));
    app.cleanup().await;
}

#[tokio::test]
async fn create_persists_and_redirects() {
    let app = TestApp::new("create").await;

    let (status, location, _) = app.post_form("/websites", VALID_FORM).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some("/websites?msg=created"));

    let sites = Website::list(&app.pool).await.unwrap();
    assert_eq!(sites.len(), 1);
    assert_eq!(sites[0].url, "https://example.com/");
    assert_eq!(sites[0].monitoring_interval, 300);
    assert!(sites[0].enabled);

    let (_, _, body) = app.get("/websites?msg=created").await;
    assert!(body.contains("Website added."));
    assert!(body.contains("Example"));
    assert!(body.contains("5 min"));
    app.cleanup().await;
}

#[tokio::test]
async fn invalid_input_is_rejected_and_redisplayed() {
    let app = TestApp::new("invalid").await;

    let (status, _, body) = app
        .post_form(
            "/websites",
            "name=%3Cb%3EBad%3C%2Fb%3E&url=ftp%3A%2F%2Fexample.com&monitoring_interval=5",
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body.contains("URL must start with http:// or https://."));
    assert!(body.contains("Interval must be between 30 and 86400 seconds."));
    // The submitted name is shown again, HTML-escaped by Askama.
    assert!(body.contains("&#60;b&#62;Bad&#60;/b&#62;") || body.contains("&lt;b&gt;Bad&lt;/b&gt;"));
    assert!(!body.contains("<b>Bad</b>"));

    assert!(Website::list(&app.pool).await.unwrap().is_empty());
    app.cleanup().await;
}

#[tokio::test]
async fn unchecked_checkbox_creates_disabled_website() {
    let app = TestApp::new("disabled").await;
    let form = "name=Quiet&url=https%3A%2F%2Fquiet.example.com&monitoring_interval=60";
    let (status, _, _) = app.post_form("/websites", form).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert!(!Website::list(&app.pool).await.unwrap()[0].enabled);
    app.cleanup().await;
}

#[tokio::test]
async fn unknown_flash_code_is_ignored() {
    let app = TestApp::new("flash").await;
    let (status, _, body) = app.get("/websites?msg=%3Cscript%3E").await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body.contains("class=\"flash\""));
    app.cleanup().await;
}
