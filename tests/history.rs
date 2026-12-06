//! End-to-end tests for a website's history, statistics and chart.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use sitepulse::models::website::{Website, WebsiteInput};
use sitepulse::services::monitor;
use sitepulse::services::scheduler::InFlight;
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
        let dir = std::env::temp_dir().join(format!(
            "sitepulse-history-it-{}-{name}",
            std::process::id()
        ));
        let _ = tokio::fs::remove_dir_all(&dir).await;
        let pool = db::connect(&dir.join("test.db")).await.unwrap();
        let static_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("static");
        let state = AppState {
            pool: pool.clone(),
            http: monitor::build_client(Duration::from_secs(2), true).unwrap(),
            in_flight: InFlight::new(),
            admin: common::admin(),
        };
        Self {
            router: common::signed_in(handlers::router(state, &static_dir)),
            pool,
            dir,
        }
    }

    async fn get(&self, uri: &str) -> (StatusCode, String) {
        let response = self
            .router
            .clone()
            .oneshot(Request::get(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    async fn add_site(&self, name: &str) -> i64 {
        Website::create(
            &self.pool,
            &WebsiteInput {
                name: name.into(),
                url: "https://example.com/".into(),
                monitoring_interval: 60,
                enabled: true,
            },
        )
        .await
        .unwrap()
    }

    /// Stores a check `minutes_ago` minutes in the past.
    async fn add_check(&self, id: i64, minutes_ago: i64, up: bool, ms: i64) {
        sqlx::query(
            "INSERT INTO monitoring_results
                 (website_id, checked_at, status_code, response_time_ms, is_available, error_message)
             VALUES (?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?), ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(format!("-{minutes_ago} minutes"))
        .bind(if up { 200 } else { 503 })
        .bind(ms)
        .bind(up)
        .bind(if up { None } else { Some("HTTP 503 Service Unavailable") })
        .execute(&self.pool)
        .await
        .unwrap();
    }

    async fn cleanup(self) {
        self.pool.close().await;
        let _ = tokio::fs::remove_dir_all(self.dir).await;
    }
}

/// The text inside the element with `id="{id}"`.
fn stat(body: &str, id: &str) -> String {
    let marker = format!(r#"id="{id}">"#);
    let start = body.find(&marker).unwrap_or_else(|| panic!("{id} missing")) + marker.len();
    body[start..].split('<').next().unwrap().trim().to_owned()
}

#[tokio::test]
async fn statistics_follow_the_selected_range() {
    let app = TestApp::new("ranges").await;
    let id = app.add_site("Example").await;
    // Last 24 hours: 3 up (100/200/300 ms), 1 down.
    app.add_check(id, 10, true, 100).await;
    app.add_check(id, 70, true, 200).await;
    app.add_check(id, 300, true, 300).await;
    app.add_check(id, 20, false, 50).await;
    // Three days ago: 1 down, in the 7- and 30-day ranges only.
    app.add_check(id, 3 * 24 * 60, false, 9_000).await;
    // Twenty days ago: 1 up at 600 ms, in the 30-day range only.
    app.add_check(id, 20 * 24 * 60, true, 600).await;
    // Older than 30 days: never counted.
    app.add_check(id, 40 * 24 * 60, false, 1).await;

    // Default range is the last 24 hours.
    let (status, body) = app.get(&format!("/websites/{id}")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains(&format!(
        r#"<a href="/websites/{id}?range=24h" aria-current="page">Last 24 hours</a>"#
    )));
    assert_eq!(stat(&body, "stat-uptime"), "75.00%");
    assert_eq!(stat(&body, "stat-successful"), "3");
    assert_eq!(stat(&body, "stat-failed"), "1");
    assert_eq!(stat(&body, "stat-avg"), "200 ms");

    let (_, body) = app.get(&format!("/websites/{id}?range=7d")).await;
    assert!(body.contains(&format!(
        r#"<a href="/websites/{id}?range=7d" aria-current="page">Last 7 days</a>"#
    )));
    assert_eq!(stat(&body, "stat-uptime"), "60.00%");
    assert_eq!(stat(&body, "stat-failed"), "2");
    assert_eq!(stat(&body, "stat-avg"), "200 ms");

    let (_, body) = app.get(&format!("/websites/{id}?range=30d")).await;
    // 4 of 6: 66.666…% is rounded down.
    assert_eq!(stat(&body, "stat-uptime"), "66.66%");
    assert_eq!(stat(&body, "stat-successful"), "4");
    assert_eq!(stat(&body, "stat-avg"), "300 ms");
    assert!(
        body.contains("Showing checks 1&ndash;6 of 6") || body.contains("Showing checks 1–6 of 6")
    );

    app.cleanup().await;
}

#[tokio::test]
async fn website_without_checks_shows_no_data() {
    let app = TestApp::new("empty").await;
    let id = app.add_site("Fresh").await;

    let (status, body) = app.get(&format!("/websites/{id}?range=30d")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stat(&body, "stat-uptime"), "No data");
    assert_eq!(stat(&body, "stat-successful"), "0");
    assert!(!body.contains(r#"role="img""#), "no chart expected");
    assert!(body.contains("no response time to chart"));
    assert!(body.contains("has not been checked yet"));

    // Checked, but not within the range.
    app.add_check(id, 2 * 24 * 60, true, 10).await;
    let (_, body) = app.get(&format!("/websites/{id}?range=24h")).await;
    assert_eq!(stat(&body, "stat-uptime"), "No data");
    assert!(body.contains("No checks in the last 24 hours."));

    app.cleanup().await;
}

#[tokio::test]
async fn chart_plots_response_times_and_marks_failures() {
    let app = TestApp::new("chart").await;
    let id = app.add_site("Charted").await;
    for minutes in [5, 50, 95, 140] {
        app.add_check(id, minutes, true, 120).await;
    }
    app.add_check(id, 120, false, 0).await;

    let (_, body) = app.get(&format!("/websites/{id}")).await;
    assert!(body.contains(r#"<svg viewBox="0 0 720 240" role="img""#));
    assert_eq!(body.matches(r#"<circle class="point""#).count(), 4);
    assert!(body.contains(r#"<polyline class="line""#));
    assert_eq!(body.matches(r#"<rect class="fail-mark""#).count(), 1);
    assert!(body.contains("1 of 1 check failed"));
    assert!(body.contains("average 120 ms over 1 successful check"));
    // 120 ms rounds the axis to 200 ms.
    assert!(body.contains(">200 ms</text>"));

    app.cleanup().await;
}

#[tokio::test]
async fn always_down_website_still_shows_when_it_failed() {
    let app = TestApp::new("down").await;
    let id = app.add_site("Down").await;
    app.add_check(id, 5, false, 10_000).await;
    app.add_check(id, 40, false, 10_000).await;

    let (_, body) = app.get(&format!("/websites/{id}")).await;
    assert_eq!(stat(&body, "stat-uptime"), "0.00%");
    assert_eq!(stat(&body, "stat-avg"), "—");
    assert!(body.contains(r#"role="img""#));
    assert_eq!(body.matches(r#"<rect class="fail-mark""#).count(), 2);
    assert_eq!(body.matches(r#"<circle class="point""#).count(), 0);
    assert!(body.contains("Every check in this range failed"));

    app.cleanup().await;
}

#[tokio::test]
async fn history_is_paginated_within_the_range() {
    let app = TestApp::new("pages").await;
    let id = app.add_site("Busy").await;
    // 120 checks one minute apart; the newest has response time 1 ms.
    for minute in 1..=120 {
        app.add_check(id, minute, true, minute).await;
    }

    let (_, body) = app.get(&format!("/websites/{id}?range=7d")).await;
    assert!(body.contains("Page 1 of 3"));
    assert!(body.contains(">1 ms</td>"));
    assert!(!body.contains(">51 ms</td>"));
    assert!(body.contains(&format!(
        r#"href="/websites/{id}?range=7d&amp;page=2" rel="next""#
    )));
    assert!(!body.contains(r#"rel="prev""#));

    let (status, body) = app.get(&format!("/websites/{id}?range=7d&page=2")).await;
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("Page 2 of 3"));
    assert!(
        body.contains("Showing checks 51&ndash;100 of 120")
            || body.contains("Showing checks 51–100 of 120")
    );
    assert!(body.contains(">51 ms</td>"));
    assert!(!body.contains(">50 ms</td>"));
    assert!(body.contains(r#"rel="prev""#));

    let (_, body) = app.get(&format!("/websites/{id}?range=7d&page=3")).await;
    assert!(body.contains(">120 ms</td>"));
    assert!(!body.contains(r#"rel="next""#));

    let (status, _) = app.get(&format!("/websites/{id}?range=7d&page=4")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    app.cleanup().await;
}

#[tokio::test]
async fn invalid_range_or_page_is_rejected() {
    let app = TestApp::new("invalid").await;
    let id = app.add_site("Strict").await;

    for query in [
        "range=1y",
        "range=%3Cscript%3E",
        "page=0",
        "page=-1",
        "page=two",
    ] {
        let (status, body) = app.get(&format!("/websites/{id}?{query}")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
        assert!(!body.contains("<script>"), "{query}");
    }
    // Page 1 of an empty history is fine; an empty value means the default.
    let (status, _) = app.get(&format!("/websites/{id}?range=&page=1")).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = app.get(&format!("/websites/{id}?page=2")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    // A huge page number must not overflow while computing the offset.
    let (status, _) = app.get(&format!("/websites/{id}?page={}", i64::MAX)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = app.get("/websites/9999?range=7d").await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    app.cleanup().await;
}
