//! Results of website checks, and their database queries.

use sqlx::SqlitePool;

/// A row from the `monitoring_results` table.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MonitoringResult {
    pub id: i64,
    pub website_id: i64,
    /// UTC timestamp in ISO-8601 form, e.g. `2026-12-04T09:30:12.345Z`.
    pub checked_at: String,
    /// `None` when no HTTP response arrived (DNS, connection or TLS error, timeout).
    pub status_code: Option<i64>,
    pub response_time_ms: Option<i64>,
    pub is_available: bool,
    pub error_message: Option<String>,
}

/// A result together with the name of the website it belongs to, for the
/// dashboard's "recent checks" list.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct RecentCheck {
    pub website_name: String,
    /// `flatten` reads the remaining columns into a `MonitoringResult`.
    #[sqlx(flatten)]
    pub result: MonitoringResult,
}

impl RecentCheck {
    /// The newest results across all websites, newest first, at most `limit`.
    /// Uses the `checked_at DESC` index, so it reads only `limit` rows.
    pub async fn latest(pool: &SqlitePool, limit: i64) -> Result<Vec<RecentCheck>, sqlx::Error> {
        sqlx::query_as(
            "SELECT w.name AS website_name,
                    r.id, r.website_id, r.checked_at, r.status_code, r.response_time_ms,
                    r.is_available, r.error_message
             FROM monitoring_results r
             JOIN websites w ON w.id = r.website_id
             ORDER BY r.checked_at DESC, r.id DESC
             LIMIT ?",
        )
        .bind(limit)
        .fetch_all(pool)
        .await
    }
}

/// A check outcome to be stored. The database assigns `id` and `checked_at`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMonitoringResult {
    pub website_id: i64,
    pub status_code: Option<u16>,
    pub response_time_ms: Option<i64>,
    pub is_available: bool,
    pub error_message: Option<String>,
}

impl MonitoringResult {
    /// Stores a result and returns the saved row, or `None` if the website
    /// no longer exists (it was deleted while it was being checked).
    ///
    /// `checked_at` comes from SQLite's clock with millisecond precision, so
    /// every timestamp uses one format and one time zone (UTC), and text
    /// ordering matches time ordering. `RETURNING` hands back the stored row
    /// in the same statement. The `WHERE EXISTS` check and the insert are one
    /// statement, so a website deleted at the same moment can't slip between
    /// them.
    pub async fn insert(
        pool: &SqlitePool,
        result: &NewMonitoringResult,
    ) -> Result<Option<MonitoringResult>, sqlx::Error> {
        sqlx::query_as(
            "INSERT INTO monitoring_results
                 (website_id, checked_at, status_code, response_time_ms, is_available, error_message)
             SELECT ?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'), ?, ?, ?, ?
             WHERE EXISTS (SELECT 1 FROM websites WHERE id = ?)
             RETURNING id, website_id, checked_at, status_code, response_time_ms,
                       is_available, error_message",
        )
        .bind(result.website_id)
        .bind(result.status_code)
        .bind(result.response_time_ms)
        .bind(result.is_available)
        .bind(&result.error_message)
        .bind(result.website_id)
        .fetch_optional(pool)
        .await
    }

