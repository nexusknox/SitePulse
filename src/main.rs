use sitepulse::{AppState, config::Config, db, handlers, services::monitor};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("sitepulse=info,tower_http=info")),
        )
        .init();

    let config = Config::from_env()?;
    let pool = db::connect(&config.database_path).await?;
    tracing::info!(path = %config.database_path.display(), "database ready");

    let http = monitor::build_client(config.request_timeout)?;
    tracing::info!(timeout = ?config.request_timeout, "HTTP client ready");

    let state = AppState {
        pool: pool.clone(),
        http,
    };
    let app = handlers::router(state, &config.static_dir);

    let listener = TcpListener::bind(config.bind_addr).await?;
    tracing::info!("listening on http://{}", listener.local_addr()?);

    // `with_graceful_shutdown` stops accepting new connections once the
    // signal future completes, then waits for in-flight requests to finish.
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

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
