//! Application configuration loaded from environment variables.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use crate::auth::AdminCredentials;

const DEFAULT_BIND_ADDR: &str = "127.0.0.1:3000";
const DEFAULT_DATABASE_PATH: &str = "data/sitepulse.db";
const DEFAULT_STATIC_DIR: &str = "static";
const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 10;
const MAX_REQUEST_TIMEOUT_SECS: u64 = 60;
const DEFAULT_MAX_CONCURRENT_CHECKS: usize = 5;
const MAX_CONCURRENT_CHECKS_LIMIT: usize = 50;
const DEFAULT_ADMIN_USER: &str = "admin";
const MIN_ADMIN_PASSWORD_CHARS: usize = 8;

/// `Debug` is safe to log: [`AdminCredentials`] redacts the password.
#[derive(Debug, Clone)]
pub struct Config {
    /// Address the HTTP server listens on (`SITEPULSE_BIND_ADDR`).
    pub bind_addr: SocketAddr,
    /// Path to the SQLite database file (`SITEPULSE_DATABASE_PATH`).
    pub database_path: PathBuf,
    /// Directory containing static assets such as CSS (`SITEPULSE_STATIC_DIR`).
    pub static_dir: PathBuf,
    /// Maximum time a single website check may take
    /// (`SITEPULSE_REQUEST_TIMEOUT_SECS`, 1-60 seconds).
    pub request_timeout: Duration,
    /// Maximum number of website checks the scheduler runs at the same time
    /// (`SITEPULSE_MAX_CONCURRENT_CHECKS`, 1-50).
    pub max_concurrent_checks: usize,
    /// Whether websites on private and local networks may be monitored
    /// (`SITEPULSE_ALLOW_PRIVATE_TARGETS`, default `false`). Keep it off
    /// unless SitePulse is meant to watch internal services and everyone
    /// who can add websites is trusted with access to that network.
    pub allow_private_targets: bool,
    /// Login for the admin interface (`SITEPULSE_ADMIN_USER`, default
    /// `admin`, and `SITEPULSE_ADMIN_PASSWORD`, required).
    pub admin: AdminCredentials,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error(
        "SITEPULSE_BIND_ADDR {value:?} is not a valid socket address (expected e.g. 127.0.0.1:3000)"
    )]
    InvalidBindAddr { value: String },
    #[error(
        "SITEPULSE_REQUEST_TIMEOUT_SECS {value:?} must be a whole number of seconds from 1 to 60"
    )]
    InvalidRequestTimeout { value: String },
    #[error("SITEPULSE_MAX_CONCURRENT_CHECKS {value:?} must be a whole number from 1 to 50")]
    InvalidMaxConcurrentChecks { value: String },
    #[error("SITEPULSE_ALLOW_PRIVATE_TARGETS {value:?} must be true or false")]
    InvalidAllowPrivateTargets { value: String },
    #[error(
        "SITEPULSE_ADMIN_PASSWORD is required: set it to a password of at least 8 characters for the admin interface"
    )]
    MissingAdminPassword,
    #[error("SITEPULSE_ADMIN_PASSWORD must be at least 8 characters long")]
    WeakAdminPassword,
    #[error("SITEPULSE_ADMIN_USER must not contain a colon (:)")]
    InvalidAdminUser,
}

