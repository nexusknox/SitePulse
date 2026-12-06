//! Website management pages: list, add, edit, enable/disable, delete.

use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use serde::Deserialize;
use std::collections::HashMap;

use crate::AppState;
use crate::error::AppError;
use crate::handlers::chart::ResponseChart;
use crate::models::history::{Bucket, RangeStats, TimeRange, Window};
use crate::models::monitoring_result::MonitoringResult;
use crate::models::status::SiteStatus;
use crate::models::website::Website;
use crate::models::website_form::{FormErrors, MAX_INTERVAL_SECS, MIN_INTERVAL_SECS, WebsiteForm};
use crate::services::monitor;

#[derive(Template)]
#[template(path = "websites.html")]
struct WebsitesTemplate {
    title: &'static str,
    rows: Vec<WebsiteRow>,
    flash: Option<Flash>,
}

/// One website on the list page with its most recent check, if any.
struct WebsiteRow {
    site: Website,
    last_check: Option<MonitoringResult>,
}

/// A confirmation banner. `is_error` selects the warning style.
struct Flash {
    text: String,
    is_error: bool,
}

impl Flash {
    fn info(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
        }
    }
}

/// How many checks one page of a website's history lists.
const HISTORY_PAGE_SIZE: i64 = 50;

#[derive(Template)]
#[template(path = "website.html")]
struct WebsiteTemplate {
    title: String,
    site: Website,
    status: SiteStatus,
    latest: Option<MonitoringResult>,
    flash: Option<Flash>,
    range: TimeRange,
    ranges: [TimeRange; 3],
    stats: RangeStats,
    chart: ResponseChart,
    history: Vec<MonitoringResult>,
    pager: Pager,
}

/// Position within a paginated history.
struct Pager {
    page: i64,
    pages: i64,
    /// 1-based numbers of the first and last check shown.
    first: i64,
    last: i64,
    total: i64,
}

impl Pager {
    /// The number of pages needed for `total` checks (at least one).
    fn page_count(total: i64) -> i64 {
        ((total + HISTORY_PAGE_SIZE - 1) / HISTORY_PAGE_SIZE).max(1)
    }

    /// `page` must be between 1 and [`Pager::page_count`], which keeps the
    /// offset arithmetic below far from overflowing.
    fn new(page: i64, total: i64) -> Self {
        let pages = Self::page_count(total);
        debug_assert!((1..=pages).contains(&page));
        let first = (page - 1) * HISTORY_PAGE_SIZE + 1;
        Self {
            page,
            pages,
            first,
            last: (first + HISTORY_PAGE_SIZE - 1).min(total),
            total,
        }
    }

    fn has_newer(&self) -> bool {
        self.page > 1
    }

    fn has_older(&self) -> bool {
        self.page < self.pages
    }
}

#[derive(Template)]
#[template(path = "website_form.html")]
struct WebsiteFormTemplate<'a> {
    title: &'static str,
    action: String,
    form: &'a WebsiteForm,
    errors: &'a FormErrors,
    min_interval: i64,
    max_interval: i64,
}

/// Query string for the list page, set by redirects after an action.
///
/// `checked` holds a website ID after "Check now". Fields are strings so a
/// malformed value is ignored instead of failing the whole request.
#[derive(Deserialize)]
pub struct ListQuery {
    msg: Option<String>,
    checked: Option<String>,
}

/// Maps a `?msg=` code to its confirmation text. Only known codes are
/// shown, so the page never echoes arbitrary user input.
fn flash_message(code: Option<&str>) -> Option<&'static str> {
    match code? {
        "created" => Some("Website added."),
        "updated" => Some("Website updated."),
        "deleted" => Some("Website deleted."),
        "enabled" => Some("Monitoring enabled."),
        "disabled" => Some("Monitoring disabled."),
        "check_running" => Some("A check for this website is already running."),
        "check_disabled" => {
            Some("Monitoring is disabled for this website. Enable it to run checks.")
        }
        _ => None,
    }
}

/// Builds the "Check now" summary from the stored result rather than from
/// the query string, so the banner always reflects what was saved.
fn check_summary(site: &Website, result: &MonitoringResult) -> Flash {
    let ms = result
        .response_time_ms
        .map(|ms| format!(" in {ms} ms"))
        .unwrap_or_default();
    if result.is_available {
        let code = result
            .status_code
            .map(|c| format!("HTTP {c}"))
            .unwrap_or_default();
        Flash::info(format!("{}: up, {code}{ms}.", site.name))
    } else {
        let reason = result.error_message.as_deref().unwrap_or("unavailable");
        Flash {
            text: format!("{}: down. {reason}", site.name),
            is_error: true,
        }
    }
}

