//! End-to-end tests for the dashboard and the website detail page.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use sitepulse::models::monitoring_result::{MonitoringResult, NewMonitoringResult};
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
            std::env::temp_dir().join(format!("sitepulse-dashboard-{}-{name}", std::process::id()));
        let pool = db::connect(&dir.join("test.db")).await.unwrap();
        let static_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("static");
        let state = AppState {
            pool: pool.clone(),
            http: monitor::build_client(Duration::from_secs(2), true).unwrap(),
            in_flight: InFlight::new(),
            admin: common::admin(),
        };
        let in_flight = state.in_flight.clone();
        Self {
            router: common::signed_in(handlers::router(state, &static_dir)),
            pool,
            in_flight,
            dir,
        }
    }

    /// Sends a request and returns (status, Location header, body).
    async fn send(&self, request: Request<Body>) -> (StatusCode, Option<String>, String) {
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

    async fn get(&self, uri: &str) -> (StatusCode, String) {
        let (status, _, body) = self
            .send(Request::get(uri).body(Body::empty()).unwrap())
            .await;
        (status, body)
    }

    async fn post(&self, uri: &str) -> (StatusCode, Option<String>) {
        let request = Request::post(uri)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::empty())
            .unwrap();
        let (status, location, _) = self.send(request).await;
        (status, location)
    }

    async fn cleanup(self) {
        self.pool.close().await;
        let _ = tokio::fs::remove_dir_all(self.dir).await;
    }
}

async fn add_site(pool: &SqlitePool, name: &str, url: &str, enabled: bool) -> i64 {
    Website::create(
        pool,
        &WebsiteInput {
            name: name.into(),
            url: url.into(),
            monitoring_interval: 60,
            enabled,
        },
    )
    .await
    .unwrap()
}

async fn record(pool: &SqlitePool, website_id: i64, up: bool, ms: i64) {
    let result = NewMonitoringResult {
        website_id,
        status_code: Some(if up { 200 } else { 503 }),
        response_time_ms: Some(ms),
        is_available: up,
        error_message: (!up).then(|| "HTTP 503 Service Unavailable".to_owned()),
    };
    MonitoringResult::insert(pool, &result)
        .await
        .unwrap()
        .unwrap();
}

