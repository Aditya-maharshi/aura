use crate::config::Config;
use crate::room;
use anyhow::Context;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::{info, warn};
use uuid::Uuid;

const INTERNAL_KEY_HEADER: &str = "x-internal-key";
const STOP_TIMEOUT: Duration = Duration::from_secs(5);

pub type SessionFuture = Pin<Box<dyn Future<Output = ()> + Send>>;
pub type SessionRunner = Arc<
    dyn Fn(Config, Option<PgPool>, Uuid, Uuid, CancellationToken) -> SessionFuture + Send + Sync,
>;

#[derive(Debug, Serialize)]
struct ErrorEnvelope {
    error: ErrorBody,
}

#[derive(Debug, Serialize)]
struct ErrorBody {
    code: &'static str,
    message: String,
}

fn error_response(status: StatusCode, code: &'static str, message: impl Into<String>) -> Response {
    let body = ErrorEnvelope {
        error: ErrorBody {
            code,
            message: message.into(),
        },
    };
    (status, Json(body)).into_response()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn verify_internal_key(headers: &HeaderMap, expected: Option<&str>) -> Result<(), Response> {
    let Some(expected_key) = expected else {
        return Err(error_response(
            StatusCode::SERVICE_UNAVAILABLE,
            "agent_unavailable",
            "Internal API key is not configured on the worker.",
        ));
    };

    let provided = headers
        .get(INTERNAL_KEY_HEADER)
        .and_then(|v| v.to_str().ok());

    match provided {
        Some(key) if constant_time_eq(key.as_bytes(), expected_key.as_bytes()) => Ok(()),
        _ => Err(error_response(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "Invalid or missing internal API key.",
        )),
    }
}

struct ActiveSession {
    room_id: Uuid,
    cancel: CancellationToken,
    handle: JoinHandle<()>,
}

#[derive(Default)]
struct RegistryInner {
    by_session: HashMap<Uuid, ActiveSession>,
    by_room: HashMap<Uuid, Uuid>,
}

/// Thread-safe registry of running room sessions. Uses a short synchronous `Mutex`
/// that is never held across `.await`.
#[derive(Default)]
pub struct SessionRegistry {
    inner: Mutex<RegistryInner>,
}

impl SessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock_inner(&self) -> MutexGuard<'_, RegistryInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn active_count(&self) -> usize {
        self.lock_inner().by_session.len()
    }

    fn remove_completed(&self, session_id: Uuid) {
        let mut guard = self.lock_inner();
        if let Some(entry) = guard.by_session.remove(&session_id) {
            if guard.by_room.get(&entry.room_id) == Some(&session_id) {
                guard.by_room.remove(&entry.room_id);
            }
        }
    }

    /// Cancels and awaits all active sessions (used during worker shutdown).
    pub async fn drain_all(&self) {
        let sessions: Vec<(Uuid, ActiveSession)> = {
            let mut guard = self.lock_inner();
            guard.by_room.clear();
            guard.by_session.drain().collect()
        };

        if sessions.is_empty() {
            return;
        }

        info!(
            count = sessions.len(),
            "draining active agent sessions on shutdown"
        );
        for (_, entry) in &sessions {
            entry.cancel.cancel();
        }
        for (session_id, entry) in sessions {
            match tokio::time::timeout(STOP_TIMEOUT, entry.handle).await {
                Ok(Ok(())) => {
                    info!(%session_id, "session drained cleanly");
                }
                Ok(Err(err)) => {
                    warn!(%session_id, error = %err, "session task join error during drain");
                }
                Err(_) => {
                    warn!(%session_id, "timed out waiting for session drain");
                }
            }
        }
    }
}

#[derive(Clone)]
pub struct ServerState {
    pub config: Config,
    pub pool: Option<PgPool>,
    pub registry: Arc<SessionRegistry>,
    pub shutdown: CancellationToken,
    runner: SessionRunner,
}

impl ServerState {
    pub fn new(
        config: Config,
        pool: Option<PgPool>,
        registry: Arc<SessionRegistry>,
        shutdown: CancellationToken,
    ) -> Self {
        let runner: SessionRunner = Arc::new(|cfg, db_pool, room_id, session_id, cancel| {
            Box::pin(async move {
                if let Err(err) =
                    room::run_room_session(&cfg, db_pool, room_id, session_id, cancel).await
                {
                    warn!(%room_id, %session_id, error = %err, "room session exited with error");
                }
            })
        });
        Self {
            config,
            pool,
            registry,
            shutdown,
            runner,
        }
    }

