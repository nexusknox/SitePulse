# SitePulse

SitePulse is a self-hosted website uptime monitor written in Rust. Add the
websites you care about and SitePulse checks them automatically on a
schedule, records each site's status and response time, and shows everything
on a live dashboard.

It is built with Axum, SQLx (SQLite) and Askama templates and runs as a
single binary with a local database file.

> **Status:** in development. Website management, automatic monitoring, the
> dashboard, per-website history with uptime statistics and response time
> charts, and a layout that works on desktop and mobile are in place. Login
> and other security hardening are planned. Until then, run SitePulse only on
> your own machine or a trusted network: anyone who can reach it can manage
> the monitored websites.

## Features

- **Website management** — add, edit, enable/disable and delete websites,
  each with its own check interval (30 seconds to 1 day).
- **Automatic checks** — a background scheduler checks every enabled website
  when it is due. Several checks run in parallel up to a configurable limit,
  and the same site is never checked twice at once.
- **Clear results** — each check records the HTTP status code, response time
  and, on failure, the reason (timeout, DNS failure, refused connection, TLS
  error, too many redirects or an error status).
- **Live dashboard** — every site shown as Operational, Down, Unknown (not
  checked yet) or Disabled, with totals, average response time and the most
  recent checks. The page refreshes itself every 15 seconds.
- **History and statistics** — each website's page shows, for the last 24
  hours, 7 days or 30 days: uptime percentage, successful and failed checks,
  average response time, a response time chart and the full list of checks
  (50 per page). The page also has a *Check now* button.
- **Works on any screen** — on desktop a sidebar holds the navigation; on
  phones it becomes a tab bar under the header, tables turn into compact
  cards, and charts scroll sideways so their labels stay readable. Plain CSS
  and server-rendered HTML, no front-end framework and no animations.
- **Accessible** — every status is shown as text as well as colour, keyboard
  focus is always visible, a *Skip to content* link is provided, form errors
  are announced with their field, and chart data is also available as a text
  list (useful on touch screens, where hover is not available).

A website counts as **up** when it answers with a status code from 200 to
399. Redirects are followed (up to 5).

## Requirements

- [Rust](https://rustup.rs/) stable (edition 2024, Rust 1.85 or newer)
- A C compiler for the bundled SQLite library
  (Visual Studio Build Tools on Windows, `build-essential` on Debian/Ubuntu)

## Quick start

```sh
cargo run --release
```

Open <http://127.0.0.1:3000>. The database is created and migrated
automatically in `data/sitepulse.db`. Run the command from the project root
so the `static/` folder (CSS and JavaScript) is found.

Stop the server with Ctrl+C; it stops the scheduler, lets running checks
finish briefly, and closes the database.

## Using SitePulse

1. **Add a website:** open *Websites* and choose *Add website*. Enter a name,
   a full URL starting with `http://` or `https://`, and how often to check
   it in seconds (default 300 = 5 minutes).
2. **Wait for the first check:** new websites show as *Unknown* and are
   checked within a few seconds. To check immediately, open the website and
   press *Check now*.
3. **Watch the dashboard:** the homepage lists sites that are down first,
   followed by unknown, operational and disabled ones, plus the latest
   checks across all sites.
4. **Review a website's history:** click a website's name to open its page.
   Choose *Last 24 hours*, *Last 7 days* or *Last 30 days* to change the
   range of the statistics, chart and check list. Hover a point on the chart
   to see the average response time for that period; red marks under the
   chart show periods with failed checks. On a phone or tablet, open *Show
   chart data* under the chart to read the same figures as a list.
5. **Pause monitoring:** use *Disable* on the Websites page. Disabled sites
   keep their history but are no longer checked.

## How the statistics are calculated

All figures on a website's page come from the checks stored for the
selected range (the last 24 hours, 7 days or 30 days, ending now). Nothing is
estimated.

- **Successful check:** the website answered with HTTP status 200–399.
  **Failed check:** anything else — an error status, timeout, DNS,
  connection or TLS failure.
- **Uptime %** = successful checks ÷ all checks × 100, rounded *down* to two
  decimals so a single failure never shows as 100%. Every check counts the
  same. Time when no checks ran (monitoring disabled or SitePulse stopped) is
  not counted as up or down. With no checks in the range, uptime shows
  "No data".
- **Average response time** uses successful checks only, because a failed
  check records the time limit or the time until the error, not a real
  response.
- **Chart:** checks are grouped into 15-minute (24 hours), 2-hour (7 days) or
  6-hour (30 days) periods. Each point is the average response time of that
  period's successful checks; a gap means there were no successful checks.
  The chart is drawn as SVG on the server, so it needs no JavaScript. Times
  are in UTC.

## Configuration

Settings are read from environment variables. All are optional.

| Variable                          | Default             | Purpose                                      |
|-----------------------------------|---------------------|----------------------------------------------|
| `SITEPULSE_BIND_ADDR`             | `127.0.0.1:3000`    | Address and port to listen on                |
| `SITEPULSE_DATABASE_PATH`         | `data/sitepulse.db` | SQLite database file                         |
| `SITEPULSE_STATIC_DIR`            | `static`            | Folder with CSS and JavaScript               |
| `SITEPULSE_REQUEST_TIMEOUT_SECS`  | `10`                | Time limit for each check (1–60)             |
| `SITEPULSE_MAX_CONCURRENT_CHECKS` | `5`                 | Checks allowed to run at the same time (1–50)|
| `RUST_LOG`                        | `sitepulse=info,tower_http=info` | Log level filter                |

Example (bash):

```sh
SITEPULSE_BIND_ADDR=127.0.0.1:8081 SITEPULSE_MAX_CONCURRENT_CHECKS=10 cargo run
```

PowerShell:

```powershell
$env:SITEPULSE_BIND_ADDR = "127.0.0.1:8081"
cargo run
```

## Pages

| URL                     | Description                           |
|-------------------------|---------------------------------------|
| `/`                     | Monitoring dashboard                  |
| `/websites`             | Manage websites                       |
| `/websites/new`         | Add a website                         |
| `/websites/{id}`        | One website's statistics, chart and history (`?range=24h`, `7d` or `30d`, `&page=N`) |
| `/websites/{id}/edit`   | Edit a website                        |

## Tests

```sh
cargo test
cargo clippy --all-targets -- -D warnings
```

Tests use temporary databases and local test servers. One test checks DNS
failure handling by looking up a name that cannot exist, so it depends on
your network's DNS behaving normally.

## Project layout

```text
migrations/   SQL migrations, embedded into the binary at build time
src/
  main.rs     startup: configuration, logging, database, scheduler, server
  config.rs   environment variable settings
  db.rs       SQLite connection pool and migrations
  models/     websites, monitoring results, history statistics, form validation, status
  services/   HTTP checks (monitor.rs) and the background scheduler
  handlers/   routes, request handlers and the SVG response time chart
templates/    Askama HTML templates
static/       one responsive stylesheet and two small scripts (auto-refresh,
              delete confirmation); every page also works without JavaScript
tests/        integration tests
```
