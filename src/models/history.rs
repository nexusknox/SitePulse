//! Monitoring history and statistics for one website over a time range.
//!
//! # How the statistics are calculated
//!
//! Everything is computed from the stored rows in `monitoring_results`
//! whose `checked_at` falls inside the selected window (for example the last
//! 24 hours, ending now). Nothing is estimated or interpolated.
//!
//! - **Total checks**: the number of results in the window.
//! - **Successful checks**: results with `is_available = 1`, meaning the
//!   website answered with an HTTP status from 200 to 399.
//! - **Failed checks**: every other result (error status, timeout, DNS,
//!   connection or TLS failure).
//! - **Uptime %**: `successful / total × 100`. Each check counts once,
//!   whatever the website's interval. Periods with no checks (monitoring
//!   disabled, or SitePulse not running) are not counted as up or down.
//!   With no checks in the window, uptime is shown as "no data", not 0 %
//!   or 100 %.
//! - **Average response time**: the mean `response_time_ms` of successful
//!   checks only. Failed checks are left out because a timeout records the
//!   time limit, not a real response time, and would distort the average.

use sqlx::SqlitePool;

use crate::models::monitoring_result::MonitoringResult;

/// The time ranges a user can pick on a website's page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeRange {
    Last24Hours,
    Last7Days,
    Last30Days,
}

impl TimeRange {
    pub const ALL: [TimeRange; 3] = [Self::Last24Hours, Self::Last7Days, Self::Last30Days];

    /// Parses the `?range=` query value. `None` for anything unknown.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "24h" => Some(Self::Last24Hours),
            "7d" => Some(Self::Last7Days),
            "30d" => Some(Self::Last30Days),
            _ => None,
        }
    }

    /// The value used in URLs, e.g. `7d`.
    pub fn key(self) -> &'static str {
        match self {
            Self::Last24Hours => "24h",
            Self::Last7Days => "7d",
            Self::Last30Days => "30d",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Last24Hours => "Last 24 hours",
            Self::Last7Days => "Last 7 days",
            Self::Last30Days => "Last 30 days",
        }
    }

    /// SQLite date modifier that moves "now" back to the window start.
    fn sqlite_modifier(self) -> &'static str {
        match self {
            Self::Last24Hours => "-24 hours",
            Self::Last7Days => "-7 days",
            Self::Last30Days => "-30 days",
        }
    }

    /// Length of the whole window in seconds.
    pub fn seconds(self) -> i64 {
        match self {
            Self::Last24Hours => 24 * 3600,
            Self::Last7Days => 7 * 24 * 3600,
            Self::Last30Days => 30 * 24 * 3600,
        }
    }

    /// Width of one chart bucket: 15 minutes, 2 hours or 6 hours, giving
    /// 96, 84 or 120 points. Grouping keeps the chart readable and its size
    /// fixed no matter how many checks were made.
    pub fn bucket_seconds(self) -> i64 {
        match self {
            Self::Last24Hours => 15 * 60,
            Self::Last7Days => 2 * 3600,
            Self::Last30Days => 6 * 3600,
        }
    }

    pub fn bucket_count(self) -> usize {
        (self.seconds() / self.bucket_seconds()) as usize
    }
}

/// A fixed time window, `start..=end`, as stored-format UTC timestamps.
///
/// Both ends come from SQLite's clock in the same format as `checked_at`,
/// so plain text comparison orders them correctly and the
/// `(website_id, checked_at)` index can be used. Every query for one page
/// uses the same window, so the numbers agree even if a check is stored
/// while the page is being built.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Window {
    pub start: String,
    pub end: String,
}

impl Window {
    /// The window for `range`, ending now.
    pub async fn ending_now(pool: &SqlitePool, range: TimeRange) -> Result<Window, sqlx::Error> {
        sqlx::query_as(
            "SELECT strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?) AS start,
                    strftime('%Y-%m-%dT%H:%M:%fZ', 'now') AS end",
        )
        .bind(range.sqlite_modifier())
        .fetch_one(pool)
        .await
    }
}

/// Summary numbers for one website within a window.
#[derive(Debug, Clone, PartialEq)]
pub struct RangeStats {
    pub total: i64,
    pub successful: i64,
    pub failed: i64,
    /// Mean response time of successful checks; `None` if there were none.
    pub avg_response_ms: Option<f64>,
}

