//! End-to-end tests for the website management pages.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use sitepulse::models::monitoring_result::MonitoringResult;
use sitepulse::models::website::{Website, WebsiteInput};
use sitepulse::services::monitor;
use sitepulse::services::scheduler::InFlight;
use sitepulse::{AppState, db, handlers};
use sqlx::SqlitePool;
use tower::ServiceExt;

struct TestApp {
    router: Router,
    pool: SqlitePool,
    in_flight: InFlight,
    dir: PathBuf,
}

impl TestApp {
    async fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("sitepulse-websites-{}-{name}", std::process::id()));
        let pool = db::connect(&dir.join("test.db")).await.unwrap();
        let static_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("static");
        let http = monitor::build_client(Duration::from_secs(2), true).unwrap();
        let state = AppState {
            pool: pool.clone(),
            http,
            in_flight: InFlight::new(),
            admin: common::admin(),
        };
        let in_flight = state.in_flight.clone();
        let router = common::signed_in(handlers::router(state, &static_dir));
        Self {
            router,
            pool,
            in_flight,
            dir,
        }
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

#[tokio::test]
async fn edit_form_is_prefilled_and_update_persists() {
    let app = TestApp::new("edit").await;
    app.post_form("/websites", VALID_FORM).await;
    let id = Website::list(&app.pool).await.unwrap()[0].id;

    let (status, _, body) = app.get(&format!("/websites/{id}/edit")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(&format!(r#"action="/websites/{id}""#)));
    assert!(body.contains(r#"value="https://example.com/""#));

    // No `enabled` field: the checkbox was unticked.
    let form = "name=Renamed&url=https%3A%2F%2Fexample.org%2Fhealth&monitoring_interval=60";
    let (status, location, _) = app.post_form(&format!("/websites/{id}"), form).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some("/websites?msg=updated"));

    let site = Website::find(&app.pool, id).await.unwrap().unwrap();
    assert_eq!(site.name, "Renamed");
    assert_eq!(site.url, "https://example.org/health");
    assert_eq!(site.monitoring_interval, 60);
    assert!(!site.enabled);
    app.cleanup().await;
}

#[tokio::test]
async fn invalid_update_keeps_existing_values() {
    let app = TestApp::new("bad-update").await;
    app.post_form("/websites", VALID_FORM).await;
    let id = Website::list(&app.pool).await.unwrap()[0].id;

    let form = "name=&url=not-a-url&monitoring_interval=300&enabled=on";
    let (status, _, body) = app.post_form(&format!("/websites/{id}"), form).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(body.contains("Name is required."));

    let site = Website::find(&app.pool, id).await.unwrap().unwrap();
    assert_eq!(site.name, "Example");
    app.cleanup().await;
}

#[tokio::test]
async fn unknown_or_malformed_ids_return_404() {
    let app = TestApp::new("missing").await;
    for uri in [
        "/websites/999/edit",
        "/websites/abc/edit",
        "/websites/-1/edit",
    ] {
        let (status, _, _) = app.get(uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "GET {uri}");
    }
    let (status, _, _) = app.post_form("/websites/999", VALID_FORM).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    app.cleanup().await;
}

#[tokio::test]
async fn toggle_sets_requested_state() {
    let app = TestApp::new("toggle").await;
    app.post_form("/websites", VALID_FORM).await;
    let id = Website::list(&app.pool).await.unwrap()[0].id;
    let uri = format!("/websites/{id}/toggle");

    for (value, expected, msg) in [
        ("false", false, "disabled"),
        ("false", false, "disabled"), // a repeated submit is harmless
        ("true", true, "enabled"),
    ] {
        let (status, location, _) = app.post_form(&uri, &format!("enabled={value}")).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        assert_eq!(location, Some(format!("/websites?msg={msg}")));
        let site = Website::find(&app.pool, id).await.unwrap().unwrap();
        assert_eq!(site.enabled, expected, "after enabled={value}");
    }

    let (status, _, _) = app.post_form("/websites/999/toggle", "enabled=true").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    app.cleanup().await;
}

#[tokio::test]
async fn delete_removes_website_and_its_results() {
    let app = TestApp::new("delete").await;
    app.post_form("/websites", VALID_FORM).await;
    let id = Website::list(&app.pool).await.unwrap()[0].id;

    sqlx::query(
        "INSERT INTO monitoring_results (website_id, checked_at, is_available) VALUES (?, ?, 1)",
    )
    .bind(id)
    .bind("2026-01-01T00:00:00Z")
    .execute(&app.pool)
    .await
    .unwrap();

    let (_, _, body) = app.get("/websites").await;
    assert!(body.contains(&format!(r#"action="/websites/{id}/delete""#)));

    let (status, location, _) = app.post_form(&format!("/websites/{id}/delete"), "").await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some("/websites?msg=deleted"));
    assert!(Website::find(&app.pool, id).await.unwrap().is_none());

    let results: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM monitoring_results")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(results, 0, "monitoring results should cascade-delete");

    let (status, _, _) = app.post_form(&format!("/websites/{id}/delete"), "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    app.cleanup().await;
}

#[tokio::test]
async fn delete_is_not_reachable_by_get() {
    let app = TestApp::new("delete-get").await;
    app.post_form("/websites", VALID_FORM).await;
    let id = Website::list(&app.pool).await.unwrap()[0].id;

    let (status, _, _) = app.get(&format!("/websites/{id}/delete")).await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert!(Website::find(&app.pool, id).await.unwrap().is_some());
    app.cleanup().await;
}

/// Starts a local site that answers /ok with 200 and /missing with 404.
async fn spawn_target() -> std::net::SocketAddr {
    use axum::routing::get;
    let app = Router::new()
        .route("/ok", get(|| async { "fine" }))
        .route("/missing", get(|| async { StatusCode::NOT_FOUND }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

async fn add_site(pool: &SqlitePool, name: &str, url: String, enabled: bool) -> i64 {
    Website::create(
        pool,
        &WebsiteInput {
            name: name.into(),
            url,
            monitoring_interval: 60,
            enabled,
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn check_now_records_result_and_shows_summary() {
    let app = TestApp::new("check-up").await;
    let addr = spawn_target().await;
    let id = add_site(&app.pool, "Local", format!("http://{addr}/ok"), true).await;

    let (_, _, body) = app.get("/websites").await;
    assert!(body.contains("Never"));
    assert!(body.contains(&format!(r#"action="/websites/{id}/check""#)));

    let (status, location, _) = app.post_form(&format!("/websites/{id}/check"), "").await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let location = location.unwrap();
    assert_eq!(location, format!("/websites?checked={id}"));

    let result = MonitoringResult::latest_for_website(&app.pool, id)
        .await
        .unwrap()
        .expect("check result stored");
    assert!(result.is_available);
    assert_eq!(result.status_code, Some(200));

    let (status, _, body) = app.get(&location).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Local: up, HTTP 200 in"), "{body}");
    assert!(body.contains(r#"<span class="badge badge-up">Up</span>"#));
    assert!(!body.contains("flash-error"));
    app.cleanup().await;
}

#[tokio::test]
async fn check_now_reports_down_website() {
    let app = TestApp::new("check-down").await;
    let addr = spawn_target().await;
    let id = add_site(&app.pool, "Gone", format!("http://{addr}/missing"), true).await;

    let (_, location, _) = app.post_form(&format!("/websites/{id}/check"), "").await;
    let (_, _, body) = app.get(&location.unwrap()).await;
    assert!(body.contains("Gone: down. HTTP 404 Not Found"), "{body}");
    assert!(body.contains("flash-error"));
    assert!(body.contains(r#"<span class="badge badge-down">Down</span>"#));
    app.cleanup().await;
}

#[tokio::test]
async fn disabled_website_is_not_checked() {
    let app = TestApp::new("check-disabled").await;
    let addr = spawn_target().await;
    let id = add_site(&app.pool, "Paused", format!("http://{addr}/ok"), false).await;

    let (_, _, body_before) = app.get("/websites").await;
    assert!(!body_before.contains(&format!(r#"action="/websites/{id}/check""#)));

    let (status, location, _) = app.post_form(&format!("/websites/{id}/check"), "").await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some("/websites?msg=check_disabled"));
    assert!(
        MonitoringResult::latest_for_website(&app.pool, id)
            .await
            .unwrap()
            .is_none()
    );
    app.cleanup().await;
}

#[tokio::test]
async fn check_now_skips_website_already_being_checked() {
    let app = TestApp::new("check-running").await;
    let addr = spawn_target().await;
    let id = add_site(&app.pool, "Busy", format!("http://{addr}/ok"), true).await;

    // Simulate the scheduler holding this website's check.
    let guard = app.in_flight.try_claim(id).unwrap();
    let (status, location, _) = app.post_form(&format!("/websites/{id}/check"), "").await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    assert_eq!(location.as_deref(), Some("/websites?msg=check_running"));
    assert!(
        MonitoringResult::latest_for_website(&app.pool, id)
            .await
            .unwrap()
            .is_none()
    );
    let (_, _, body) = app.get("/websites?msg=check_running").await;
    assert!(body.contains("already running"));

    // Once released, "Check now" works and releases the website again.
    drop(guard);
    let (_, location, _) = app.post_form(&format!("/websites/{id}/check"), "").await;
    assert_eq!(location, Some(format!("/websites?checked={id}")));
    assert!(!app.in_flight.contains(id));
    app.cleanup().await;
}

#[tokio::test]
async fn check_unknown_website_is_404_and_bad_query_is_ignored() {
    let app = TestApp::new("check-missing").await;
    let (status, _, _) = app.post_form("/websites/999/check", "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    for uri in ["/websites?checked=abc", "/websites?checked=999"] {
        let (status, _, body) = app.get(uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(!body.contains(r#"class="flash"#), "{uri}");
    }
    app.cleanup().await;
}
