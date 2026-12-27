use crate::error::ApiError;
use crate::routes::auth::require_user_id;
use crate::routes::AppState;
use crate::summary;
use aura_core::{db, CoreError, RoomSessionInfo, SessionSummary, SummaryStatus, Turn};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use serde::{Deserialize, Serialize};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};
use uuid::Uuid;

const WORKER_START_TIMEOUT: Duration = Duration::from_secs(10);
const WORKER_STOP_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Serialize, Deserialize)]
pub struct StartAgentResponse {
    pub session_id: Uuid,
}

#[derive(Debug, Serialize, Deserialize)]
struct WorkerStartSessionRequest {
    room_id: Uuid,
    session_id: Uuid,
}

#[derive(Debug, PartialEq, Eq)]
pub enum WorkerStartError {
    AlreadyRunning,
    Unavailable(String),
}

pub async fn call_worker_start_session(
    client: &reqwest::Client,
    agent_url: &str,
    internal_key: &str,
    room_id: Uuid,
    session_id: Uuid,
    cancel: &CancellationToken,
) -> Result<(), WorkerStartError> {
    let url = format!("{}/internal/sessions", agent_url.trim_end_matches('/'));
    let payload = WorkerStartSessionRequest {
        room_id,
        session_id,
    };

    let req_fut = client
        .post(&url)
        .header("x-internal-key", internal_key)
        .json(&payload)
        .send();

    let response = tokio::select! {
        _ = cancel.cancelled() => {
            return Err(WorkerStartError::Unavailable("server shutting down".to_string()));
        }
        res = tokio::time::timeout(WORKER_START_TIMEOUT, req_fut) => match res {
            Ok(Ok(resp)) => resp,
            Ok(Err(err)) => {
                return Err(WorkerStartError::Unavailable(format!(
                    "worker request failed: {err}"
                )));
            }
            Err(_) => {
                return Err(WorkerStartError::Unavailable(format!(
                    "worker start timed out after {}s",
                    WORKER_START_TIMEOUT.as_secs()
                )));
            }
        }
    };

    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    if status == StatusCode::CONFLICT {
        return Err(WorkerStartError::AlreadyRunning);
    }

    Err(WorkerStartError::Unavailable(format!(
        "worker returned HTTP {}",
        status.as_u16()
    )))
}

pub async fn call_worker_stop_session(
    client: &reqwest::Client,
    agent_url: &str,
    internal_key: &str,
    session_id: Uuid,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let url = format!(
        "{}/internal/sessions/{}",
        agent_url.trim_end_matches('/'),
        session_id
    );

    let req_fut = client
        .delete(&url)
        .header("x-internal-key", internal_key)
        .send();

    let response = tokio::select! {
        _ = cancel.cancelled() => {
            return Err("server shutting down".to_string());
        }
        res = tokio::time::timeout(WORKER_STOP_TIMEOUT, req_fut) => match res {
            Ok(Ok(resp)) => resp,
            Ok(Err(err)) => return Err(format!("worker stop request failed: {err}")),
            Err(_) => {
                return Err(format!(
                    "worker stop timed out after {}s",
                    WORKER_STOP_TIMEOUT.as_secs()
                ));
            }
        }
    };

    let status = response.status();
    if status.is_success() || status == StatusCode::NOT_FOUND {
        Ok(())
    } else {
        Err(format!("worker returned HTTP {}", status.as_u16()))
    }
}