#[derive(sqlx::FromRow)]
struct StatsRow {
    total: i64,
    successful: Option<i64>,
    avg_response_ms: Option<f64>,
}

impl RangeStats {
    pub async fn for_website(
        pool: &SqlitePool,
        website_id: i64,
        window: &Window,
    ) -> Result<RangeStats, sqlx::Error> {
        // SUM and AVG return NULL when no rows match, hence the Options.
        let row: StatsRow = sqlx::query_as(
            "SELECT COUNT(*) AS total,
                    SUM(is_available) AS successful,
                    AVG(CASE WHEN is_available = 1 THEN response_time_ms END) AS avg_response_ms
             FROM monitoring_results
             WHERE website_id = ? AND checked_at >= ? AND checked_at <= ?",
        )
        .bind(website_id)
        .bind(&window.start)
        .bind(&window.end)
        .fetch_one(pool)
        .await?;
        let successful = row.successful.unwrap_or(0);
        Ok(RangeStats {
            total: row.total,
            successful,
            failed: row.total - successful,
            avg_response_ms: row.avg_response_ms,
        })
    }

    /// `successful / total × 100`, or `None` when there are no checks.
    pub fn uptime_percent(&self) -> Option<f64> {
        (self.total > 0).then(|| self.successful as f64 * 100.0 / self.total as f64)
    }

    /// Uptime with two decimals, e.g. `99.95%`, or `No data`.
    ///
    /// The value is rounded *down*, so a single failure never shows as
    /// `100.00%`: 99 999 successes out of 100 000 reads `99.99%`.
    pub fn uptime_display(&self) -> String {
        match self.uptime_percent() {
            Some(pct) => format!("{:.2}%", (pct * 100.0).floor() / 100.0),
            None => "No data".to_owned(),
        }
    }

    /// Average response time rounded to whole milliseconds, e.g. `182 ms`.
    pub fn avg_response_display(&self) -> String {
        match self.avg_response_ms {
            Some(ms) => format!("{} ms", ms.round() as i64),
            None => "—".to_owned(),
        }
    }
}

/// Aggregated checks in one chart bucket.
#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct Bucket {
    /// Position from the window start, `0..bucket_count`.
    pub index: i64,
    pub total: i64,
    pub failed: i64,
    /// Mean response time of the bucket's successful checks.
    pub avg_response_ms: Option<f64>,
}

impl Bucket {
    /// Groups the window's checks into fixed-width buckets, oldest first.
    /// Buckets without checks are not returned.
    pub async fn for_website(
        pool: &SqlitePool,
        website_id: i64,
        window: &Window,
        range: TimeRange,
    ) -> Result<Vec<Bucket>, sqlx::Error> {
        // julianday() turns both timestamps into fractional days; the
        // difference in seconds divided by the bucket width is the bucket.
        let mut buckets: Vec<Bucket> = sqlx::query_as(
            "SELECT CAST((julianday(checked_at) - julianday(?)) * 86400.0 / ? AS INTEGER) AS \"index\",
                    COUNT(*) AS total,
                    COUNT(*) - SUM(is_available) AS failed,
                    AVG(CASE WHEN is_available = 1 THEN response_time_ms END) AS avg_response_ms
             FROM monitoring_results
             WHERE website_id = ? AND checked_at >= ? AND checked_at <= ?
             GROUP BY 1
             ORDER BY 1",
        )
        .bind(&window.start)
        .bind(range.bucket_seconds())
        .bind(website_id)
        .bind(&window.start)
        .bind(&window.end)
        .fetch_all(pool)
        .await?;

        // A check stored exactly at the window end lands one past the last
        // bucket; fold it into the last one.
        let last = range.bucket_count() as i64 - 1;
        for bucket in &mut buckets {
            bucket.index = bucket.index.clamp(0, last);
        }
        buckets.dedup_by(|later, earlier| {
            if later.index != earlier.index {
                return false;
            }
            earlier.avg_response_ms = merge_avg(
                earlier.avg_response_ms,
                earlier.total - earlier.failed,
                later.avg_response_ms,
                later.total - later.failed,
            );
            earlier.total += later.total;
            earlier.failed += later.failed;
            true
        });
        Ok(buckets)
    }
}

