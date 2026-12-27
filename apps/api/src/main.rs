use anyhow::Context;
use aura_api::routes::AppState;
use aura_api::{config, routes};
use aura_core::db;
use axum::http::header::{CONTENT_TYPE, COOKIE};
use axum::http::{HeaderValue, Method};
use axum::Router;
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let cfg = config::ApiConfig::from_env()?;
    info!(?cfg, "loaded api configuration");

    let pool = db::connect_pool(&cfg.database_url).await?;
    db::run_migrations(&pool).await?;
    info!("database connected and migrations applied");

    let origin = HeaderValue::from_str(&cfg.cors_origin)
        .with_context(|| format!("invalid CORS_ORIGIN: {}", cfg.cors_origin))?;
    let cors = CorsLayer::new()
        .allow_origin(origin)
        .allow_methods([Method::GET, Method::POST, Method::DELETE, Method::OPTIONS])
        .allow_headers([CONTENT_TYPE, COOKIE])
        .allow_credentials(true);

    let http_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .context("failed to build internal HTTP client")?;
    let shutdown = CancellationToken::new();

    let state = AppState {
        pool,
        session_secret: cfg.session_secret,
        livekit_url: cfg.livekit_url,
        livekit_api_key: cfg.livekit_api_key,
        livekit_api_secret: cfg.livekit_api_secret,
        cookie_secure: cfg.cookie_secure,
        agent_url: cfg.agent_url,
        internal_api_key: cfg.internal_api_key,
        llm_api_key: cfg.llm_api_key,
        llm_model: cfg.llm_model,
        http_client,
        shutdown: shutdown.clone(),
    };

    let app = Router::new()
        .nest("/api/v1", routes::api_router(state))
        .layer(cors)
        .layer(TraceLayer::new_for_http());

    let listener = tokio::net::TcpListener::bind(&cfg.api_addr)
        .await
        .with_context(|| format!("failed to bind {}", cfg.api_addr))?;
    info!(addr = %cfg.api_addr, "aura-api listening");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(shutdown))
        .await
        .context("aura-api server error")?;

    Ok(())
}

async fn shutdown_signal(shutdown: CancellationToken) {
    if let Err(err) = tokio::signal::ctrl_c().await {
        warn!(error = %err, "failed to listen for ctrl+c");
    } else {
        info!("ctrl+c received, shutting down api server");
    }
    shutdown.cancel();
}