    /// The most recent result for one website, if it has been checked.
    pub async fn latest_for_website(
        pool: &SqlitePool,
        website_id: i64,
    ) -> Result<Option<MonitoringResult>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id, website_id, checked_at, status_code, response_time_ms,
                    is_available, error_message
             FROM monitoring_results
             WHERE website_id = ?
             ORDER BY checked_at DESC, id DESC
             LIMIT 1",
        )
        .bind(website_id)
        .fetch_optional(pool)
        .await
    }

    /// The most recent result for every website that has one.
    ///
    /// The correlated subquery finds each website's newest row through the
    /// `(website_id, checked_at DESC)` index, so it reads one index entry per
    /// website instead of scanning the whole history.
    pub async fn latest_per_website(
        pool: &SqlitePool,
    ) -> Result<Vec<MonitoringResult>, sqlx::Error> {
        sqlx::query_as(
            "SELECT r.id, r.website_id, r.checked_at, r.status_code, r.response_time_ms,
                    r.is_available, r.error_message
             FROM websites w
             JOIN monitoring_results r ON r.id = (
                 SELECT id FROM monitoring_results
                 WHERE website_id = w.id
                 ORDER BY checked_at DESC, id DESC
                 LIMIT 1
             )",
        )
        .fetch_all(pool)
        .await
    }

    /// The newest results for one website, newest first, at most `limit`.
    pub async fn recent_for_website(
        pool: &SqlitePool,
        website_id: i64,
        limit: i64,
    ) -> Result<Vec<MonitoringResult>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id, website_id, checked_at, status_code, response_time_ms,
                    is_available, error_message
             FROM monitoring_results
             WHERE website_id = ?
             ORDER BY checked_at DESC, id DESC
             LIMIT ?",
        )
        .bind(website_id)
        .bind(limit)
        .fetch_all(pool)
        .await
    }

    /// `checked_at` formatted for display, e.g. `2026-12-04 09:30:12 UTC`.
    pub fn checked_at_display(&self) -> String {
        // Stored as YYYY-MM-DDTHH:MM:SS.sssZ; keep date and whole seconds.
        match self.checked_at.get(..19) {
            Some(prefix) => format!("{} UTC", prefix.replacen('T', " ", 1)),
            None => self.checked_at.clone(),
        }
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
            std::env::temp_dir().join(format!("sitepulse-results-{}-{name}", std::process::id()));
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

    fn up(website_id: i64, ms: i64) -> NewMonitoringResult {
        NewMonitoringResult {
            website_id,
            status_code: Some(200),
            response_time_ms: Some(ms),
            is_available: true,
            error_message: None,
        }
    }

    #[tokio::test]
    async fn insert_returns_stored_row() {
        let (pool, dir) = test_pool("insert").await;
        let id = add_site(&pool, "a").await;

        let down = NewMonitoringResult {
            website_id: id,
            status_code: None,
            response_time_ms: Some(10_000),
            is_available: false,
            error_message: Some("Request timed out".into()),
        };
        let row = MonitoringResult::insert(&pool, &down)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.website_id, id);
        assert_eq!(row.status_code, None);
        assert!(!row.is_available);
        assert_eq!(row.error_message.as_deref(), Some("Request timed out"));
        // e.g. 2026-12-04T09:30:12.345Z
        assert_eq!(row.checked_at.len(), 24, "{}", row.checked_at);
        assert!(row.checked_at.ends_with('Z'));

        // A result for a website that no longer exists is discarded.
        let orphan = NewMonitoringResult {
            website_id: id + 1000,
            ..down
        };
        assert!(
            MonitoringResult::insert(&pool, &orphan)
                .await
                .unwrap()
                .is_none()
        );

        pool.close().await;
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[tokio::test]
    async fn latest_queries_return_newest_result() {
        let (pool, dir) = test_pool("latest").await;
        let a = add_site(&pool, "a").await;
        let b = add_site(&pool, "b").await;
        let _never_checked = add_site(&pool, "c").await;

        MonitoringResult::insert(&pool, &up(a, 100)).await.unwrap();
        MonitoringResult::insert(&pool, &up(a, 200)).await.unwrap();
        MonitoringResult::insert(&pool, &up(b, 300)).await.unwrap();

        let latest_a = MonitoringResult::latest_for_website(&pool, a)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(latest_a.response_time_ms, Some(200));

        let mut all = MonitoringResult::latest_per_website(&pool).await.unwrap();
        all.sort_by_key(|r| r.website_id);
        let summary: Vec<(i64, Option<i64>)> = all
            .iter()
            .map(|r| (r.website_id, r.response_time_ms))
            .collect();
        assert_eq!(summary, [(a, Some(200)), (b, Some(300))]);

        pool.close().await;
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[tokio::test]
    async fn recent_queries_are_newest_first_and_limited() {
        let (pool, dir) = test_pool("recent").await;
        let a = add_site(&pool, "alpha").await;
        let b = add_site(&pool, "beta").await;
        for ms in [1, 2, 3] {
            MonitoringResult::insert(&pool, &up(a, ms)).await.unwrap();
        }
        MonitoringResult::insert(&pool, &up(b, 4)).await.unwrap();

        let recent = RecentCheck::latest(&pool, 3).await.unwrap();
        let summary: Vec<(&str, Option<i64>)> = recent
            .iter()
            .map(|c| (c.website_name.as_str(), c.result.response_time_ms))
            .collect();
        assert_eq!(
            summary,
            [("beta", Some(4)), ("alpha", Some(3)), ("alpha", Some(2))]
        );

        let history = MonitoringResult::recent_for_website(&pool, a, 2)
            .await
            .unwrap();
        let times: Vec<Option<i64>> = history.iter().map(|r| r.response_time_ms).collect();
        assert_eq!(times, [Some(3), Some(2)]);

        pool.close().await;
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[test]
    fn checked_at_display_trims_fraction() {
        let row = MonitoringResult {
            id: 1,
            website_id: 1,
            checked_at: "2026-12-04T09:30:12.345Z".into(),
            status_code: Some(200),
            response_time_ms: Some(5),
            is_available: true,
            error_message: None,
        };
        assert_eq!(row.checked_at_display(), "2026-12-04 09:30:12 UTC");
    }
}
