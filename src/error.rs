//! Error type returned by request handlers.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

/// Errors that can occur while handling a request.
///
/// `#[from]` (from `thiserror`) generates `From` impls, which is what lets
/// handlers use `?` on a `sqlx::Error` or `askama::Error` and have it
/// converted into an `AppError` automatically.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("template error: {0}")]
    Template(#[from] askama::Error),
}

/// Implementing `IntoResponse` lets handlers return `Result<_, AppError>`.
/// Details are logged server-side; the client only sees a generic message.
impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        tracing::error!(error = %self, "request failed");
        (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
    }
}