/// Combines two averages weighted by their counts.
fn merge_avg(a: Option<f64>, a_count: i64, b: Option<f64>, b_count: i64) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => {
            Some((a * a_count as f64 + b * b_count as f64) / (a_count + b_count) as f64)
        }
        (a, b) => a.or(b),
    }
}

impl MonitoringResult {
    /// One page of results inside the window, newest first.
    pub async fn page_in_window(
        pool: &SqlitePool,
        website_id: i64,
        window: &Window,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<MonitoringResult>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id, website_id, checked_at, status_code, response_time_ms,
                    is_available, error_message
             FROM monitoring_results
             WHERE website_id = ? AND checked_at >= ? AND checked_at <= ?
             ORDER BY checked_at DESC, id DESC
             LIMIT ? OFFSET ?",
        )
        .bind(website_id)
        .bind(&window.start)
        .bind(&window.end)
        .bind(limit)
        .bind(offset)
        .fetch_all(pool)
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use crate::models::website::{Website, WebsiteInput};
    use std::path::PathBuf;

    async fn test_pool(name: &str) -> (SqlitePool, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("sitepulse-history-{}-{name}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&dir).await;
        let pool = db::connect(&dir.join("test.db")).await.unwrap();
        (pool, dir)
    }

    async fn add_site(pool: &SqlitePool, name: &str) -> i64 {
        Website::create(
            pool,
            &WebsiteInput {
                name: name.into(),
                url: format!("https://{name}.example.com/"),
                monitoring_interval: 60,
                enabled: true,
            },
        )
        .await
        .unwrap()
    }

    /// Stores a result `minutes_ago` minutes before now.
    async fn add_result(
        pool: &SqlitePool,
        website_id: i64,
        minutes_ago: i64,
        up: bool,
        ms: Option<i64>,
    ) {
        sqlx::query(
            "INSERT INTO monitoring_results
                 (website_id, checked_at, status_code, response_time_ms, is_available, error_message)
             VALUES (?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?), ?, ?, ?, ?)",
        )
        .bind(website_id)
        .bind(format!("-{minutes_ago} minutes"))
        .bind(if up { Some(200) } else { None })
        .bind(ms)
        .bind(up)
        .bind(if up { None } else { Some("Request timed out") })
        .execute(pool)
        .await
        .unwrap();
    }

    #[test]
    fn ranges_round_trip_and_reject_unknown() {
        for range in TimeRange::ALL {
            assert_eq!(TimeRange::parse(range.key()), Some(range));
        }
        assert_eq!(TimeRange::parse("1y"), None);
        assert_eq!(TimeRange::parse(""), None);
        assert_eq!(TimeRange::Last24Hours.bucket_count(), 96);
        assert_eq!(TimeRange::Last7Days.bucket_count(), 84);
        assert_eq!(TimeRange::Last30Days.bucket_count(), 120);
    }

    #[test]
    fn uptime_rounds_down_and_handles_no_data() {
        let stats = |total, successful| RangeStats {
            total,
            successful,
            failed: total - successful,
            avg_response_ms: None,
        };
        assert_eq!(stats(0, 0).uptime_percent(), None);
        assert_eq!(stats(0, 0).uptime_display(), "No data");
        assert_eq!(stats(4, 3).uptime_display(), "75.00%");
        assert_eq!(stats(3, 2).uptime_display(), "66.66%");
        assert_eq!(stats(100_000, 99_999).uptime_display(), "99.99%");
        assert_eq!(stats(5, 5).uptime_display(), "100.00%");
        assert_eq!(stats(5, 0).uptime_display(), "0.00%");
    }