pub async fn list(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> Result<Html<String>, AppError> {
    let websites = Website::list(&state.pool).await?;
    let mut latest: HashMap<i64, MonitoringResult> =
        MonitoringResult::latest_per_website(&state.pool)
            .await?
            .into_iter()
            .map(|r| (r.website_id, r))
            .collect();

    let mut flash = flash_message(query.msg.as_deref()).map(Flash::info);
    let checked_id = query
        .checked
        .as_deref()
        .and_then(|id| id.parse::<i64>().ok());
    if let Some(id) = checked_id {
        let site = websites.iter().find(|s| s.id == id);
        if let (Some(site), Some(result)) = (site, latest.get(&id)) {
            flash = Some(check_summary(site, result));
        }
    }

    let rows = websites
        .into_iter()
        .map(|site| WebsiteRow {
            // `remove` moves each result out of the map instead of cloning it.
            last_check: latest.remove(&site.id),
            site,
        })
        .collect();

    let page = WebsitesTemplate {
        title: "Websites",
        rows,
        flash,
    };
    Ok(Html(page.render()?))
}

/// Query string for the detail page: `msg` as on the list page, and
/// `checked` (any value) after a "Check now" started from this page.
#[derive(Deserialize)]
pub struct DetailQuery {
    msg: Option<String>,
    checked: Option<String>,
    range: Option<String>,
    page: Option<String>,
}

/// Details for one website: settings, current status, statistics and a
/// response time chart for the selected range, and paginated history.
pub async fn show(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<DetailQuery>,
) -> Result<Html<String>, AppError> {
    let id = parse_id(&id)?;
    let range = match query.range.as_deref() {
        None | Some("") => TimeRange::Last24Hours,
        Some(value) => TimeRange::parse(value).ok_or(AppError::BadRequest(
            "Unknown time range. Choose 24h, 7d or 30d.",
        ))?,
    };
    let page = match query.page.as_deref() {
        None | Some("") => 1,
        Some(value) => {
            value
                .parse::<i64>()
                .ok()
                .filter(|page| *page >= 1)
                .ok_or(AppError::BadRequest(
                    "Page must be a whole number from 1 upwards.",
                ))?
        }
    };
    let site = Website::find(&state.pool, id)
        .await?
        .ok_or(AppError::NotFound)?;

    // The current status always uses the newest check, whatever the range.
    let latest = MonitoringResult::latest_for_website(&state.pool, id).await?;
    let window = Window::ending_now(&state.pool, range).await?;
    let stats = RangeStats::for_website(&state.pool, id, &window).await?;
    // Checked before any offset is computed: a huge page number such as
    // i64::MAX would otherwise overflow when multiplied by the page size.
    if page > Pager::page_count(stats.total) {
        return Err(AppError::NotFound);
    }
    let pager = Pager::new(page, stats.total);
    let history = MonitoringResult::page_in_window(
        &state.pool,
        id,
        &window,
        HISTORY_PAGE_SIZE,
        (page - 1) * HISTORY_PAGE_SIZE,
    )
    .await?;
    let buckets = Bucket::for_website(&state.pool, id, &window, range).await?;
    let chart = ResponseChart::build(&buckets, &window, range);

    let mut flash = flash_message(query.msg.as_deref()).map(Flash::info);
    if query.checked.is_some()
        && let Some(result) = &latest
    {
        flash = Some(check_summary(&site, result));
    }

    let page = WebsiteTemplate {
        title: site.name.clone(),
        status: SiteStatus::of(&site, latest.as_ref()),
        site,
        latest,
        flash,
        range,
        ranges: TimeRange::ALL,
        stats,
        chart,
        history,
        pager,
    };
    Ok(Html(page.render()?))
}

/// Where "Check now" was pressed, so the redirect returns there.
#[derive(Deserialize)]
pub struct CheckQuery {
    from: Option<String>,
}

/// Runs a check immediately and stores the result. Disabled websites are
/// not checked, and a website the scheduler is already checking is not
/// checked twice at the same time.
pub async fn check_now(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<CheckQuery>,
) -> Result<Response, AppError> {
    let id = parse_id(&id)?;
    let site = Website::find(&state.pool, id)
        .await?
        .ok_or(AppError::NotFound)?;
    // Only the known value is honoured, so the redirect target is always
    // one of our own pages (no open redirect).
    let from_detail = query.from.as_deref() == Some("detail");
    let back = |msg: &str| {
        let target = if from_detail {
            format!("/websites/{id}?msg={msg}")
        } else {
            format!("/websites?msg={msg}")
        };
        Redirect::to(&target).into_response()
    };
    if !site.enabled {
        return Ok(back("check_disabled"));
    }
    let Some(_guard) = state.in_flight.try_claim(id) else {
        return Ok(back("check_running"));
    };
    // `None` means the website was deleted while it was being checked.
    monitor::check_website(&state.pool, &state.http, &site)
        .await?
        .ok_or(AppError::NotFound)?;
    let target = if from_detail {
        format!("/websites/{id}?checked=1")
    } else {
        format!("/websites?checked={id}")
    };
    Ok(Redirect::to(&target).into_response())
}

pub async fn new_form() -> Result<Response, AppError> {
    render_form(
        StatusCode::OK,
        None,
        &WebsiteForm::blank(),
        &FormErrors::default(),
    )
}

/// `Form<WebsiteForm>` deserializes the urlencoded request body with serde.
pub async fn create(
    State(state): State<AppState>,
    Form(form): Form<WebsiteForm>,
) -> Result<Response, AppError> {
    match form.validate(state.http.allows_private_targets()) {
        Ok(input) => {
            Website::create(&state.pool, &input).await?;
            Ok(Redirect::to("/websites?msg=created").into_response())
        }
        Err(errors) => render_form(StatusCode::UNPROCESSABLE_ENTITY, None, &form, &errors),
    }
}

pub async fn edit_form(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    let id = parse_id(&id)?;
    // `ok_or` turns `Option<Website>` into a `Result`, so a missing row
    // becomes `AppError::NotFound` and `?` returns the 404 page.
    let site = Website::find(&state.pool, id)
        .await?
        .ok_or(AppError::NotFound)?;
    render_form(
        StatusCode::OK,
        Some(id),
        &WebsiteForm::from_website(&site),
        &FormErrors::default(),
    )
}

pub async fn update(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<WebsiteForm>,
) -> Result<Response, AppError> {
    let id = parse_id(&id)?;
    match form.validate(state.http.allows_private_targets()) {
        Ok(input) => {
            if !Website::update(&state.pool, id, &input).await? {
                return Err(AppError::NotFound);
            }
            Ok(Redirect::to("/websites?msg=updated").into_response())
        }
        Err(errors) => {
            Website::find(&state.pool, id)
                .await?
                .ok_or(AppError::NotFound)?;
            render_form(StatusCode::UNPROCESSABLE_ENTITY, Some(id), &form, &errors)
        }
    }
}

#[derive(Deserialize)]
pub struct ToggleForm {
    enabled: String,
}

/// Sets monitoring on or off. The form sends the desired state rather than
/// "flip it", so submitting twice (e.g. a double click) is harmless.
pub async fn toggle(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Form(form): Form<ToggleForm>,
) -> Result<Response, AppError> {
    let id = parse_id(&id)?;
    let enabled = form.enabled == "true";
    if !Website::set_enabled(&state.pool, id, enabled).await? {
        return Err(AppError::NotFound);
    }
    let target = if enabled {
        "/websites?msg=enabled"
    } else {
        "/websites?msg=disabled"
    };
    Ok(Redirect::to(target).into_response())
}

pub async fn delete(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Response, AppError> {
    let id = parse_id(&id)?;
    if !Website::delete(&state.pool, id).await? {
        return Err(AppError::NotFound);
    }
    Ok(Redirect::to("/websites?msg=deleted").into_response())
}

/// Parses an `{id}` path segment. Anything that isn't a positive integer
/// can't match a website, so it is a 404 rather than a 400.
fn parse_id(raw: &str) -> Result<i64, AppError> {
    raw.parse()
        .ok()
        .filter(|id| *id > 0)
        .ok_or(AppError::NotFound)
}

/// Renders the add form (`id == None`) or the edit form for `id`.
fn render_form(
    status: StatusCode,
    id: Option<i64>,
    form: &WebsiteForm,
    errors: &FormErrors,
) -> Result<Response, AppError> {
    let (title, action) = match id {
        None => ("Add website", "/websites".to_owned()),
        Some(id) => ("Edit website", format!("/websites/{id}")),
    };
    let page = WebsiteFormTemplate {
        title,
        action,
        form,
        errors,
        min_interval: MIN_INTERVAL_SECS,
        max_interval: MAX_INTERVAL_SECS,
    };
    Ok((status, Html(page.render()?)).into_response())
}
