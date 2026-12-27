pub mod auth;
pub mod rooms;
pub mod sessions;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub session_secret: String,
    pub livekit_url: String,
    pub livekit_api_key: String,
    pub livekit_api_secret: String,
    pub cookie_secure: bool,
    pub agent_url: String,
    pub internal_api_key: Option<String>,
    pub llm_api_key: Option<String>,
    pub llm_model: String,
    pub http_client: reqwest::Client,
    pub shutdown: CancellationToken,
}

pub fn api_router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/auth/register", post(auth::register))
        .route("/auth/login", post(auth::login))
        .route("/auth/logout", post(auth::logout))
        .route("/me", get(auth::me))
        .route("/rooms", post(rooms::create_room).get(rooms::list_rooms))
        .route("/rooms/join", post(rooms::join_room))
        .route("/rooms/{id}/token", post(rooms::issue_token))
        .route("/rooms/{id}/agent/start", post(sessions::start_agent))
        .route("/rooms/{id}/agent/stop", post(sessions::stop_agent))
        .route("/rooms/{id}/sessions", get(sessions::list_room_sessions))
        .route("/sessions/{id}/transcript", get(sessions::get_transcript))
        .route("/sessions/{id}/summary", get(sessions::get_summary))
        .route(
            "/sessions/{id}/summary/retry",
            post(sessions::retry_summary),
        )
        .with_state(state)
}

async fn health(State(_state): State<AppState>) -> (StatusCode, Json<serde_json::Value>) {
    (StatusCode::OK, Json(json!({ "status": "ok" })))
}
