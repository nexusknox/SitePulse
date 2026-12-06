//! SitePulse: a lightweight website monitoring application.

pub mod auth;
pub mod config;
pub mod db;
pub mod error;
pub mod handlers;
pub mod models;
pub mod services;

use std::sync::Arc;

use sqlx::SqlitePool;

use crate::auth::AdminCredentials;

use crate::services::monitor::Checker;
use crate::services::scheduler::InFlight;

/// Shared state handed to every request handler.
///
/// Axum clones the state for each request, so it must be cheap to clone.
/// `SqlitePool` is internally reference-counted (an `Arc`), so cloning it
/// copies a pointer rather than opening new connections. The [`Checker`]
/// wraps a `reqwest::Client`, which works the same way, so every request
/// shares one HTTP connection pool.
#[derive(Clone)]
pub struct AppState {
    pub pool: SqlitePool,
    /// HTTP client used for website checks.
    pub http: Checker,
    /// Websites currently being checked, shared with the scheduler so a
    /// manual "Check now" never overlaps a scheduled check.
    pub in_flight: InFlight,
    /// Login required for every page (see [`auth`]). Behind an `Arc` so
    /// cloning the state doesn't copy the strings.
    pub admin: Arc<AdminCredentials>,
}