    pub fn with_runner(
        config: Config,
        pool: Option<PgPool>,
        registry: Arc<SessionRegistry>,
        shutdown: CancellationToken,
        runner: SessionRunner,
    ) -> Self {
        Self {
            config,
            pool,
            registry,
            shutdown,
            runner,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct StartSessionRequest {
    pub room_id: Uuid,
    pub session_id: Uuid,
}

pub fn router(state: ServerState) -> Router {
    Router::new()
        .route("/internal/sessions", post(start_session))
        .route("/internal/sessions/{session_id}", delete(stop_session))
        .with_state(state)
}

pub async fn serve(
    addr: &str,
    state: ServerState,
    shutdown: CancellationToken,
) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("failed to bind {addr}"))?;
    info!(addr = %addr, "aura-agent C2 server listening");

    axum::serve(listener, router(state))
        .with_graceful_shutdown(async move {
            shutdown.cancelled().await;
        })
        .await
        .context("aura-agent C2 server error")?;

    Ok(())
}

async fn start_session(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(req): Json<StartSessionRequest>,
) -> Response {
    if let Err(resp) = verify_internal_key(&headers, state.config.internal_api_key.as_deref()) {
        return resp;
    }

    let conflict = {
        let mut guard = state.registry.lock_inner();
        if guard.by_session.contains_key(&req.session_id)
            || guard.by_room.contains_key(&req.room_id)
        {
            true
        } else {
            let session_cancel = state.shutdown.child_token();
            let registry_for_cleanup = Arc::clone(&state.registry);
            let fut = (state.runner)(
                state.config.clone(),
                state.pool.clone(),
                req.room_id,
                req.session_id,
                session_cancel.clone(),
            );
            let session_id = req.session_id;
            let handle = tokio::spawn(async move {
                fut.await;
                registry_for_cleanup.remove_completed(session_id);
            });

            guard.by_room.insert(req.room_id, req.session_id);
            guard.by_session.insert(
                req.session_id,
                ActiveSession {
                    room_id: req.room_id,
                    cancel: session_cancel,
                    handle,
                },
            );
            false
        }
    };

    if conflict {
        return error_response(
            StatusCode::CONFLICT,
            "already_running",
            "An agent session is already running for this room or session.",
        );
    }

    info!(
        room_id = %req.room_id,
        session_id = %req.session_id,
        "started agent session"
    );
    StatusCode::ACCEPTED.into_response()
}

async fn stop_session(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Path(session_id): Path<Uuid>,
) -> Response {
    if let Err(resp) = verify_internal_key(&headers, state.config.internal_api_key.as_deref()) {
        return resp;
    }

    let removed = {
        let mut guard = state.registry.lock_inner();
        let entry = guard.by_session.remove(&session_id);
        if let Some(ref active) = entry {
            if guard.by_room.get(&active.room_id) == Some(&session_id) {
                guard.by_room.remove(&active.room_id);
            }
        }
        entry
    };

    if let Some(entry) = removed {
        entry.cancel.cancel();
        match tokio::time::timeout(STOP_TIMEOUT, entry.handle).await {
            Ok(Ok(())) => {
                info!(%session_id, room_id = %entry.room_id, "stopped agent session");
            }
            Ok(Err(err)) => {
                warn!(%session_id, error = %err, "agent session task exited with join error");
            }
            Err(_) => {
                warn!(%session_id, "timed out waiting for agent session to stop");
            }
        }
    }

    StatusCode::NO_CONTENT.into_response()
}

#[cfg(test)]
mod tests {
    use super::{router, ServerState, SessionRegistry, SessionRunner};
    use crate::config::Config;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;
    use tower::ServiceExt;
    use uuid::Uuid;

    fn test_config(internal_key: Option<&str>) -> Config {
        Config {
            agent_addr: "127.0.0.1:8081".to_string(),
            internal_api_key: internal_key.map(str::to_string),
            database_url: None,
            livekit_url: "ws://localhost:7880".to_string(),
            livekit_api_key: "devkey".to_string(),
            livekit_api_secret: "secret".to_string(),
            deepgram_api_key: None,
            llm_api_key: None,
            llm_model: "gemini-2.5-flash".to_string(),
            spike_room: "spike".to_string(),
        }
    }

    fn wait_for_cancel_runner(cleaned_up: Arc<AtomicBool>) -> SessionRunner {
        Arc::new(move |_cfg, _pool, _room_id, _session_id, cancel| {
            let cleaned_up = Arc::clone(&cleaned_up);
            Box::pin(async move {
                cancel.cancelled().await;
                cleaned_up.store(true, Ordering::SeqCst);
            })
        })
    }

    #[tokio::test]
    async fn rejects_missing_or_invalid_internal_key_and_unconfigured_key() {
        let registry = Arc::new(SessionRegistry::new());
        let shutdown = CancellationToken::new();
        let cleaned = Arc::new(AtomicBool::new(false));

        let unconfigured_app = router(ServerState::with_runner(
            test_config(None),
            None,
            Arc::clone(&registry),
            shutdown.clone(),
            wait_for_cancel_runner(Arc::clone(&cleaned)),
        ));
        let req = Request::builder()
            .method("POST")
            .uri("/internal/sessions")
            .header("content-type", "application/json")
            .header("x-internal-key", "anything")
            .body(Body::from(
                serde_json::json!({
                    "room_id": Uuid::new_v4(),
                    "session_id": Uuid::new_v4(),
                })
                .to_string(),
            ))
            .expect("valid request");
        let resp = unconfigured_app.oneshot(req).await.expect("response");
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);

