//! Website management pages: list, add, edit, enable/disable, delete.

use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use serde::Deserialize;

use crate::AppState;
use crate::error::AppError;
use crate::models::website::Website;
use crate::models::website_form::{FormErrors, MAX_INTERVAL_SECS, MIN_INTERVAL_SECS, WebsiteForm};

#[derive(Template)]
#[template(path = "websites.html")]
struct WebsitesTemplate {
    title: &'static str,
    websites: Vec<Website>,
    message: Option<&'static str>,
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

/// Query string for the list page; `msg` is set after a redirect.
#[derive(Deserialize)]
pub struct ListQuery {
    msg: Option<String>,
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
        _ => None,
    }
}

pub async fn list(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> Result<Html<String>, AppError> {
    let page = WebsitesTemplate {
        title: "Websites",
        websites: Website::list(&state.pool).await?,
        message: flash_message(query.msg.as_deref()),
    };
    Ok(Html(page.render()?))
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
    match form.validate() {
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
    match form.validate() {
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
