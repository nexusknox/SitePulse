use std::future::IntoFuture;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use sitepulse::services::monitor;
use sitepulse::services::scheduler::{InFlight, Scheduler};
use sitepulse::{AppState, config::Config, db, handlers};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tracing_subscriber::EnvFilter;

/// Starts SitePulse. Startup errors (bad configuration, an unusable
/// database, a port already in use) are printed as a readable message and
/// the process exits with status 1, which service managers such as systemd
/// report as a failure.
///
/// Returning `Result` from `main` would also exit with status 1, but it
/// prints the error with `Debug` formatting, which is meant for developers.
#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("sitepulse=info,tower_http=info")),
        )
        .init();

    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let config = Config::from_env()?;
    let pool = db::connect(&config.database_path).await?;
    tracing::info!(path = %config.database_path.display(), "database ready");

    let http = monitor::build_client(config.request_timeout, config.allow_private_targets)?;
    tracing::info!(timeout = ?config.request_timeout, "HTTP client ready");
    if config.allow_private_targets {
        tracing::warn!(
            "SITEPULSE_ALLOW_PRIVATE_TARGETS is on: websites on private and local networks can be monitored"
        );
    }

    let in_flight = InFlight::new();
    tracing::info!(
        user = config.admin.username(),
        "admin login required for all pages"
    );
    let state = AppState {
        pool: pool.clone(),
        http: http.clone(),
        in_flight: in_flight.clone(),
        admin: Arc::new(config.admin.clone()),
    };
    let app = handlers::router(state, &config.static_dir);

    let listener = TcpListener::bind(config.bind_addr)
        .await
        .map_err(|err| format!("could not listen on {}: {err}", config.bind_addr))?;
    tracing::info!("listening on http://{}", listener.local_addr()?);

    // A `watch` channel broadcasts one value to many receivers. It carries
    // `true` once Ctrl+C/SIGTERM arrives, telling both the web server and
    // the scheduler to stop.
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    tokio::spawn(async move {
        shutdown_signal().await;
        let _ = shutdown_tx.send(true);
    });

    let scheduler = Scheduler::new(
        pool.clone(),
        http,
        in_flight,
        config.max_concurrent_checks,
        config.request_timeout,
    );
    let scheduler_task = tokio::spawn(scheduler.run(shutdown_rx.clone()));

    // `with_graceful_shutdown` stops accepting new connections once the
    // signal future completes, then waits for in-flight requests to finish.
    let mut server_shutdown = shutdown_rx.clone();
    let server = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = server_shutdown.wait_for(|&stop| stop).await;
        })
        .into_future();

    // A client that never finishes its request (or a very slow "Check
    // now") would otherwise keep the process alive forever after the
    // shutdown signal. Requests get the check timeout plus a margin; after
    // that the remaining connections are dropped.
    let grace = config.request_timeout + Duration::from_secs(5);
    let mut grace_shutdown = shutdown_rx;
    let grace_expired = async move {
        let _ = grace_shutdown.wait_for(|&stop| stop).await;
        tokio::time::sleep(grace).await;
    };
    let served = tokio::select! {
        served = server => served,
        () = grace_expired => {
            tracing::warn!(?grace, "requests still open after the shutdown grace period; closing them");
            Ok(())
        }
    };

    // Let running checks finish (or time out) before closing the database.
    // If the server failed, `send` above never happened, so the scheduler
    // is stopped by aborting it instead.
    if served.is_err() {
        scheduler_task.abort();
    }
    if let Err(err) = scheduler_task.await
        && err.is_panic()
    {
        tracing::error!(%err, "scheduler panicked");
    }
    served?;

    pool.close().await;
    tracing::info!("shutdown complete");
    Ok(())
}

/// Resolves when the process receives Ctrl+C, or SIGTERM on Unix
/// (what `systemctl stop` and `docker stop` send).
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(%err, "failed to listen for Ctrl+C");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => {
                sigterm.recv().await;
            }
            Err(err) => {
                tracing::error!(%err, "failed to listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutdown signal received");
}
