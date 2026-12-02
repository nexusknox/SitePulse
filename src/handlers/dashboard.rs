//! Homepage (placeholder dashboard).

use askama::Template;
use axum::extract::State;
use axum::response::Html;

use crate::AppState;
use crate::error::AppError;

/// `#[derive(Template)]` makes Askama compile `templates/dashboard.html`
/// into Rust code at build time, so typos in field names are compile errors.
#[derive(Template)]
#[template(path = "dashboard.html")]
struct DashboardTemplate {
    title: &'static str,
    website_count: i64,
}

pub async fn index(State(state): State<AppState>) -> Result<Html<String>, AppError> {
    let website_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM websites")
        .fetch_one(&state.pool)
        .await?;

    let page = DashboardTemplate {
        title: "Dashboard",
        website_count,
    };
    Ok(Html(page.render()?))
}
