use aura_agent::config;
use aura_agent::server::{self, ServerState, SessionRegistry};
use aura_core::db;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let config = config::Config::from_env()?;
    info!(?config, "loaded agent configuration");

    let pool = match &config.database_url {
        Some(url) => match db::connect_pool(url).await {
            Ok(pool) => {
                info!("connected to postgres for turn persistence");
                Some(pool)
            }
            Err(err) => {
                warn!(error = %err, "failed to connect to postgres; continuing without turn persistence");
                None
            }
        },
        None => {
            warn!("DATABASE_URL is unset; continuing without turn persistence");
            None
        }
    };

    let shutdown = CancellationToken::new();
    let shutdown_signal = shutdown.clone();
    tokio::spawn(async move {
        if let Err(err) = tokio::signal::ctrl_c().await {
            warn!(error = %err, "failed to listen for ctrl+c");
            return;
        }
        info!("ctrl+c received, shutting down");
        shutdown_signal.cancel();
    });

    let registry = Arc::new(SessionRegistry::new());
    let state = ServerState::new(
        config.clone(),
        pool,
        Arc::clone(&registry),
        shutdown.clone(),
    );

    let result = server::serve(&config.agent_addr, state, shutdown).await;
    registry.drain_all().await;
    result
}
