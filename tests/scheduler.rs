//! Tests for the automatic monitoring scheduler against local HTTP servers.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::routing::get;
use sitepulse::db;
use sitepulse::models::website::{Website, WebsiteInput};
use sitepulse::services::monitor;
use sitepulse::services::scheduler::{InFlight, Scheduler};
use sqlx::SqlitePool;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// Counts how many requests the target server is handling at once.
#[derive(Clone, Default)]
struct Load {
    active: Arc<AtomicUsize>,
    peak: Arc<AtomicUsize>,
    total: Arc<AtomicUsize>,
}

async fn slow(State(load): State<Load>) -> &'static str {
    let now = load.active.fetch_add(1, Ordering::SeqCst) + 1;
    load.peak.fetch_max(now, Ordering::SeqCst);
    load.total.fetch_add(1, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(300)).await;
    load.active.fetch_sub(1, Ordering::SeqCst);
    "done"
}

async fn spawn_target(load: Load) -> SocketAddr {
    let app = Router::new()
        .route("/ok", get(|| async { "fine" }))
        .route("/slow", get(slow))
        .with_state(load);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

/// An address on which nothing is listening (connection refused).
async fn closed_port() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap()
}

async fn test_pool(name: &str) -> (SqlitePool, PathBuf) {
    let dir =
        std::env::temp_dir().join(format!("sitepulse-scheduler-{}-{name}", std::process::id()));
    let _ = tokio::fs::remove_dir_all(&dir).await;
    let pool = db::connect(&dir.join("test.db")).await.unwrap();
    (pool, dir)
}

async fn add_site(pool: &SqlitePool, name: &str, url: String, enabled: bool) -> i64 {
    let input = WebsiteInput {
        name: name.to_owned(),
        url,
        monitoring_interval: 300,
        enabled,
    };
    Website::create(pool, &input).await.unwrap()
}

async fn result_count(pool: &SqlitePool, website_id: i64) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM monitoring_results WHERE website_id = ?")
        .bind(website_id)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Starts a scheduler with a fast tick and returns its shutdown sender.
fn start(
    pool: &SqlitePool,
    in_flight: InFlight,
    limit: usize,
) -> (watch::Sender<bool>, JoinHandle<()>) {
    let http = monitor::build_client(Duration::from_secs(5), true).unwrap();
    let scheduler = Scheduler::new(pool.clone(), http, in_flight, limit, Duration::from_secs(5))
        .with_tick(Duration::from_millis(50));
    let (tx, rx) = watch::channel(false);
    (tx, tokio::spawn(scheduler.run(rx)))
}