    #[tokio::test]
    async fn stats_count_only_the_window_and_the_website() {
        let (pool, dir) = test_pool("stats").await;
        let a = add_site(&pool, "a").await;
        let b = add_site(&pool, "b").await;

        // Inside the last 24 hours: 3 up (100, 200, 300 ms), 1 down.
        add_result(&pool, a, 5, true, Some(100)).await;
        add_result(&pool, a, 60, true, Some(200)).await;
        add_result(&pool, a, 600, true, Some(300)).await;
        add_result(&pool, a, 30, false, Some(10_000)).await;
        // Two days ago: only in the 7- and 30-day windows.
        add_result(&pool, a, 2 * 24 * 60, false, None).await;
        // Another website, never counted for `a`.
        add_result(&pool, b, 5, false, None).await;

        let day = Window::ending_now(&pool, TimeRange::Last24Hours)
            .await
            .unwrap();
        let stats = RangeStats::for_website(&pool, a, &day).await.unwrap();
        assert_eq!((stats.total, stats.successful, stats.failed), (4, 3, 1));
        assert_eq!(stats.uptime_display(), "75.00%");
        // The 10 000 ms timeout is excluded from the average.
        assert_eq!(stats.avg_response_ms, Some(200.0));
        assert_eq!(stats.avg_response_display(), "200 ms");

        let week = Window::ending_now(&pool, TimeRange::Last7Days)
            .await
            .unwrap();
        let stats = RangeStats::for_website(&pool, a, &week).await.unwrap();
        assert_eq!((stats.total, stats.successful, stats.failed), (5, 3, 2));
        assert_eq!(stats.uptime_display(), "60.00%");

        pool.close().await;
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[tokio::test]
    async fn stats_without_checks_have_no_data() {
        let (pool, dir) = test_pool("empty").await;
        let a = add_site(&pool, "a").await;
        add_result(&pool, a, 3 * 24 * 60, true, Some(50)).await;

        let day = Window::ending_now(&pool, TimeRange::Last24Hours)
            .await
            .unwrap();
        let stats = RangeStats::for_website(&pool, a, &day).await.unwrap();
        assert_eq!(stats.total, 0);
        assert_eq!(stats.failed, 0);
        assert_eq!(stats.avg_response_ms, None);
        assert_eq!(stats.uptime_display(), "No data");
        assert_eq!(stats.avg_response_display(), "—");

        pool.close().await;
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[tokio::test]
    async fn buckets_group_checks_by_time() {
        let (pool, dir) = test_pool("buckets").await;
        let a = add_site(&pool, "a").await;
        // 24h range uses 15-minute buckets; the newest is index 95.
        add_result(&pool, a, 1, true, Some(100)).await;
        add_result(&pool, a, 2, true, Some(300)).await;
        add_result(&pool, a, 3, false, None).await;
        add_result(&pool, a, 23 * 60 + 55, true, Some(40)).await;

        let day = Window::ending_now(&pool, TimeRange::Last24Hours)
            .await
            .unwrap();
        let buckets = Bucket::for_website(&pool, a, &day, TimeRange::Last24Hours)
            .await
            .unwrap();
        assert_eq!(buckets.len(), 2, "{buckets:?}");
        assert_eq!(buckets[0].index, 0);
        assert_eq!(buckets[0].avg_response_ms, Some(40.0));
        let newest = &buckets[1];
        assert_eq!(newest.index, 95);
        assert_eq!((newest.total, newest.failed), (3, 1));
        assert_eq!(newest.avg_response_ms, Some(200.0));

        pool.close().await;
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[tokio::test]
    async fn pages_are_newest_first_within_the_window() {
        let (pool, dir) = test_pool("pages").await;
        let a = add_site(&pool, "a").await;
        for minutes in 1..=5 {
            add_result(&pool, a, minutes, true, Some(minutes)).await;
        }
        add_result(&pool, a, 2 * 24 * 60, true, Some(999)).await;

        let day = Window::ending_now(&pool, TimeRange::Last24Hours)
            .await
            .unwrap();
        let first = MonitoringResult::page_in_window(&pool, a, &day, 2, 0)
            .await
            .unwrap();
        let second = MonitoringResult::page_in_window(&pool, a, &day, 2, 2)
            .await
            .unwrap();
        let third = MonitoringResult::page_in_window(&pool, a, &day, 2, 4)
            .await
            .unwrap();
        let ms = |rows: &[MonitoringResult]| -> Vec<Option<i64>> {
            rows.iter().map(|r| r.response_time_ms).collect()
        };
        assert_eq!(ms(&first), [Some(1), Some(2)]);
        assert_eq!(ms(&second), [Some(3), Some(4)]);
        assert_eq!(ms(&third), [Some(5)]);

        pool.close().await;
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[test]
    fn merge_avg_weights_by_count() {
        assert_eq!(merge_avg(Some(100.0), 1, Some(400.0), 2), Some(300.0));
        assert_eq!(merge_avg(None, 0, Some(5.0), 1), Some(5.0));
        assert_eq!(merge_avg(None, 0, None, 0), None);
    }
}
