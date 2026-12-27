use crate::error::ApiError;
use crate::routes::auth::require_user_id;
use crate::routes::AppState;
use aura_core::{db, CoreError, Room};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use livekit_api::access_token::{AccessToken, VideoGrants};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use uuid::Uuid;

/// Security rule: LiveKit tokens expire within 1 hour.
const LIVEKIT_TOKEN_TTL: Duration = Duration::from_secs(3600);

#[derive(Debug, Deserialize)]
pub struct CreateRoomRequest {
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct JoinRoomRequest {
    pub invite_code: String,
}

#[derive(Debug, Deserialize)]
pub struct TokenRequest {
    #[serde(default)]
    pub consent: bool,
}

#[derive(Debug, Serialize)]
pub struct TokenResponse {
    pub livekit_url: String,
    pub token: String,
}

/// Mints a room-scoped LiveKit token server-side for a human participant.
/// Contract C3: identity = user UUID, room name = room UUID.
pub fn mint_user_livekit_token(
    api_key: &str,
    api_secret: &str,
    user_id: Uuid,
    display_name: &str,
    room_id: Uuid,
) -> Result<String, CoreError> {
    AccessToken::with_api_key(api_key, api_secret)
        .with_identity(&user_id.to_string())
        .with_name(display_name)
        .with_ttl(LIVEKIT_TOKEN_TTL)
        .with_grants(VideoGrants {
            room_join: true,
            room: room_id.to_string(),
            can_publish: Some(true),
            can_subscribe: Some(true),
            ..Default::default()
        })
        .to_jwt()
        .map_err(|err| CoreError::Crypto(format!("failed to mint LiveKit token: {err}")))
}

pub async fn create_room(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<CreateRoomRequest>,
) -> Result<(StatusCode, Json<Room>), ApiError> {
    let user_id = require_user_id(&headers, &state.session_secret)?;
    let name = db::validate_room_name(&req.name)?;
    let room = db::create_room(&state.pool, user_id, &name).await?;
    Ok((StatusCode::CREATED, Json(room)))
}

pub async fn list_rooms(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<Room>>, ApiError> {
    let user_id = require_user_id(&headers, &state.session_secret)?;
    let rooms = db::list_rooms_for_user(&state.pool, user_id).await?;
    Ok(Json(rooms))
}

pub async fn join_room(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(req): Json<JoinRoomRequest>,
) -> Result<Json<Room>, ApiError> {
    let user_id = require_user_id(&headers, &state.session_secret)?;
    let invite_code = db::normalize_invite_code(&req.invite_code)?;
    let room = db::join_room_by_invite(&state.pool, user_id, &invite_code).await?;
    Ok(Json(room))
}

pub async fn issue_token(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(room_id): Path<Uuid>,
    Json(req): Json<TokenRequest>,
) -> Result<Json<TokenResponse>, ApiError> {
    let user_id = require_user_id(&headers, &state.session_secret)?;
    if !req.consent {
        return Err(CoreError::ConsentRequired.into());
    }

    let is_member = db::is_room_member(&state.pool, room_id, user_id).await?;
    if !is_member {
        return Err(CoreError::NotMember.into());
    }

    let user = db::find_user_by_id(&state.pool, user_id)
        .await?
        .ok_or(CoreError::Unauthorized)?;

    // Security rule: store consent before issuing any token that lets audio enter the room.
    db::record_consent(&state.pool, room_id, user_id).await?;

    let token = mint_user_livekit_token(
        &state.livekit_api_key,
        &state.livekit_api_secret,
        user.id,
        &user.display_name,
        room_id,
    )?;

    Ok(Json(TokenResponse {
        livekit_url: state.livekit_url.clone(),
        token,
    }))
}

#[cfg(test)]
mod tests {
    use super::mint_user_livekit_token;
    use uuid::Uuid;

    #[test]
    fn mints_three_part_livekit_jwt_for_user_and_room() {
        let user_id = Uuid::new_v4();
        let room_id = Uuid::new_v4();
        let token = mint_user_livekit_token(
            "devkey",
            "secret_for_unit_test_only_12345",
            user_id,
            "Alice",
            room_id,
        )
        .expect("token minting should succeed");

        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|part| !part.is_empty()));
    }
}