/// Extracts the text of the stat with the given element id.
fn stat(body: &str, id: &str) -> String {
    let marker = format!(r#"id="{id}">"#);
    let start = body.find(&marker).unwrap_or_else(|| panic!("{id} missing")) + marker.len();
    let end = start + body[start..].find("</span>").unwrap();
    body[start..end].trim().to_owned()
}

#[tokio::test]
async fn empty_dashboard_shows_prompts() {
    let app = TestApp::new("empty").await;
    let (status, body) = app.get("/").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stat(&body, "stat-total"), "0");
    assert_eq!(stat(&body, "stat-operational"), "0");
    assert_eq!(stat(&body, "stat-down"), "0");
    assert!(body.contains("No websites registered yet"));
    assert!(body.contains("No monitoring results yet"));
    assert!(body.contains(r#"src="/static/js/refresh.js""#));
    app.cleanup().await;
}

#[tokio::test]
async fn dashboard_reflects_each_status_from_the_database() {
    let app = TestApp::new("statuses").await;
    let up = add_site(&app.pool, "Alpha up", "https://alpha.example/", true).await;
    let down = add_site(&app.pool, "Bravo down", "https://bravo.example/", true).await;
    let _new = add_site(&app.pool, "Charlie new", "https://charlie.example/", true).await;
    let off = add_site(&app.pool, "Delta off", "https://delta.example/", false).await;

    record(&app.pool, up, true, 120).await;
    record(&app.pool, down, true, 80).await;
    record(&app.pool, down, false, 900).await; // latest result wins
    record(&app.pool, off, true, 50).await; // stale: monitoring is off

    let (_, body) = app.get("/").await;
    assert_eq!(stat(&body, "stat-total"), "4");
    assert_eq!(stat(&body, "stat-operational"), "1");
    assert_eq!(stat(&body, "stat-down"), "1");
    // Only operational websites count towards the average.
    assert!(stat(&body, "stat-avg").starts_with("120"));
    assert!(body.contains("1 awaiting first check."));
    assert!(body.contains("1 with monitoring disabled."));

    // One badge per status; down is listed first.
    for label in ["Operational", "Down", "Unknown", "Disabled"] {
        let badge = format!(
            r#"<span class="badge status-{}">{label}</span>"#,
            label.to_lowercase()
        );
        assert_eq!(body.matches(&badge).count(), 1, "{badge}");
    }
    let pos = |text: &str| body.find(text).unwrap();
    assert!(pos(">Bravo down<") < pos(">Charlie new<"));
    assert!(pos(">Charlie new<") < pos(">Alpha up<"));
    assert!(pos(">Alpha up<") < pos(">Delta off<"));

    // Recent checks list the newest result, with its error.
    assert!(body.contains("HTTP 503 Service Unavailable"));
    assert!(body.contains(&format!(r#"href="/websites/{down}">Bravo down</a>"#)));
    app.cleanup().await;
}

#[tokio::test]
async fn dashboard_updates_when_a_result_is_recorded() {
    let app = TestApp::new("updates").await;
    let id = add_site(&app.pool, "Site", "https://site.example/", true).await;

    let (_, body) = app.get("/").await;
    assert_eq!(stat(&body, "stat-operational"), "0");
    assert!(body.contains(r#"<span class="badge status-unknown">Unknown</span>"#));

    record(&app.pool, id, true, 42).await;
    let (_, body) = app.get("/").await;
    assert_eq!(stat(&body, "stat-operational"), "1");
    assert!(body.contains(r#"<span class="badge status-operational">Operational</span>"#));
    assert!(body.contains("42 ms"));

    record(&app.pool, id, false, 7).await;
    let (_, body) = app.get("/").await;
    assert_eq!(stat(&body, "stat-operational"), "0");
    assert_eq!(stat(&body, "stat-down"), "1");
    app.cleanup().await;
}

#[tokio::test]
async fn names_are_escaped_on_the_dashboard() {
    let app = TestApp::new("escape").await;
    let id = add_site(
        &app.pool,
        "<script>alert(1)</script>",
        "https://x.example/",
        true,
    )
    .await;
    record(&app.pool, id, true, 1).await;
    let (_, body) = app.get("/").await;
    assert!(!body.contains("<script>alert(1)</script>"));
    assert!(body.contains("&#60;script&#62;") || body.contains("&lt;script&gt;"));
    app.cleanup().await;
}

#[tokio::test]
async fn detail_page_shows_settings_status_and_history() {
    let app = TestApp::new("detail").await;
    let id = add_site(&app.pool, "Example", "https://example.com/", true).await;

    let (status, body) = app.get(&format!("/websites/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("<title>Example · SitePulse</title>"));
    assert!(body.contains(r#"<span class="badge status-unknown">Unknown</span>"#));
    assert!(body.contains("has not been checked yet"));
    assert!(body.contains(&format!(r#"action="/websites/{id}/check?from=detail""#)));

    record(&app.pool, id, true, 10).await;
    record(&app.pool, id, false, 20).await;
    let (_, body) = app.get(&format!("/websites/{id}")).await;
    assert!(body.contains(r#"<span class="badge status-down">Down</span>"#));
    assert_eq!(
        body.matches(r#"<span class="badge badge-up">Up</span>"#)
            .count(),
        1
    );
    assert_eq!(
        body.matches(r#"<span class="badge badge-down">Down</span>"#)
            .count(),
        1
    );
    assert!(body.contains("HTTP 503"));

    // Disabled websites show the status and no "Check now" button.
    Website::set_enabled(&app.pool, id, false).await.unwrap();
    let (_, body) = app.get(&format!("/websites/{id}")).await;
    assert!(body.contains(r#"<span class="badge status-disabled">Disabled</span>"#));
    assert!(!body.contains("/check?from=detail"));
    app.cleanup().await;
}

#[tokio::test]
async fn detail_page_404s_for_unknown_ids() {
    let app = TestApp::new("detail-404").await;
    for uri in ["/websites/999", "/websites/0", "/websites/abc"] {
        let (status, _) = app.get(uri).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{uri}");
    }
    app.cleanup().await;
}

#[tokio::test]
async fn check_from_detail_page_returns_there() {
    let app = TestApp::new("detail-check").await;
    // Nothing listens on port 9 locally, so the check fails fast.
    let id = add_site(&app.pool, "Closed", "http://127.0.0.1:9/", true).await;

    let (status, location) = app.post(&format!("/websites/{id}/check?from=detail")).await;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let location = location.unwrap();
    assert_eq!(location, format!("/websites/{id}?checked=1"));
    let (_, body) = app.get(&location).await;
    assert!(body.contains("Closed: down."), "{body}");

    // A check already in progress redirects back with a message.
    let _guard = app.in_flight.try_claim(id).unwrap();
    let (_, location) = app.post(&format!("/websites/{id}/check?from=detail")).await;
    assert_eq!(
        location.as_deref(),
        Some(format!("/websites/{id}?msg=check_running").as_str())
    );

    // Unknown `from` values fall back to the list page.
    let (_, location) = app
        .post(&format!("/websites/{id}/check?from=https://evil.example"))
        .await;
    assert_eq!(location.as_deref(), Some("/websites?msg=check_running"));
    app.cleanup().await;
}

/// Returns the `<a href="...">` opening tag for a sidebar link.
fn nav_link<'a>(body: &'a str, href: &str) -> &'a str {
    let nav_start = body
        .find(r#"<nav class="sidebar""#)
        .expect("sidebar missing");
    let nav = &body[nav_start..nav_start + body[nav_start..].find("</nav>").unwrap()];
    let marker = format!(r#"<a href="{href}""#);
    let start = nav
        .find(&marker)
        .unwrap_or_else(|| panic!("{href} link missing"));
    &nav[start..start + nav[start..].find('>').unwrap()]
}

#[tokio::test]
async fn sidebar_marks_the_current_section() {
    let app = TestApp::new("nav").await;
    let id = add_site(&app.pool, "Example", "https://example.com/", true).await;

    // (page, the one sidebar link that should be current)
    let cases = [
        ("/".to_owned(), "/"),
        ("/websites".to_owned(), "/websites"),
        ("/websites/new".to_owned(), "/websites/new"),
        (format!("/websites/{id}"), "/websites"),
        (format!("/websites/{id}/edit"), "/websites"),
    ];
    for (page, current) in &cases {
        let (status, body) = app.get(page).await;
        assert_eq!(status, StatusCode::OK, "{page}");
        assert!(body.contains(r#"<header class="site-header">"#), "{page}");
        assert!(
            body.contains(r##"<a class="skip-link" href="#main">"##),
            "{page}"
        );
        for href in ["/", "/websites", "/websites/new"] {
            let is_current = nav_link(&body, href).contains(r#"aria-current="page""#);
            assert_eq!(is_current, href == *current, "{page}: link {href}");
        }
    }

    app.cleanup().await;
}

#[tokio::test]
async fn table_cells_carry_labels_for_the_card_layout() {
    let app = TestApp::new("cards").await;
    let up = add_site(&app.pool, "Up site", "https://up.example/", true).await;
    let down = add_site(&app.pool, "Down site", "https://down.example/", true).await;
    record(&app.pool, up, true, 120).await;
    record(&app.pool, down, false, 900).await;

    for page in [
        "/".to_owned(),
        "/websites".to_owned(),
        format!("/websites/{down}"),
    ] {
        let (_, body) = app.get(&page).await;
        assert!(
            body.contains(r#"<table class="table responsive" role="table">"#),
            "{page}"
        );
        let cells = body.matches("<td ").count();
        let labelled = body.matches("data-label=").count();
        let action_cells = body.matches(r#"<td role="cell" class="actions">"#).count();
        assert!(cells > 0, "{page}");
        // Every cell has a label except the row actions on the Websites page.
        assert_eq!(cells, labelled + action_cells, "{page}");
    }

    app.cleanup().await;
}

#[tokio::test]
async fn chart_data_is_listed_as_text() {
    let app = TestApp::new("chart-data").await;
    let id = add_site(&app.pool, "Charted", "https://charted.example/", true).await;
    record(&app.pool, id, true, 150).await;
    record(&app.pool, id, false, 900).await;

    let (_, body) = app.get(&format!("/websites/{id}")).await;
    assert!(body.contains(r#"<div class="chart-scroll">"#));
    assert!(body.contains("<summary>Show chart data</summary>"));
    let data = &body[body.find(r#"<details class="chart-data">"#).unwrap()..];
    let data = &data[..data.find("</details>").unwrap()];
    assert!(data.contains("Average response time per"));
    assert!(data.contains("Periods with failed checks"));
    assert!(data.contains(r#"<li class="fail">"#));

    app.cleanup().await;
}

#[tokio::test]
async fn form_errors_are_linked_to_their_fields() {
    let app = TestApp::new("form-a11y").await;
    let request = Request::post("/websites")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("name=&url=ftp%3A%2F%2Fx&monitoring_interval=5"))
        .unwrap();
    let (status, _, body) = app.send(request).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    for (field, error_id) in [("name", "name-error"), ("url", "url-error")] {
        let start = body.find(&format!(r#"<input id="{field}""#)).unwrap();
        let tag = &body[start..start + body[start..].find('>').unwrap()];
        assert!(tag.contains(r#"aria-invalid="true""#), "{field}: {tag}");
        assert!(
            tag.contains(&format!(r#"aria-describedby="{error_id}""#)),
            "{field}: {tag}"
        );
        assert!(body.contains(&format!(r#"id="{error_id}""#)), "{field}");
    }
    let start = body.find(r#"<input id="monitoring_interval""#).unwrap();
    let tag = &body[start..start + body[start..].find('>').unwrap()];
    assert!(
        tag.contains(r#"aria-describedby="interval-hint interval-error""#),
        "{tag}"
    );

    app.cleanup().await;
}
