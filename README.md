# SitePulse

SitePulse is a self-hosted website uptime monitor written in Rust. Add the
websites you care about and SitePulse checks them automatically on a
schedule, records each site's status and response time, and shows everything
on a live dashboard.

It is built with Axum, SQLx (SQLite) and Askama templates and runs as a
single binary with a local database file.

> **Status:** in development. Website management, automatic monitoring and
> the dashboard work today. History charts, uptime statistics, login and
> other security hardening are planned. Until then, run SitePulse only on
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
- **Website pages** — recent results for one site and a *Check now* button.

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
4. **Pause monitoring:** use *Disable* on the Websites page. Disabled sites
   keep their history but are no longer checked.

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
| `/websites/{id}`        | One website's details and recent checks |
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
  models/     websites, monitoring results, form validation, status
  services/   HTTP checks (monitor.rs) and the background scheduler
  handlers/   routes and request handlers
templates/    Askama HTML templates
static/       CSS and JavaScript
tests/        integration tests
```
