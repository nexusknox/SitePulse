//! Websites registered for monitoring, and their database queries.

use sqlx::SqlitePool;

/// A row from the `websites` table.
///
/// `FromRow` generates code that maps result columns to fields by name,
/// so `query_as::<_, Website>` can build this struct directly.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Website {
    pub id: i64,
    pub name: String,
    pub url: String,
    /// Seconds between checks.
    pub monitoring_interval: i64,
    pub enabled: bool,
    pub created_at: String,
}

impl Website {
    /// Human-friendly interval, e.g. "30s", "5 min", "2 h", "1 day".
    pub fn interval_label(&self) -> String {
        let secs = self.monitoring_interval;
        match secs {
            86_400 => "1 day".to_owned(),
            s if s % 3600 == 0 => format!("{} h", s / 3600),
            s if s % 60 == 0 => format!("{} min", s / 60),
            s => format!("{s}s"),
        }
    }
}

/// Validated fields used to create or update a website.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebsiteInput {
    pub name: String,
    pub url: String,
    pub monitoring_interval: i64,
    pub enabled: bool,
}

// SQLx 0.9 only accepts `&'static str` queries, so SQL can't be built from
// runtime strings by accident (a common source of SQL injection). Values are
// always passed separately with `.bind()`.
impl Website {
    /// All websites, ordered by name.
    pub async fn list(pool: &SqlitePool) -> Result<Vec<Website>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id, name, url, monitoring_interval, enabled, created_at
             FROM websites ORDER BY name COLLATE NOCASE, id",
        )
        .fetch_all(pool)
        .await
    }

    /// The website with `id`, or `None` if it doesn't exist.
    pub async fn find(pool: &SqlitePool, id: i64) -> Result<Option<Website>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id, name, url, monitoring_interval, enabled, created_at
             FROM websites WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(pool)
        .await
    }

    /// Enabled websites that are due for a check: those with no result
    /// recorded within their monitoring interval (including websites that
    /// have never been checked).
    ///
    /// The cutoff is computed by SQLite in the same format as `checked_at`,
    /// so the comparison is a plain text comparison that can use the
    /// `(website_id, checked_at)` index. A manual "Check now" also counts
    /// as a check, so it pushes the next scheduled check back.
    pub async fn due_for_check(pool: &SqlitePool) -> Result<Vec<Website>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id, name, url, monitoring_interval, enabled, created_at
             FROM websites w
             WHERE enabled = 1
               AND NOT EXISTS (
                   SELECT 1 FROM monitoring_results r
                   WHERE r.website_id = w.id
                     AND r.checked_at > strftime('%Y-%m-%dT%H:%M:%fZ', 'now',
                                                 '-' || w.monitoring_interval || ' seconds')
               )
             ORDER BY id",
        )
        .fetch_all(pool)
        .await
    }

    /// The website with `id`, if it is enabled and still due for a check.
    ///
    /// The scheduler calls this right before checking a website. Between
    /// listing due websites and starting the check, the website may have
    /// been checked (e.g. by "Check now"), edited, disabled or deleted;
    /// re-reading it here means the check always uses current settings and
    /// a website is never checked twice for the same interval.
    pub async fn find_due(pool: &SqlitePool, id: i64) -> Result<Option<Website>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id, name, url, monitoring_interval, enabled, created_at
             FROM websites w
             WHERE id = ?
               AND enabled = 1
               AND NOT EXISTS (
                   SELECT 1 FROM monitoring_results r
                   WHERE r.website_id = w.id
                     AND r.checked_at > strftime('%Y-%m-%dT%H:%M:%fZ', 'now',
                                                 '-' || w.monitoring_interval || ' seconds')
               )",
        )
        .bind(id)
        .fetch_optional(pool)
        .await
    }

    /// Inserts a website and returns its new ID.
    pub async fn create(pool: &SqlitePool, input: &WebsiteInput) -> Result<i64, sqlx::Error> {
        let result = sqlx::query(
            "INSERT INTO websites (name, url, monitoring_interval, enabled) VALUES (?, ?, ?, ?)",
        )
        .bind(&input.name)
        .bind(&input.url)
        .bind(input.monitoring_interval)
        .bind(input.enabled)
        .execute(pool)
        .await?;
        Ok(result.last_insert_rowid())
    }

    /// Updates a website. Returns `false` if no website has that ID.
    pub async fn update(
        pool: &SqlitePool,
        id: i64,
        input: &WebsiteInput,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query(
            "UPDATE websites SET name = ?, url = ?, monitoring_interval = ?, enabled = ? WHERE id = ?",
        )
        .bind(&input.name)
        .bind(&input.url)
        .bind(input.monitoring_interval)
        .bind(input.enabled)
        .bind(id)
        .execute(pool)
        .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Turns monitoring on or off. Returns `false` if no website has that ID.
    pub async fn set_enabled(
        pool: &SqlitePool,
        id: i64,
        enabled: bool,
    ) -> Result<bool, sqlx::Error> {
        let result = sqlx::query("UPDATE websites SET enabled = ? WHERE id = ?")
            .bind(enabled)
            .bind(id)
            .execute(pool)
            .await?;
        Ok(result.rows_affected() == 1)
    }

    /// Deletes a website and (via `ON DELETE CASCADE`) its monitoring results.
    /// Returns `false` if no website has that ID.
    pub async fn delete(pool: &SqlitePool, id: i64) -> Result<bool, sqlx::Error> {
        let result = sqlx::query("DELETE FROM websites WHERE id = ?")
            .bind(id)
            .execute(pool)
            .await?;
        Ok(result.rows_affected() == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use std::path::PathBuf;

    async fn test_pool(name: &str) -> (SqlitePool, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("sitepulse-model-{}-{name}", std::process::id()));
        let pool = db::connect(&dir.join("test.db")).await.unwrap();
        (pool, dir)
    }

    fn input(name: &str) -> WebsiteInput {
        WebsiteInput {
            name: name.to_owned(),
            url: format!("https://{}.example.com/", name.to_lowercase()),
            monitoring_interval: 300,
            enabled: true,
        }
    }

    #[tokio::test]
    async fn create_find_update_delete() {
        let (pool, dir) = test_pool("crud").await;

        let id = Website::create(&pool, &input("Alpha")).await.unwrap();
        let site = Website::find(&pool, id).await.unwrap().unwrap();
        assert_eq!(site.name, "Alpha");
        assert_eq!(site.monitoring_interval, 300);
        assert!(site.enabled);
        assert!(!site.created_at.is_empty());

        let changed = WebsiteInput {
            name: "Beta".into(),
            monitoring_interval: 60,
            enabled: false,
            ..input("Alpha")
        };
        assert!(Website::update(&pool, id, &changed).await.unwrap());
        let site = Website::find(&pool, id).await.unwrap().unwrap();
        assert_eq!(
            (site.name.as_str(), site.monitoring_interval, site.enabled),
            ("Beta", 60, false)
        );

        assert!(Website::set_enabled(&pool, id, true).await.unwrap());
        assert!(Website::find(&pool, id).await.unwrap().unwrap().enabled);

        assert!(Website::delete(&pool, id).await.unwrap());
        assert!(Website::find(&pool, id).await.unwrap().is_none());

        pool.close().await;
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[test]
    fn interval_label_uses_largest_whole_unit() {
        let label = |secs| {
            Website {
                id: 1,
                name: String::new(),
                url: String::new(),
                monitoring_interval: secs,
                enabled: true,
                created_at: String::new(),
            }
            .interval_label()
        };
        assert_eq!(label(45), "45s");
        assert_eq!(label(60), "1 min");
        assert_eq!(label(90), "90s");
        assert_eq!(label(300), "5 min");
        assert_eq!(label(7200), "2 h");
        assert_eq!(label(86_400), "1 day");
    }

    #[tokio::test]
    async fn list_is_sorted_by_name() {
        let (pool, dir) = test_pool("list").await;
        for name in ["charlie", "Alpha", "bravo"] {
            Website::create(&pool, &input(name)).await.unwrap();
        }
        let names: Vec<String> = Website::list(&pool)
            .await
            .unwrap()
            .into_iter()
            .map(|w| w.name)
            .collect();
        assert_eq!(names, ["Alpha", "bravo", "charlie"]);

        pool.close().await;
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[tokio::test]
    async fn due_for_check_respects_interval_and_enabled() {
        let (pool, dir) = test_pool("due").await;
        let never = Website::create(&pool, &input("Never")).await.unwrap();
        let fresh = Website::create(&pool, &input("Fresh")).await.unwrap();
        let stale = Website::create(&pool, &input("Stale")).await.unwrap();
        let off = Website::create(&pool, &input("Off")).await.unwrap();
        Website::set_enabled(&pool, off, false).await.unwrap();

        // `fresh` was checked 10 seconds ago, `stale` 10 minutes ago; both
        // use a 300-second interval.
        for (id, age) in [(fresh, "-10 seconds"), (stale, "-600 seconds")] {
            sqlx::query(
                "INSERT INTO monitoring_results (website_id, checked_at, is_available)
                 VALUES (?, strftime('%Y-%m-%dT%H:%M:%fZ', 'now', ?), 1)",
            )
            .bind(id)
            .bind(age)
            .execute(&pool)
            .await
            .unwrap();
        }

        let due: Vec<i64> = Website::due_for_check(&pool)
            .await
            .unwrap()
            .into_iter()
            .map(|w| w.id)
            .collect();
        assert_eq!(due, [never, stale]);

        pool.close().await;
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[tokio::test]
    async fn missing_website_reports_false() {
        let (pool, dir) = test_pool("missing").await;
        assert!(Website::find(&pool, 42).await.unwrap().is_none());
        assert!(!Website::update(&pool, 42, &input("X")).await.unwrap());
        assert!(!Website::set_enabled(&pool, 42, false).await.unwrap());
        assert!(!Website::delete(&pool, 42).await.unwrap());

        pool.close().await;
        let _ = tokio::fs::remove_dir_all(dir).await;
    }
}