pub async fn start_agent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(room_id): Path<Uuid>,
) -> Result<Json<StartAgentResponse>, ApiError> {
    let user_id = require_user_id(&headers, &state.session_secret)?;

    if !db::is_room_member(&state.pool, room_id, user_id).await? {
        return Err(CoreError::NotMember.into());
    }

    let agent_url = state.agent_url.trim();
    if agent_url.is_empty() {
        return Err(
            CoreError::ServiceUnavailable("AGENT_URL is not configured".to_string()).into(),
        );
    }
    let Some(internal_key) = state
        .internal_api_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
    else {
        return Err(CoreError::ServiceUnavailable(
            "INTERNAL_API_KEY is not configured".to_string(),
        )
        .into());
    };

    let session = db::create_live_session(&state.pool, room_id).await?;

    match call_worker_start_session(
        &state.http_client,
        agent_url,
        internal_key,
        room_id,
        session.id,
        &state.shutdown,
    )
    .await
    {
        Ok(()) => {
            info!(room_id = %room_id, session_id = %session.id, "started agent session");
            Ok(Json(StartAgentResponse {
                session_id: session.id,
            }))
        }
        Err(WorkerStartError::AlreadyRunning) => {
            if let Err(err) = db::end_session(&state.pool, session.id).await {
                error!(
                    room_id = %room_id,
                    session_id = %session.id,
                    error = %err,
                    "failed to roll back DB session after worker 409"
                );
            }
            Err(CoreError::AlreadyRunning.into())
        }
        Err(WorkerStartError::Unavailable(detail)) => {
            if let Err(err) = db::end_session(&state.pool, session.id).await {
                error!(
                    room_id = %room_id,
                    session_id = %session.id,
                    error = %err,
                    "failed to roll back DB session after worker failure"
                );
            }
            Err(CoreError::ServiceUnavailable(detail).into())
        }
    }
}

pub async fn stop_agent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(room_id): Path<Uuid>,
) -> Result<StatusCode, ApiError> {
    let user_id = require_user_id(&headers, &state.session_secret)?;

    if !db::is_room_member(&state.pool, room_id, user_id).await? {
        return Err(CoreError::NotMember.into());
    }

    let Some(session) = db::find_live_session_for_room(&state.pool, room_id).await? else {
        return Ok(StatusCode::NO_CONTENT);
    };

    let agent_url = state.agent_url.trim();
    if let Some(internal_key) = state
        .internal_api_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
    {
        if !agent_url.is_empty() {
            if let Err(err) = call_worker_stop_session(
                &state.http_client,
                agent_url,
                internal_key,
                session.id,
                &state.shutdown,
            )
            .await
            {
                warn!(
                    room_id = %room_id,
                    session_id = %session.id,
                    error = %err,
                    "worker stop request failed; closing DB session anyway"
                );
            }
        }
    } else {
        warn!(
            room_id = %room_id,
            session_id = %session.id,
            "INTERNAL_API_KEY not configured during stop_agent; closing DB session anyway"
        );
    }

    db::end_session(&state.pool, session.id).await?;

    if db::upsert_summary_pending(&state.pool, session.id).await? {
        summary::spawn_summary_task(
            state.pool.clone(),
            session.id,
            state.llm_api_key.clone(),
            state.llm_model.clone(),
            state.shutdown.clone(),
        );
    }

    info!(room_id = %room_id, session_id = %session.id, "stopped agent session");
    Ok(StatusCode::NO_CONTENT)
}

pub async fn list_room_sessions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(room_id): Path<Uuid>,
) -> Result<Json<Vec<RoomSessionInfo>>, ApiError> {
    let user_id = require_user_id(&headers, &state.session_secret)?;

    if !db::is_room_member(&state.pool, room_id, user_id).await? {
        return Err(CoreError::NotMember.into());
    }

    let sessions = db::list_sessions_for_room(&state.pool, room_id).await?;
    Ok(Json(sessions))
}

pub async fn get_transcript(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(session_id): Path<Uuid>,
) -> Result<Json<Vec<Turn>>, ApiError> {
    let user_id = require_user_id(&headers, &state.session_secret)?;

    let session = db::find_session_by_id(&state.pool, session_id)
        .await?
        .ok_or(CoreError::NotFound)?;

    if !db::is_room_member(&state.pool, session.room_id, user_id).await? {
        return Err(CoreError::NotMember.into());
    }

    let turns = db::list_turns_for_session(&state.pool, session.id).await?;
    Ok(Json(turns))
}

