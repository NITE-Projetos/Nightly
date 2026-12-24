use anyhow::Result;
use nightly_application::AppConfig;
use nightly_infrastructure::{ProxmoxReadOnlyClient, db};
use nightly_observability::init_tracing;

#[tokio::main]
async fn main() -> Result<()> {
    let _ = dotenvy::dotenv();
    let config = AppConfig::from_env()?;
    init_tracing("nightly_worker", config.json_logs);

    tracing::info!(env = %config.app_env, "Starting Nightly worker");
    let pool = db::connect_pool(&config.database_url, 12).await?;
    db::run_migrations(&pool).await?;
    db::ensure_bootstrap_state(&pool).await?;

    let proxmox = ProxmoxReadOnlyClient::new(config.proxmox.clone())?;
    nightly_queue::run_worker(pool, proxmox).await?;
    Ok(())
}
