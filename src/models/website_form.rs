//! Parsing and validation of the add/edit website form.

use serde::Deserialize;
use url::Url;

use super::website::{Website, WebsiteInput};

pub const MAX_NAME_CHARS: usize = 100;
pub const MAX_URL_LEN: usize = 2048;
/// Allowed monitoring interval range, in seconds (30 seconds to 1 day).
pub const MIN_INTERVAL_SECS: i64 = 30;
pub const MAX_INTERVAL_SECS: i64 = 86_400;
pub const DEFAULT_INTERVAL_SECS: i64 = 300;

/// Raw form input, kept as strings so invalid values can be shown back to
/// the user unchanged.
///
/// `#[serde(default)]` fills any missing field with its `Default` value. That
/// matters for the checkbox: browsers omit unchecked boxes entirely.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct WebsiteForm {
    pub name: String,
    pub url: String,
    pub monitoring_interval: String,
    pub enabled: Option<String>,
}

/// Per-field validation messages. `None` means the field is valid.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FormErrors {
    pub name: Option<&'static str>,
    pub url: Option<&'static str>,
    pub monitoring_interval: Option<&'static str>,
}

impl FormErrors {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl WebsiteForm {
    /// Initial values for the "add website" form.
    pub fn blank() -> Self {
        Self {
            monitoring_interval: DEFAULT_INTERVAL_SECS.to_string(),
            enabled: Some("on".into()),
            ..Self::default()
        }
    }

    /// Prefills the form from an existing website for editing.
    pub fn from_website(site: &Website) -> Self {
        Self {
            name: site.name.clone(),
            url: site.url.clone(),
            monitoring_interval: site.monitoring_interval.to_string(),
            enabled: site.enabled.then(|| "on".into()),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.is_some()
    }

    /// Validates every field, returning cleaned input or all errors at once.
    pub fn validate(&self) -> Result<WebsiteInput, FormErrors> {
        let mut errors = FormErrors::default();

        let name = self.name.trim();
        if name.is_empty() {
            errors.name = Some("Name is required.");
        } else if name.chars().count() > MAX_NAME_CHARS {
            errors.name = Some("Name must be at most 100 characters.");
        }

        let url = validate_url(&self.url).map_err(|msg| errors.url = Some(msg));
        let interval = validate_interval(&self.monitoring_interval)
            .map_err(|msg| errors.monitoring_interval = Some(msg));

        match (url, interval) {
            (Ok(url), Ok(monitoring_interval)) if errors.is_empty() => Ok(WebsiteInput {
                name: name.to_owned(),
                url,
                monitoring_interval,
                enabled: self.is_enabled(),
            }),
            _ => Err(errors),
        }
    }
}

/// Checks that `raw` is an absolute http(s) URL and returns it normalized
/// (lowercase scheme and host, fragment removed).
///
/// Blocking private and internal addresses is intentionally left to the
/// security phase, where it must be enforced on resolved IPs at check time.
pub fn validate_url(raw: &str) -> Result<String, &'static str> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("URL is required.");
    }
    if raw.len() > MAX_URL_LEN {
        return Err("URL is too long.");
    }

    let mut url = Url::parse(raw).map_err(|_| "Enter a full URL, such as https://example.com.")?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("URL must start with http:// or https://.");
    }
    if url.host_str().is_none_or(str::is_empty) {
        return Err("URL must include a host name.");
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("URL must not contain a username or password.");
    }

    url.set_fragment(None);
    Ok(url.into())
}

fn validate_interval(raw: &str) -> Result<i64, &'static str> {
    let secs: i64 = raw
        .trim()
        .parse()
        .map_err(|_| "Interval must be a whole number of seconds.")?;
    if !(MIN_INTERVAL_SECS..=MAX_INTERVAL_SECS).contains(&secs) {
        return Err("Interval must be between 30 and 86400 seconds.");
    }
    Ok(secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(name: &str, url: &str, interval: &str, enabled: bool) -> WebsiteForm {
        WebsiteForm {
            name: name.into(),
            url: url.into(),
            monitoring_interval: interval.into(),
            enabled: enabled.then(|| "on".into()),
        }
    }

    #[test]
    fn accepts_and_normalizes_valid_urls() {
        let cases = [
            ("https://example.com", "https://example.com/"),
            ("  HTTP://Example.COM/status  ", "http://example.com/status"),
            (
                "https://example.com/a?b=1#section",
                "https://example.com/a?b=1",
            ),
            (
                "https://example.com:8443/health",
                "https://example.com:8443/health",
            ),
            ("http://93.184.216.34/", "http://93.184.216.34/"),
        ];
        for (input, expected) in cases {
            assert_eq!(
                validate_url(input).as_deref(),
                Ok(expected),
                "input: {input}"
            );
        }
    }

    #[test]
    fn rejects_invalid_urls() {
        let long = format!("https://example.com/{}", "a".repeat(MAX_URL_LEN));
        let cases = [
            "",
            "   ",
            "example.com",
            "ftp://example.com/",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "mailto:admin@example.com",
            "https://",
            "https://user:pass@example.com/",
            "https://user@example.com/",
            "http://exa mple.com/",
            long.as_str(),
        ];
        for input in cases {
            assert!(validate_url(input).is_err(), "should reject: {input:?}");
        }
    }

    #[test]
    fn valid_form_produces_input() {
        let input = form("  My Site ", "https://example.com", " 60 ", false)
            .validate()
            .unwrap();
        assert_eq!(
            input,
            WebsiteInput {
                name: "My Site".into(),
                url: "https://example.com/".into(),
                monitoring_interval: 60,
                enabled: false,
            }
        );
    }

    #[test]
    fn reports_every_invalid_field() {
        let errors = form("", "not a url", "5", true).validate().unwrap_err();
        assert!(errors.name.is_some());
        assert!(errors.url.is_some());
        assert!(errors.monitoring_interval.is_some());
    }

    #[test]
    fn interval_bounds() {
        assert_eq!(validate_interval("30"), Ok(30));
        assert_eq!(validate_interval("86400"), Ok(86_400));
        for bad in ["29", "86401", "0", "-60", "1.5", "abc", ""] {
            assert!(validate_interval(bad).is_err(), "should reject: {bad:?}");
        }
    }

    #[test]
    fn name_length_limit_counts_characters() {
        let ok = "é".repeat(MAX_NAME_CHARS);
        assert!(form(&ok, "https://a.test", "60", true).validate().is_ok());
        let too_long = "é".repeat(MAX_NAME_CHARS + 1);
        let errors = form(&too_long, "https://a.test", "60", true)
            .validate()
            .unwrap_err();
        assert!(errors.name.is_some());
    }

    #[test]
    fn missing_checkbox_means_disabled() {
        let parsed: WebsiteForm =
            parse_query("name=A&url=https%3A%2F%2Fa.test&monitoring_interval=60");
        assert!(!parsed.is_enabled());
    }

    /// Parses a query string the same way axum's `Form` extractor does.
    fn parse_query(s: &str) -> WebsiteForm {
        let uri: axum::http::Uri = format!("/?{s}").parse().unwrap();
        axum::extract::Query::<WebsiteForm>::try_from_uri(&uri)
            .unwrap()
            .0
    }
}
