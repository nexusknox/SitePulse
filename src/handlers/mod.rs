//! HTTP routing and request handlers.

mod chart;
mod dashboard;
mod websites;

use std::path::Path;
use std::sync::Arc;

use askama::Template;
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use axum::middleware;
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use tower_http::services::ServeDir;
use tower_http::trace::{DefaultMakeSpan, DefaultOnResponse, TraceLayer};
use tracing::Level;

use crate::AppState;
use crate::auth;

/// Largest request body accepted. The website form is a few hundred bytes;
/// the limit stops oversized bodies from being buffered in memory.
pub const MAX_BODY_BYTES: usize = 16 * 1024;

/// Builds the application router.
///
/// Every page requires the admin login and refuses cross-site form
/// submissions. `route_layer` applies those checks only to the routes
/// defined above it, so `/static` (CSS and JavaScript) stays public and
/// unknown paths get a plain 404.
pub fn router(state: AppState, static_dir: &Path) -> Router {
    let admin = Arc::clone(&state.admin);
    Router::new()
        .route("/", get(dashboard::index))
        .route("/websites", get(websites::list).post(websites::create))
        .route("/websites/new", get(websites::new_form))
        .route("/websites/{id}", get(websites::show).post(websites::update))
        .route("/websites/{id}/edit", get(websites::edit_form))
        .route("/websites/{id}/toggle", post(websites::toggle))
        .route("/websites/{id}/check", post(websites::check_now))
        .route("/websites/{id}/delete", post(websites::delete))
        .route_layer(middleware::from_fn_with_state(admin, auth::require_admin))
        .route_layer(middleware::from_fn(auth::reject_cross_site))
        .nest_service("/static", ServeDir::new(static_dir))
        .fallback(not_found)
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn(auth::security_headers))
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(DefaultMakeSpan::new().level(Level::INFO))
                .on_response(DefaultOnResponse::new().level(Level::INFO)),
        )
        .with_state(state)
}

#[derive(Template)]
#[template(path = "error.html")]
struct ErrorTemplate<'a> {
    title: &'a str,
    status: u16,
    message: &'a str,
}

/// Renders the HTML error page, falling back to plain text if the
/// template itself fails.
pub(crate) fn error_page(status: StatusCode, message: &str) -> Response {
    let page = ErrorTemplate {
        title: status.canonical_reason().unwrap_or("Error"),
        status: status.as_u16(),
        message,
    };
    match page.render() {
        Ok(html) => (status, Html(html)).into_response(),
        Err(err) => {
            tracing::error!(%err, "failed to render error page");
            (status, message.to_owned()).into_response()
        }
    }
}

async fn not_found() -> Response {
    error_page(
        StatusCode::NOT_FOUND,
        "The page you are looking for does not exist.",
    )
}