        let app = router(ServerState::with_runner(
            test_config(Some("secret-c2-key")),
            None,
            registry,
            shutdown,
            wait_for_cancel_runner(cleaned),
        ));

        let missing_key_req = Request::builder()
            .method("POST")
            .uri("/internal/sessions")
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({
                    "room_id": Uuid::new_v4(),
                    "session_id": Uuid::new_v4(),
                })
                .to_string(),
            ))
            .expect("valid request");
        let resp = app
            .clone()
            .oneshot(missing_key_req)
            .await
            .expect("response");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        let wrong_key_req = Request::builder()
            .method("DELETE")
            .uri(format!("/internal/sessions/{}", Uuid::new_v4()))
            .header("x-internal-key", "wrong-key")
            .body(Body::empty())
            .expect("valid request");
        let resp = app.oneshot(wrong_key_req).await.expect("response");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn start_conflict_and_stop_lifecycle() {
        let registry = Arc::new(SessionRegistry::new());
        let shutdown = CancellationToken::new();
        let cleaned = Arc::new(AtomicBool::new(false));
        let app = router(ServerState::with_runner(
            test_config(Some("secret-c2-key")),
            None,
            Arc::clone(&registry),
            shutdown,
            wait_for_cancel_runner(Arc::clone(&cleaned)),
        ));

        let room_id = Uuid::new_v4();
        let session_id = Uuid::new_v4();
        let start_body = serde_json::json!({
            "room_id": room_id,
            "session_id": session_id,
        })
        .to_string();

        // First start -> 202 Accepted
        let req1 = Request::builder()
            .method("POST")
            .uri("/internal/sessions")
            .header("content-type", "application/json")
            .header("x-internal-key", "secret-c2-key")
            .body(Body::from(start_body.clone()))
            .expect("valid request");
        let resp1 = app.clone().oneshot(req1).await.expect("response");
        assert_eq!(resp1.status(), StatusCode::ACCEPTED);
        assert_eq!(registry.active_count(), 1);

        // Duplicate room_id -> 409 Conflict
        let req_dup_room = Request::builder()
            .method("POST")
            .uri("/internal/sessions")
            .header("content-type", "application/json")
            .header("x-internal-key", "secret-c2-key")
            .body(Body::from(
                serde_json::json!({
                    "room_id": room_id,
                    "session_id": Uuid::new_v4(),
                })
                .to_string(),
            ))
            .expect("valid request");
        let resp_dup = app.clone().oneshot(req_dup_room).await.expect("response");
        assert_eq!(resp_dup.status(), StatusCode::CONFLICT);

        // Stop -> 204 No Content and waits for cleanup
        let stop_req = Request::builder()
            .method("DELETE")
            .uri(format!("/internal/sessions/{session_id}"))
            .header("x-internal-key", "secret-c2-key")
            .body(Body::empty())
            .expect("valid request");
        let stop_resp = app.clone().oneshot(stop_req).await.expect("response");
        assert_eq!(stop_resp.status(), StatusCode::NO_CONTENT);
        assert!(cleaned.load(Ordering::SeqCst));
        assert_eq!(registry.active_count(), 0);

        // Idempotent second DELETE -> 204 No Content
        let stop_again = Request::builder()
            .method("DELETE")
            .uri(format!("/internal/sessions/{session_id}"))
            .header("x-internal-key", "secret-c2-key")
            .body(Body::empty())
            .expect("valid request");
        let stop_again_resp = app.oneshot(stop_again).await.expect("response");
        assert_eq!(stop_again_resp.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn drain_all_cancels_and_awaits_active_sessions() {
        let registry = Arc::new(SessionRegistry::new());
        let shutdown = CancellationToken::new();
        let cleaned = Arc::new(AtomicBool::new(false));
        let app = router(ServerState::with_runner(
            test_config(Some("secret-c2-key")),
            None,
            Arc::clone(&registry),
            shutdown,
            wait_for_cancel_runner(Arc::clone(&cleaned)),
        ));

        let req = Request::builder()
            .method("POST")
            .uri("/internal/sessions")
            .header("content-type", "application/json")
            .header("x-internal-key", "secret-c2-key")
            .body(Body::from(
                serde_json::json!({
                    "room_id": Uuid::new_v4(),
                    "session_id": Uuid::new_v4(),
                })
                .to_string(),
            ))
            .expect("valid request");
        let resp = app.oneshot(req).await.expect("response");
        assert_eq!(resp.status(), StatusCode::ACCEPTED);
        assert_eq!(registry.active_count(), 1);

        registry.drain_all().await;
        assert!(cleaned.load(Ordering::SeqCst));
        assert_eq!(registry.active_count(), 0);
    }
}
