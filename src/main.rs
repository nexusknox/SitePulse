use sitepulse::{config::Config, db};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("sitepulse=info")),
        )
        .init();

    let config = Config::from_env()?;
    let pool = db::connect(&config.database_path).await?;
    tracing::info!(path = %config.database_path.display(), "database ready");

    pool.close().await;
    Ok(())
}
