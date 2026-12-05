//! A website's current status, derived from its settings and latest check.

use crate::models::monitoring_result::MonitoringResult;
use crate::models::website::Website;

/// What the dashboard shows for a website right now.
///
/// The status is computed, not stored: it always follows from whether
/// monitoring is enabled and what the most recent check recorded, so it
/// can never drift out of sync with the data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SiteStatus {
    // Declaration order is the dashboard sort order: problems first.
    /// Enabled, and the latest check failed.
    Down,
    /// Enabled, but not checked yet.
    Unknown,
    /// Enabled, and the latest check succeeded.
    Operational,
    /// Monitoring is turned off. The last result (if any) may be stale,
    /// so it does not decide the status.
    Disabled,
}

impl SiteStatus {
    pub fn of(site: &Website, latest: Option<&MonitoringResult>) -> Self {
        if !site.enabled {
            return Self::Disabled;
        }
        match latest {
            None => Self::Unknown,
            Some(result) if result.is_available => Self::Operational,
            Some(_) => Self::Down,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Operational => "Operational",
            Self::Down => "Down",
            Self::Disabled => "Disabled",
            Self::Unknown => "Unknown",
        }
    }

    /// CSS modifier used by the `status-*` badge and dot classes.
    pub fn css(self) -> &'static str {
        match self {
            Self::Operational => "operational",
            Self::Down => "down",
            Self::Disabled => "disabled",
            Self::Unknown => "unknown",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(enabled: bool) -> Website {
        Website {
            id: 1,
            name: "Example".into(),
            url: "https://example.com/".into(),
            monitoring_interval: 60,
            enabled,
            created_at: "2026-12-01T00:00:00Z".into(),
        }
    }

    fn result(is_available: bool) -> MonitoringResult {
        MonitoringResult {
            id: 1,
            website_id: 1,
            checked_at: "2026-12-04T09:30:12.345Z".into(),
            status_code: Some(if is_available { 200 } else { 500 }),
            response_time_ms: Some(42),
            is_available,
            error_message: None,
        }
    }

    #[test]
    fn status_follows_settings_and_latest_check() {
        assert_eq!(SiteStatus::of(&site(true), None), SiteStatus::Unknown);
        assert_eq!(
            SiteStatus::of(&site(true), Some(&result(true))),
            SiteStatus::Operational
        );
        assert_eq!(
            SiteStatus::of(&site(true), Some(&result(false))),
            SiteStatus::Down
        );
        // Disabled wins over any stored result.
        assert_eq!(
            SiteStatus::of(&site(false), Some(&result(true))),
            SiteStatus::Disabled
        );
        assert_eq!(SiteStatus::of(&site(false), None), SiteStatus::Disabled);
    }

    #[test]
    fn problems_sort_first() {
        let mut all = [
            SiteStatus::Disabled,
            SiteStatus::Operational,
            SiteStatus::Unknown,
            SiteStatus::Down,
        ];
        all.sort();
        assert_eq!(
            all,
            [
                SiteStatus::Down,
                SiteStatus::Unknown,
                SiteStatus::Operational,
                SiteStatus::Disabled
            ]
        );
    }
}