pub async fn get_summary(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(session_id): Path<Uuid>,
) -> Result<Json<SessionSummary>, ApiError> {
    let user_id = require_user_id(&headers, &state.session_secret)?;

    let session = db::find_session_by_id(&state.pool, session_id)
        .await?
        .ok_or(CoreError::NotFound)?;

    if !db::is_room_member(&state.pool, session.room_id, user_id).await? {
        return Err(CoreError::NotMember.into());
    }

    if let Some(summary) = db::find_summary_for_session(&state.pool, session.id).await? {
        return Ok(Json(summary));
    }

    if session.ended_at.is_some() {
        if db::upsert_summary_pending(&state.pool, session.id).await? {
            summary::spawn_summary_task(
                state.pool.clone(),
                session.id,
                state.llm_api_key.clone(),
                state.llm_model.clone(),
                state.shutdown.clone(),
            );
        } else if let Some(summary) = db::find_summary_for_session(&state.pool, session.id).await? {
            return Ok(Json(summary));
        }

        return Ok(Json(SessionSummary {
            session_id: session.id,
            status: SummaryStatus::Pending,
            content: None,
        }));
    }

    Err(CoreError::NotFound.into())
}

pub async fn retry_summary(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(session_id): Path<Uuid>,
) -> Result<(StatusCode, Json<SessionSummary>), ApiError> {
    let user_id = require_user_id(&headers, &state.session_secret)?;

    let session = db::find_session_by_id(&state.pool, session_id)
        .await?
        .ok_or(CoreError::NotFound)?;

    if !db::is_room_member(&state.pool, session.room_id, user_id).await? {
        return Err(CoreError::NotMember.into());
    }

    if session.ended_at.is_none() {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "session_active",
            "Session is still active.",
        ));
    }

    match db::find_summary_for_session(&state.pool, session.id).await? {
        Some(existing) if existing.status == SummaryStatus::Ready => Err(ApiError::new(
            StatusCode::CONFLICT,
            "already_ready",
            "Summary is already ready.",
        )),
        Some(existing) if existing.status == SummaryStatus::Pending => {
            Ok((StatusCode::OK, Json(existing)))
        }
        Some(_) => {
            if db::requeue_failed_summary(&state.pool, session.id).await? {
                summary::spawn_summary_task(
                    state.pool.clone(),
                    session.id,
                    state.llm_api_key.clone(),
                    state.llm_model.clone(),
                    state.shutdown.clone(),
                );
            }
            Ok((
                StatusCode::ACCEPTED,
                Json(SessionSummary {
                    session_id: session.id,
                    status: SummaryStatus::Pending,
                    content: None,
                }),
            ))
        }
        None => {
            if db::upsert_summary_pending(&state.pool, session.id).await? {
                summary::spawn_summary_task(
                    state.pool.clone(),
                    session.id,
                    state.llm_api_key.clone(),
                    state.llm_model.clone(),
                    state.shutdown.clone(),
                );
            }
            Ok((
                StatusCode::ACCEPTED,
                Json(SessionSummary {
                    session_id: session.id,
                    status: SummaryStatus::Pending,
                    content: None,
                }),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{call_worker_start_session, call_worker_stop_session, WorkerStartError};
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{delete, post};
    use axum::Router;
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;
    use tokio_util::sync::CancellationToken;
    use uuid::Uuid;

    #[derive(Clone)]
    struct MockWorkerState {
        expected_key: String,
        start_status: StatusCode,
        stop_status: StatusCode,
        seen_paths: Arc<Mutex<Vec<String>>>,
    }

    async fn mock_start(State(state): State<MockWorkerState>, headers: HeaderMap) -> StatusCode {
        let key = headers.get("x-internal-key").and_then(|v| v.to_str().ok());
        if key != Some(state.expected_key.as_str()) {
            return StatusCode::UNAUTHORIZED;
        }
        if let Ok(mut paths) = state.seen_paths.lock() {
            paths.push("POST /internal/sessions".to_string());
        }
        state.start_status
    }

    async fn mock_stop(
        State(state): State<MockWorkerState>,
        headers: HeaderMap,
        axum::extract::Path(session_id): axum::extract::Path<Uuid>,
    ) -> StatusCode {
        let key = headers.get("x-internal-key").and_then(|v| v.to_str().ok());
        if key != Some(state.expected_key.as_str()) {
            return StatusCode::UNAUTHORIZED;
        }
        if let Ok(mut paths) = state.seen_paths.lock() {
            paths.push(format!("DELETE /internal/sessions/{session_id}"));
        }
        state.stop_status
    }

    async fn spawn_mock_worker(
        start_status: StatusCode,
        stop_status: StatusCode,
    ) -> (String, Arc<Mutex<Vec<String>>>) {
        let seen_paths = Arc::new(Mutex::new(Vec::new()));
        let state = MockWorkerState {
            expected_key: "secret-internal-key".to_string(),
            start_status,
            stop_status,
            seen_paths: seen_paths.clone(),
        };
        let app = Router::new()
            .route("/internal/sessions", post(mock_start))
            .route("/internal/sessions/{session_id}", delete(mock_stop))
            .with_state(state);

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        (format!("http://{addr}"), seen_paths)
    }

    #[tokio::test]
    async fn worker_client_sends_internal_key_and_maps_outcomes() {
        let client = reqwest::Client::new();
        let cancel = CancellationToken::new();
        let room_id = Uuid::new_v4();
        let session_id = Uuid::new_v4();

        let (url_ok, seen) = spawn_mock_worker(StatusCode::ACCEPTED, StatusCode::NO_CONTENT).await;
        call_worker_start_session(
            &client,
            &url_ok,
            "secret-internal-key",
            room_id,
            session_id,
            &cancel,
        )
        .await
        .expect("202 should succeed");

        call_worker_stop_session(&client, &url_ok, "secret-internal-key", session_id, &cancel)
            .await
            .expect("204 should succeed");

        let recorded = seen.lock().expect("lock").clone();
        assert_eq!(
            recorded,
            vec![
                "POST /internal/sessions".to_string(),
                format!("DELETE /internal/sessions/{session_id}")
            ]
        );

        let (url_conflict, _) =
            spawn_mock_worker(StatusCode::CONFLICT, StatusCode::NOT_FOUND).await;
        let err = call_worker_start_session(
            &client,
            &url_conflict,
            "secret-internal-key",
            room_id,
            session_id,
            &cancel,
        )
        .await
        .expect_err("409 should map to AlreadyRunning");
        assert_eq!(err, WorkerStartError::AlreadyRunning);

        call_worker_stop_session(
            &client,
            &url_conflict,
            "secret-internal-key",
            session_id,
            &cancel,
        )
        .await
        .expect("404 on stop is idempotent");

        let err_bad_key =
            call_worker_start_session(&client, &url_ok, "wrong-key", room_id, session_id, &cancel)
                .await
                .expect_err("401 should map to Unavailable");
        assert!(matches!(err_bad_key, WorkerStartError::Unavailable(_)));
    }

    #[tokio::test]
    async fn worker_client_respects_cancellation_token() {
        let client = reqwest::Client::new();
        let cancel = CancellationToken::new();
        cancel.cancel();

        let err = call_worker_start_session(
            &client,
            "http://127.0.0.1:1",
            "secret-internal-key",
            Uuid::new_v4(),
            Uuid::new_v4(),
            &cancel,
        )
        .await
        .expect_err("cancelled token should fail immediately");
        assert!(matches!(err, WorkerStartError::Unavailable(_)));
    }
}
