//! SQLite connection pool setup and schema migrations.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sqlx::SqlitePool;
use sqlx::migrate::MigrateError;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("failed to create database directory {path:?}: {source}")]
    CreateDir {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("failed to open database: {0}")]
    Connect(#[from] sqlx::Error),
    #[error("failed to run database migrations: {0}")]
    Migrate(#[from] MigrateError),
}

/// Opens (creating if necessary) the SQLite database at `path`, then applies
/// any pending migrations from the `migrations/` directory.
pub async fn connect(path: &Path) -> Result<SqlitePool, DbError> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        // tokio::fs runs the blocking filesystem call on a background thread
        // so it never stalls the async runtime.
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(|source| DbError::CreateDir {
                path: dir.to_path_buf(),
                source,
            })?;
    }

    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .foreign_keys(true)
        // WAL lets readers proceed while a write is in progress.
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5));

    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(options)
        .await?;

    migrate(&pool).await?;
    Ok(pool)
}

/// Applies pending migrations. `sqlx::migrate!` embeds the SQL files into
/// the binary at compile time, so deployments don't need the folder.
pub async fn migrate(pool: &SqlitePool) -> Result<(), MigrateError> {
    sqlx::migrate!("./migrations").run(pool).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A unique database path inside the OS temp directory.
    fn temp_db_path(name: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!("sitepulse-test-{}-{name}", std::process::id()))
            .join("test.db")
    }

    async fn cleanup(path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = tokio::fs::remove_dir_all(dir).await;
        }
    }

    #[tokio::test]
    async fn creates_database_and_tables() {
        let path = temp_db_path("create");
        let pool = connect(&path).await.unwrap();
        assert!(path.exists());

        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN ('websites', 'monitoring_results') ORDER BY name",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(tables, ["monitoring_results", "websites"]);

        let fk: i64 = sqlx::query_scalar("PRAGMA foreign_keys")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(fk, 1);

        pool.close().await;
        cleanup(&path).await;
    }

    #[tokio::test]
    async fn reconnecting_is_idempotent() {
        let path = temp_db_path("reopen");
        connect(&path).await.unwrap().close().await;
        connect(&path).await.unwrap().close().await;
        cleanup(&path).await;
    }

    #[tokio::test]
    async fn results_require_existing_website() {
        let path = temp_db_path("fk");
        let pool = connect(&path).await.unwrap();

        let orphan = sqlx::query(
            "INSERT INTO monitoring_results (website_id, checked_at, is_available) VALUES (?, ?, ?)",
        )
        .bind(999_i64)
        .bind("2026-01-01T00:00:00Z")
        .bind(false)
        .execute(&pool)
        .await;
        assert!(
            orphan.is_err(),
            "foreign key should reject unknown website_id"
        );

        pool.close().await;
        cleanup(&path).await;
    }
}
