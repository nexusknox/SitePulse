//! SitePulse: a lightweight website monitoring application.

pub mod config;
pub mod db;
pub mod error;
pub mod handlers;
pub mod models;

use sqlx::SqlitePool;

/// Shared state handed to every request handler.
///
/// Axum clones the state for each request, so it must be cheap to clone.
/// `SqlitePool` is internally reference-counted (an `Arc`), so cloning it
/// copies a pointer rather than opening new connections.
#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
}
