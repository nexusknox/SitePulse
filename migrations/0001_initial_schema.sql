-- Websites registered for monitoring.
CREATE TABLE websites (
    id                  INTEGER PRIMARY KEY,
    name                TEXT    NOT NULL,
    url                 TEXT    NOT NULL,
    -- Seconds between checks.
    monitoring_interval INTEGER NOT NULL CHECK (monitoring_interval > 0),
    enabled             INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    created_at          TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ', 'now'))
);

-- One row per check of a website.
CREATE TABLE monitoring_results (
    id               INTEGER PRIMARY KEY,
    website_id       INTEGER NOT NULL REFERENCES websites (id) ON DELETE CASCADE,
    checked_at       TEXT    NOT NULL,
    -- NULL when no HTTP response was received (DNS, connection, TLS errors, timeouts).
    status_code      INTEGER,
    response_time_ms INTEGER,
    is_available     INTEGER NOT NULL CHECK (is_available IN (0, 1)),
    error_message    TEXT
);

-- History for one website, newest first (detail pages, latest status).
CREATE INDEX idx_monitoring_results_website_checked
    ON monitoring_results (website_id, checked_at DESC);

-- Recent activity across all websites.
CREATE INDEX idx_monitoring_results_checked_at
    ON monitoring_results (checked_at DESC);