/// Polls until `website_ids` all have at least one result, or panics.
async fn wait_for_results(pool: &SqlitePool, website_ids: &[i64]) {
    for _ in 0..200 {
        let mut done = true;
        for &id in website_ids {
            done &= result_count(pool, id).await > 0;
        }
        if done {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("websites were not checked in time");
}

async fn stop(tx: watch::Sender<bool>, handle: JoinHandle<()>) {
    tx.send(true).unwrap();
    tokio::time::timeout(Duration::from_secs(10), handle)
        .await
        .expect("scheduler stops promptly")
        .unwrap();
}

#[tokio::test]
async fn checks_due_websites_automatically_and_isolates_failures() {
    let (pool, dir) = test_pool("auto").await;
    let addr = spawn_target(Load::default()).await;
    let down = closed_port().await;

    let up = add_site(&pool, "Up", format!("http://{addr}/ok"), true).await;
    let broken = add_site(&pool, "Broken", format!("http://{down}/"), true).await;
    let paused = add_site(&pool, "Paused", format!("http://{addr}/ok"), false).await;

    let (tx, handle) = start(&pool, InFlight::new(), 5);
    wait_for_results(&pool, &[up, broken]).await;
    // Several more ticks pass; nothing is due again within 300 seconds.
    tokio::time::sleep(Duration::from_millis(300)).await;
    stop(tx, handle).await;

    assert_eq!(result_count(&pool, up).await, 1);
    assert_eq!(result_count(&pool, broken).await, 1);
    assert_eq!(result_count(&pool, paused).await, 0);

    let failed: bool =
        sqlx::query_scalar("SELECT is_available FROM monitoring_results WHERE website_id = ?")
            .bind(broken)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!failed, "failed check is stored as down");

    pool.close().await;
    let _ = tokio::fs::remove_dir_all(dir).await;
}

#[tokio::test]
async fn concurrency_is_limited_but_checks_run_in_parallel() {
    let (pool, dir) = test_pool("limit").await;
    let load = Load::default();
    let addr = spawn_target(load.clone()).await;

    let mut ids = Vec::new();
    for i in 0..6 {
        ids.push(
            add_site(
                &pool,
                &format!("Slow {i}"),
                format!("http://{addr}/slow"),
                true,
            )
            .await,
        );
    }

    let (tx, handle) = start(&pool, InFlight::new(), 2);
    wait_for_results(&pool, &ids).await;
    stop(tx, handle).await;

    let failures: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM monitoring_results WHERE is_available = 0")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(failures, 0, "every check reached the server");
    for &id in &ids {
        assert_eq!(
            result_count(&pool, id).await,
            1,
            "website {id} checked once"
        );
    }
    assert_eq!(
        load.total.load(Ordering::SeqCst),
        6,
        "each website requested once"
    );
    assert_eq!(
        load.peak.load(Ordering::SeqCst),
        2,
        "never more than the limit"
    );

    pool.close().await;
    let _ = tokio::fs::remove_dir_all(dir).await;
}

#[tokio::test]
async fn skips_website_that_is_already_being_checked() {
    let (pool, dir) = test_pool("overlap").await;
    let addr = spawn_target(Load::default()).await;
    let busy = add_site(&pool, "Busy", format!("http://{addr}/ok"), true).await;
    let free = add_site(&pool, "Free", format!("http://{addr}/ok"), true).await;

    let in_flight = InFlight::new();
    // Pretend a manual "Check now" for `busy` is running.
    let guard = in_flight.try_claim(busy).unwrap();
    let (tx, handle) = start(&pool, in_flight.clone(), 5);

    wait_for_results(&pool, &[free]).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(result_count(&pool, busy).await, 0);

    // Once the other check finishes, the scheduler picks the website up.
    drop(guard);
    wait_for_results(&pool, &[busy]).await;
    stop(tx, handle).await;
    assert!(!in_flight.contains(busy));

    pool.close().await;
    let _ = tokio::fs::remove_dir_all(dir).await;
}

/// Waits until the target server is handling at least one request.
async fn wait_until_busy(load: &Load) {
    for _ in 0..200 {
        if load.active.load(Ordering::SeqCst) > 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("target server never received a request");
}

#[tokio::test]
async fn queued_check_respects_changes_made_while_waiting() {
    let (pool, dir) = test_pool("queued").await;
    let load = Load::default();
    let addr = spawn_target(load.clone()).await;

    // With one permit, `first` runs while the other two wait their turn.
    let first = add_site(&pool, "First", format!("http://{addr}/slow"), true).await;
    let disabled = add_site(&pool, "Disabled later", format!("http://{addr}/ok"), true).await;
    let deleted = add_site(&pool, "Deleted later", format!("http://{addr}/ok"), true).await;

    let (tx, handle) = start(&pool, InFlight::new(), 1);
    wait_until_busy(&load).await;
    Website::set_enabled(&pool, disabled, false).await.unwrap();
    Website::delete(&pool, deleted).await.unwrap();

    wait_for_results(&pool, &[first]).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    stop(tx, handle).await;

    assert_eq!(
        result_count(&pool, disabled).await,
        0,
        "disabled site skipped"
    );
    assert_eq!(
        result_count(&pool, deleted).await,
        0,
        "deleted site skipped"
    );
    assert_eq!(
        load.total.load(Ordering::SeqCst),
        1,
        "only one request sent"
    );

    pool.close().await;
    let _ = tokio::fs::remove_dir_all(dir).await;
}

#[tokio::test]
async fn shutdown_stops_scheduler_without_websites() {
    let (pool, dir) = test_pool("shutdown").await;
    let (tx, handle) = start(&pool, InFlight::new(), 1);
    tokio::time::sleep(Duration::from_millis(100)).await;
    stop(tx, handle).await;

    pool.close().await;
    let _ = tokio::fs::remove_dir_all(dir).await;
}
