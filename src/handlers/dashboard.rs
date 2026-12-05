//! Homepage: the monitoring dashboard.

use std::collections::HashMap;

use askama::Template;
use axum::extract::State;
use axum::response::Html;

use crate::AppState;
use crate::error::AppError;
use crate::models::monitoring_result::{MonitoringResult, RecentCheck};
use crate::models::status::SiteStatus;
use crate::models::website::Website;

/// How many results the "Recent checks" panel shows.
const RECENT_CHECKS: i64 = 15;

/// `#[derive(Template)]` makes Askama compile `templates/dashboard.html`
/// into Rust code at build time, so typos in field names are compile errors.
#[derive(Template)]
#[template(path = "dashboard.html")]
struct DashboardTemplate {
    title: &'static str,
    summary: Summary,
    sites: Vec<SiteRow>,
    recent: Vec<RecentCheck>,
}

/// One website with its computed status and latest check.
pub(crate) struct SiteRow {
    pub site: Website,
    pub status: SiteStatus,
    pub latest: Option<MonitoringResult>,
}

/// The counters at the top of the dashboard.
#[derive(Debug, Default, PartialEq, Eq)]
struct Summary {
    total: usize,
    operational: usize,
    down: usize,
    disabled: usize,
    unknown: usize,
    /// Mean of the latest response times of operational websites.
    avg_response_ms: Option<i64>,
}

impl Summary {
    fn from_rows(rows: &[SiteRow]) -> Self {
        let mut summary = Summary {
            total: rows.len(),
            ..Default::default()
        };
        let mut times = Vec::new();
        for row in rows {
            match row.status {
                SiteStatus::Operational => {
                    summary.operational += 1;
                    if let Some(ms) = row.latest.as_ref().and_then(|r| r.response_time_ms) {
                        times.push(ms);
                    }
                }
                SiteStatus::Down => summary.down += 1,
                SiteStatus::Disabled => summary.disabled += 1,
                SiteStatus::Unknown => summary.unknown += 1,
            }
        }
        if !times.is_empty() {
            summary.avg_response_ms = Some(times.iter().sum::<i64>() / times.len() as i64);
        }
        summary
    }
}

pub async fn index(State(state): State<AppState>) -> Result<Html<String>, AppError> {
    let websites = Website::list(&state.pool).await?;
    let mut latest: HashMap<i64, MonitoringResult> =
        MonitoringResult::latest_per_website(&state.pool)
            .await?
            .into_iter()
            .map(|r| (r.website_id, r))
            .collect();

    let mut sites: Vec<SiteRow> = websites
        .into_iter()
        .map(|site| {
            let latest = latest.remove(&site.id);
            SiteRow {
                status: SiteStatus::of(&site, latest.as_ref()),
                site,
                latest,
            }
        })
        .collect();
    // Problems first; the sort is stable, so names stay alphabetical
    // within each status.
    sites.sort_by_key(|row| row.status);

    let page = DashboardTemplate {
        title: "Dashboard",
        summary: Summary::from_rows(&sites),
        recent: RecentCheck::latest(&state.pool, RECENT_CHECKS).await?,
        sites,
    };
    Ok(Html(page.render()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(enabled: bool, check: Option<(bool, i64)>) -> SiteRow {
        let site = Website {
            id: 1,
            name: "x".into(),
            url: "https://x.example/".into(),
            monitoring_interval: 60,
            enabled,
            created_at: String::new(),
        };
        let latest = check.map(|(up, ms)| MonitoringResult {
            id: 1,
            website_id: 1,
            checked_at: String::new(),
            status_code: Some(200),
            response_time_ms: Some(ms),
            is_available: up,
            error_message: None,
        });
        SiteRow {
            status: SiteStatus::of(&site, latest.as_ref()),
            site,
            latest,
        }
    }

    #[test]
    fn summary_counts_each_status() {
        let rows = [
            row(true, Some((true, 100))),
            row(true, Some((true, 301))),
            row(true, Some((false, 5000))),
            row(true, None),
            row(false, Some((true, 1))),
        ];
        assert_eq!(
            Summary::from_rows(&rows),
            Summary {
                total: 5,
                operational: 2,
                down: 1,
                disabled: 1,
                unknown: 1,
                // Down and disabled sites don't skew the average.
                avg_response_ms: Some(200),
            }
        );
        assert_eq!(Summary::from_rows(&[]), Summary::default());
    }
}
