//! Error type returned by request handlers.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use crate::handlers::error_page;

/// Errors that can occur while handling a request.
///
/// `#[from]` (from `thiserror`) generates `From` impls, which is what lets
/// handlers use `?` on a `sqlx::Error` or `askama::Error` and have it
/// converted into an `AppError` automatically.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("not found")]
    NotFound,
    /// The request was malformed; the message is shown to the user.
    #[error("bad request: {0}")]
    BadRequest(&'static str),
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    #[error("template error: {0}")]
    Template(#[from] askama::Error),
}

/// Implementing `IntoResponse` lets handlers return `Result<_, AppError>`.
/// Internal details are logged server-side; the client only sees a
/// generic message.
impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        match self {
            AppError::NotFound => error_page(
                StatusCode::NOT_FOUND,
                "The page you are looking for does not exist.",
            ),
            AppError::BadRequest(message) => error_page(StatusCode::BAD_REQUEST, message),
            AppError::Database(_) | AppError::Template(_) => {
                tracing::error!(error = %self, "request failed");
                error_page(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Something went wrong. Please try again.",
                )
            }
        }
    }
}