impl Config {
    /// Reads configuration from the process environment, falling back to defaults.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Builds a config from any key/value lookup.
    ///
    /// Taking a closure instead of reading `std::env` directly lets tests pass
    /// in fake values without modifying the real process environment (which
    /// is `unsafe` in Rust 2024 because other threads may be reading it).
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let get = |key: &str, default: &str| {
            lookup(key)
                .map(|v| v.trim().to_owned())
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| default.to_owned())
        };

        let bind_value = get("SITEPULSE_BIND_ADDR", DEFAULT_BIND_ADDR);
        let bind_addr = bind_value
            .parse()
            .map_err(|_| ConfigError::InvalidBindAddr { value: bind_value })?;

        let timeout_value = get(
            "SITEPULSE_REQUEST_TIMEOUT_SECS",
            &DEFAULT_REQUEST_TIMEOUT_SECS.to_string(),
        );
        let request_timeout = timeout_value
            .parse::<u64>()
            .ok()
            .filter(|secs| (1..=MAX_REQUEST_TIMEOUT_SECS).contains(secs))
            .map(Duration::from_secs)
            .ok_or(ConfigError::InvalidRequestTimeout {
                value: timeout_value,
            })?;

        let concurrency_value = get(
            "SITEPULSE_MAX_CONCURRENT_CHECKS",
            &DEFAULT_MAX_CONCURRENT_CHECKS.to_string(),
        );
        let max_concurrent_checks = concurrency_value
            .parse::<usize>()
            .ok()
            .filter(|n| (1..=MAX_CONCURRENT_CHECKS_LIMIT).contains(n))
            .ok_or(ConfigError::InvalidMaxConcurrentChecks {
                value: concurrency_value,
            })?;

        let private_value = get("SITEPULSE_ALLOW_PRIVATE_TARGETS", "false");
        let allow_private_targets = match private_value.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => true,
            "false" | "0" | "no" => false,
            _ => {
                return Err(ConfigError::InvalidAllowPrivateTargets {
                    value: private_value,
                });
            }
        };

        let username = get("SITEPULSE_ADMIN_USER", DEFAULT_ADMIN_USER);
        if username.contains(':') {
            return Err(ConfigError::InvalidAdminUser);
        }
        // The password is used exactly as given (not trimmed): leading or
        // trailing spaces may be intentional.
        let password = lookup("SITEPULSE_ADMIN_PASSWORD").unwrap_or_default();
        if password.trim().is_empty() {
            return Err(ConfigError::MissingAdminPassword);
        }
        if password.chars().count() < MIN_ADMIN_PASSWORD_CHARS {
            return Err(ConfigError::WeakAdminPassword);
        }

        Ok(Self {
            admin: AdminCredentials::new(username, password),
            bind_addr,
            request_timeout,
            max_concurrent_checks,
            allow_private_targets,
            database_path: get("SITEPULSE_DATABASE_PATH", DEFAULT_DATABASE_PATH).into(),
            static_dir: get("SITEPULSE_STATIC_DIR", DEFAULT_STATIC_DIR).into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// Builds a config from `pairs`, adding a valid admin password unless
    /// the test sets one itself.
    fn config_from(pairs: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let mut map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        map.entry("SITEPULSE_ADMIN_PASSWORD".into())
            .or_insert_with(|| "test-password".into());
        Config::from_lookup(|key| map.get(key).cloned())
    }

    #[test]
    fn uses_defaults_when_unset() {
        let cfg = config_from(&[]).unwrap();
        assert_eq!(cfg.bind_addr.to_string(), DEFAULT_BIND_ADDR);
        assert_eq!(cfg.database_path, PathBuf::from(DEFAULT_DATABASE_PATH));
        assert_eq!(cfg.static_dir, PathBuf::from(DEFAULT_STATIC_DIR));
        assert_eq!(cfg.request_timeout, Duration::from_secs(10));
        assert_eq!(cfg.max_concurrent_checks, DEFAULT_MAX_CONCURRENT_CHECKS);
    }

    #[test]
    fn reads_max_concurrent_checks() {
        let cfg = config_from(&[("SITEPULSE_MAX_CONCURRENT_CHECKS", "12")]).unwrap();
        assert_eq!(cfg.max_concurrent_checks, 12);
    }

    #[test]
    fn rejects_out_of_range_max_concurrent_checks() {
        for bad in ["0", "51", "-1", "many"] {
            let err = config_from(&[("SITEPULSE_MAX_CONCURRENT_CHECKS", bad)]).unwrap_err();
            assert!(
                matches!(err, ConfigError::InvalidMaxConcurrentChecks { .. }),
                "{bad}"
            );
        }
    }

    #[test]
    fn reads_request_timeout() {
        let cfg = config_from(&[("SITEPULSE_REQUEST_TIMEOUT_SECS", "25")]).unwrap();
        assert_eq!(cfg.request_timeout, Duration::from_secs(25));
    }

    #[test]
    fn rejects_out_of_range_request_timeout() {
        for bad in ["0", "61", "-5", "1.5", "ten"] {
            let err = config_from(&[("SITEPULSE_REQUEST_TIMEOUT_SECS", bad)]).unwrap_err();
            assert!(
                matches!(err, ConfigError::InvalidRequestTimeout { .. }),
                "{bad}"
            );
        }
    }

    #[test]
    fn blank_values_fall_back_to_defaults() {
        let cfg = config_from(&[("SITEPULSE_DATABASE_PATH", "   ")]).unwrap();
        assert_eq!(cfg.database_path, PathBuf::from(DEFAULT_DATABASE_PATH));
    }

    #[test]
    fn reads_values_from_lookup() {
        let cfg = config_from(&[
            ("SITEPULSE_BIND_ADDR", "0.0.0.0:8080"),
            ("SITEPULSE_DATABASE_PATH", "/var/lib/sitepulse/db.sqlite"),
            ("SITEPULSE_STATIC_DIR", "/srv/static"),
        ])
        .unwrap();
        assert_eq!(cfg.bind_addr.to_string(), "0.0.0.0:8080");
        assert_eq!(
            cfg.database_path,
            PathBuf::from("/var/lib/sitepulse/db.sqlite")
        );
        assert_eq!(cfg.static_dir, PathBuf::from("/srv/static"));
    }

    #[test]
    fn private_targets_are_blocked_unless_enabled() {
        assert!(!config_from(&[]).unwrap().allow_private_targets);
        for (value, expected) in [("true", true), ("YES", true), ("1", true), ("false", false)] {
            let cfg = config_from(&[("SITEPULSE_ALLOW_PRIVATE_TARGETS", value)]).unwrap();
            assert_eq!(cfg.allow_private_targets, expected, "{value}");
        }
        let err = config_from(&[("SITEPULSE_ALLOW_PRIVATE_TARGETS", "maybe")]).unwrap_err();
        assert!(matches!(
            err,
            ConfigError::InvalidAllowPrivateTargets { .. }
        ));
    }

    #[test]
    fn admin_password_is_required_and_checked() {
        let missing = Config::from_lookup(|_| None).unwrap_err();
        assert!(matches!(missing, ConfigError::MissingAdminPassword));
        let blank = config_from(&[("SITEPULSE_ADMIN_PASSWORD", "   ")]).unwrap_err();
        assert!(matches!(blank, ConfigError::MissingAdminPassword));
        let short = config_from(&[("SITEPULSE_ADMIN_PASSWORD", "1234567")]).unwrap_err();
        assert!(matches!(short, ConfigError::WeakAdminPassword));
        let colon = config_from(&[("SITEPULSE_ADMIN_USER", "a:b")]).unwrap_err();
        assert!(matches!(colon, ConfigError::InvalidAdminUser));

        let cfg = config_from(&[
            ("SITEPULSE_ADMIN_USER", "ops"),
            ("SITEPULSE_ADMIN_PASSWORD", " spaced password "),
        ])
        .unwrap();
        assert_eq!(cfg.admin.username(), "ops");
        let debug = format!("{cfg:?}");
        assert!(!debug.contains("spaced password"), "{debug}");
    }

    #[test]
    fn rejects_invalid_bind_addr() {
        let err = config_from(&[("SITEPULSE_BIND_ADDR", "3000")]).unwrap_err();
        assert!(matches!(err, ConfigError::InvalidBindAddr { .. }));
    }
}
