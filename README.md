# SitePulse

SitePulse is a self-hosted website uptime monitor written in Rust. Add the
websites you care about and SitePulse checks them automatically on a
schedule, records each site's status and response time, and shows everything
on a live dashboard.

It is built with Axum, SQLx (SQLite) and Askama templates and runs as a
single binary with a local database file.

> **Status:** feature-complete for its first version. Website management,
> automatic monitoring, the dashboard, per-website history with uptime
> statistics and charts, a responsive layout, an admin login and protection
> against server-side request forgery are in place.

## Screenshots

The screenshots use fictional websites and generated monitoring data.

**Dashboard** — every website's current status, totals and recent checks:

![SitePulse dashboard with totals for monitored, operational and down websites, the average response time, a website status table and recent activity](docs/screenshots/dashboard.png)

**Website history** — uptime, check counts, average response time and a
response-time chart for the selected period, with failed checks marked in red:

![SitePulse website page for "Customer portal" showing 98.90% uptime over 7 days, successful and failed check counts, and a response-time chart with red failure marks](docs/screenshots/website-history.png)

**Mobile** — on narrow screens the sidebar becomes a tab bar and tables turn
into cards:

![SitePulse dashboard on a phone-sized screen with a tab bar, two-column summary numbers and websites shown as cards](docs/screenshots/mobile-dashboard.png)

**Add website** — name, URL and check interval:

![SitePulse add website form with name, URL, check interval and monitoring enabled fields](docs/screenshots/add-website.png)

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
- **Secure by default** — every page requires the admin login, forms can't
  be submitted from other websites, and checks refuse to reach private,
  local or otherwise restricted network addresses (see
  [Security](#security)).
- **Accessible** — every status is shown as text as well as colour, keyboard
  focus is always visible, a *Skip to content* link is provided, form errors
  are announced with their field, and chart data is also available as a text
  list (useful on touch screens, where hover is not available).

A website counts as **up** when it answers with a status code from 200 to
399. Redirects are followed (up to 5).

## Installing Rust

SitePulse needs a stable Rust toolchain with edition 2024 support (Rust
1.85 or newer). Install it with [rustup](https://rustup.rs/):

- **Linux / macOS:**

  ```sh
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
  ```

- **Windows:** download and run `rustup-init.exe` from
  <https://rustup.rs/>. It offers to install the Visual Studio C++ Build
  Tools, which are needed.

Check the installation with `rustc --version` and `cargo --version`. Update
later with `rustup update`.

## Dependencies

Besides Rust, building needs a C compiler, because SQLite is compiled into
the binary:

- Debian/Ubuntu: `sudo apt install build-essential pkg-config`
- Fedora: `sudo dnf install gcc`
- Windows: Visual Studio C++ Build Tools (installed by rustup)
- macOS: `xcode-select --install`

No separate SQLite installation, OpenSSL or other system library is needed:
TLS uses rustls. Rust libraries are downloaded by Cargo on the first build:

| Crate | Used for |
|-------|----------|
| `axum`, `tokio` | web server and async runtime |
| `sqlx` (SQLite) | database access and migrations |
| `askama` | HTML templates, compiled into the binary |
| `reqwest` (rustls) | website checks over HTTP and HTTPS |
| `tower-http`, `tracing`, `tracing-subscriber` | static files, request logging |
| `serde`, `url`, `thiserror` | forms, URL parsing, error types |
| `base64`, `subtle` | decoding and constant-time checking of the admin login |

## Running locally

SitePulse refuses to start without an admin password:

```sh
export SITEPULSE_ADMIN_PASSWORD='choose-a-long-password'
cargo run --release
```

PowerShell:

```powershell
$env:SITEPULSE_ADMIN_PASSWORD = "choose-a-long-password"
cargo run --release
```

Open <http://127.0.0.1:3000> and sign in with username `admin` and your
password when the browser asks. Run the command from the project root so the
`static/` folder (CSS and JavaScript) is found.

Stop the server with Ctrl+C (or SIGTERM). It stops accepting requests, stops
the scheduler, lets running checks finish (up to the check time limit plus a
few seconds), then closes the database.

By default SitePulse only monitors public internet addresses, so
`http://localhost:...` and other local URLs are rejected. To monitor
services on your own machine or network, see
`SITEPULSE_ALLOW_PRIVATE_TARGETS` below.

## Database initialization

Nothing needs to be set up by hand. On startup SitePulse creates the
database file (default `data/sitepulse.db`, including the `data/` folder)
and applies any pending migrations from `migrations/`. The migrations are
embedded into the binary at build time, so a deployed binary doesn't need
the `migrations/` folder.

The database uses SQLite's WAL mode, so you will also see
`sitepulse.db-wal` and `sitepulse.db-shm` next to it while the server runs.
To back it up safely while SitePulse is running, use SQLite's backup
command, for example `sqlite3 data/sitepulse.db ".backup backup.db"`.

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

Settings are read from environment variables. Only the admin password is
required. Invalid values stop startup with a message naming the setting.

| Variable                          | Default             | Purpose                                      |
|-----------------------------------|---------------------|----------------------------------------------|
| `SITEPULSE_ADMIN_PASSWORD`        | *(required)*        | Admin password, at least 8 characters        |
| `SITEPULSE_ADMIN_USER`            | `admin`             | Admin username (must not contain `:`)        |
| `SITEPULSE_BIND_ADDR`             | `127.0.0.1:3000`    | Address and port to listen on                |
| `SITEPULSE_DATABASE_PATH`         | `data/sitepulse.db` | SQLite database file                         |
| `SITEPULSE_STATIC_DIR`            | `static`            | Folder with CSS and JavaScript               |
| `SITEPULSE_REQUEST_TIMEOUT_SECS`  | `10`                | Time limit for each check (1–60)             |
| `SITEPULSE_MAX_CONCURRENT_CHECKS` | `5`                 | Checks allowed to run at the same time (1–50)|
| `SITEPULSE_ALLOW_PRIVATE_TARGETS` | `false`             | Allow monitoring private and local addresses (`true`/`false`) |
| `RUST_LOG`                        | `sitepulse=info,tower_http=info` | Log level filter                |

Example (bash):

```sh
SITEPULSE_ADMIN_PASSWORD='choose-a-long-password' \
SITEPULSE_BIND_ADDR=127.0.0.1:8081 SITEPULSE_MAX_CONCURRENT_CHECKS=10 cargo run
```

PowerShell:

```powershell
$env:SITEPULSE_ADMIN_PASSWORD = "choose-a-long-password"
$env:SITEPULSE_BIND_ADDR = "127.0.0.1:8081"
cargo run
```

`SITEPULSE_ALLOW_PRIVATE_TARGETS=true` turns off the network restrictions
described under [Security](#security), so SitePulse can watch internal
services such as `http://10.0.0.5/health`. Only enable it when everyone who
knows the admin password may also reach your internal network; a warning is
logged at startup while it is on.

## Pages

| URL                     | Description                           |
|-------------------------|---------------------------------------|
| `/`                     | Monitoring dashboard                  |
| `/websites`             | Manage websites                       |
| `/websites/new`         | Add a website                         |
| `/websites/{id}`        | One website's statistics, chart and history (`?range=24h`, `7d` or `30d`, `&page=N`) |
| `/websites/{id}/edit`   | Edit a website                        |

## Security

- **Admin login:** every page needs the admin username and password (HTTP
  Basic authentication; the browser shows its own login prompt). The
  password is compared in constant time and never logged. Failed logins are
  logged as warnings. Only `/static` (CSS and JavaScript) is public.
- **Forms can't be submitted from other sites:** POST requests that the
  browser marks as cross-site (`Sec-Fetch-Site`) or whose `Origin` doesn't
  match the host are refused with 403. This protects against cross-site
  request forgery, which basic authentication alone doesn't.
- **Server-side request forgery (SSRF) protection:** unless
  `SITEPULSE_ALLOW_PRIVATE_TARGETS` is on, checks may only connect to public
  internet addresses.
  - Only `http` and `https` URLs are accepted.
  - Blocked: loopback (`127.0.0.0/8`, `::1`, `localhost`), private networks
    (`10/8`, `172.16/12`, `192.168/16`, `fc00::/7`), link-local
    (`169.254/16` including cloud metadata services, `fe80::/10`),
    carrier-grade NAT, multicast, broadcast, documentation, benchmarking and
    other reserved ranges. IPv6 addresses that embed an IPv4 address are
    judged by that address.
  - The rule is applied to the **resolved IP addresses**, not just the
    typed host name: a name such as `127.0.0.1.nip.io` that resolves to a
    local address is blocked.
  - **DNS rebinding:** SitePulse's resolver filters the addresses and the
    connection is made to exactly the addresses that were checked, so a DNS
    server can't give one answer for the check and another for the
    connection.
  - **Redirects** are followed (up to 5) only to `http`/`https` URLs whose
    addresses pass the same checks.
  - Proxy settings from the environment are ignored, so requests always go
    directly to the checked address.
  - The form rejects obviously local URLs (`localhost`, private IP
    addresses) with a clear message; blocked checks are stored as down with
    the reason "Blocked: …".
- **Limits:** each check has a time limit (`SITEPULSE_REQUEST_TIMEOUT_SECS`,
  connection attempts at most 10 seconds) and response bodies are never
  downloaded. Request bodies sent to SitePulse are limited to 16 KB.
- **Browser hardening:** pages are sent with a Content Security Policy
  (only SitePulse's own scripts and styles, no framing), `X-Frame-Options:
  DENY`, `X-Content-Type-Options: nosniff` and `Referrer-Policy:
  same-origin`.

Basic authentication sends the password with every request, so outside
your own machine always put SitePulse behind HTTPS, as in the deployment
guide below.

## Running tests

```sh
cargo test
cargo clippy --all-targets -- -D warnings
```

Tests use temporary databases and small HTTP servers started on
`127.0.0.1`, so they need no internet access. They cover the website
checks, scheduler (concurrency limit, overlapping and queued checks,
shutdown), history statistics, pages, the admin login, cross-site request
blocking and the SSRF rules.

## Deployment on a Linux VPS

These steps use Debian/Ubuntu with systemd and nginx; other distributions
work the same way with their own package names.

1. **Build** on the server (or on a machine with the same CPU architecture
   and a similar or older glibc):

   ```sh
   sudo apt install build-essential pkg-config git
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   git clone <your-repository-url> sitepulse && cd sitepulse
   cargo build --release
   ```

2. **Install** the binary and static files, and create a system user that
   owns the data folder:

   ```sh
   sudo useradd --system --home /var/lib/sitepulse --shell /usr/sbin/nologin sitepulse
   sudo install -d -o sitepulse -g sitepulse -m 750 /var/lib/sitepulse
   sudo install -d /opt/sitepulse
   sudo install -m 755 target/release/sitepulse /opt/sitepulse/
   sudo cp -r static /opt/sitepulse/
   ```

3. **Configure** in an environment file readable only by root:

   ```sh
   sudo install -m 600 /dev/null /etc/sitepulse.env
   sudo editor /etc/sitepulse.env
   ```

   ```ini
   SITEPULSE_ADMIN_USER=admin
   SITEPULSE_ADMIN_PASSWORD=a-long-random-password
   SITEPULSE_BIND_ADDR=127.0.0.1:3000
   SITEPULSE_DATABASE_PATH=/var/lib/sitepulse/sitepulse.db
   SITEPULSE_STATIC_DIR=/opt/sitepulse/static
   ```

   Keep `SITEPULSE_BIND_ADDR` on `127.0.0.1` so SitePulse is only reachable
   through nginx. A random password can be made with `openssl rand -base64 24`.

4. **Run it as a service** with `/etc/systemd/system/sitepulse.service`:

   ```ini
   [Unit]
   Description=SitePulse website monitor
   After=network-online.target
   Wants=network-online.target

   [Service]
   User=sitepulse
   Group=sitepulse
   EnvironmentFile=/etc/sitepulse.env
   ExecStart=/opt/sitepulse/sitepulse
   WorkingDirectory=/var/lib/sitepulse
   Restart=on-failure
   # Give running checks time to finish on stop.
   TimeoutStopSec=90
   NoNewPrivileges=true
   ProtectSystem=strict
   ProtectHome=true
   PrivateTmp=true
   ReadWritePaths=/var/lib/sitepulse

   [Install]
   WantedBy=multi-user.target
   ```

   ```sh
   sudo systemctl daemon-reload
   sudo systemctl enable --now sitepulse
   sudo systemctl status sitepulse
   journalctl -u sitepulse -f      # logs
   ```

5. **Serve it over HTTPS with nginx.** Install nginx and certbot
   (`sudo apt install nginx certbot python3-certbot-nginx`), point a domain
   at the server, and create `/etc/nginx/sites-available/sitepulse`:

   ```nginx
   server {
       listen 80;
       server_name status.example.com;

       location / {
           proxy_pass http://127.0.0.1:3000;
           proxy_set_header Host $host;
           proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
           proxy_set_header X-Forwarded-Proto $scheme;
           proxy_read_timeout 90s;
       }
   }
   ```

   `proxy_set_header Host $host` is required: the cross-site check compares
   the browser's `Origin` with the `Host` header. Then enable the site and
   get a certificate (certbot adds the HTTPS server block and redirect):

   ```sh
   sudo ln -s /etc/nginx/sites-available/sitepulse /etc/nginx/sites-enabled/
   sudo nginx -t && sudo systemctl reload nginx
   sudo certbot --nginx -d status.example.com
   ```

6. **Firewall:** allow only SSH and web traffic, e.g. with ufw:
   `sudo ufw allow OpenSSH && sudo ufw allow 'Nginx Full' && sudo ufw enable`.

To upgrade, pull the new code, run `cargo build --release`, copy the binary
(and `static/` if it changed) to `/opt/sitepulse/`, and run
`sudo systemctl restart sitepulse`. Migrations run automatically on start.

Because basic authentication has no lockout, consider limiting login
attempts in nginx (`limit_req`) or with fail2ban watching the
"rejected invalid admin credentials" log line.

## Project layout

```text
migrations/   SQL migrations, embedded into the binary at build time
src/
  main.rs     startup: configuration, logging, database, scheduler, server
  config.rs   environment variable settings
  auth.rs     admin login, cross-site request blocking, security headers
  db.rs       SQLite connection pool and migrations
  models/     websites, monitoring results, history statistics, form validation, status
  services/   HTTP checks (monitor.rs), the network address rules
              (netguard.rs) and the background scheduler
  handlers/   routes, request handlers and the SVG response time chart
templates/    Askama HTML templates
static/       one responsive stylesheet and two small scripts (auto-refresh,
              delete confirmation); every page also works without JavaScript
tests/        integration tests
```
