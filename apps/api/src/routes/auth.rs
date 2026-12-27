use crate::error::ApiError;
use crate::routes::AppState;
use aura_core::auth::{
    hash_password, normalize_email, sign_session_token, validate_display_name, validate_password,
    verify_password, verify_session_token, SESSION_TTL_SECS,
};
use aura_core::{db, CoreError, User};
use axum::extract::State;
use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use uuid::Uuid;

pub const SESSION_COOKIE_NAME: &str = "aura_session";

#[derive(Debug, Deserialize)]
pub struct RegisterRequest {
    pub email: String,
    pub password: String,
    pub display_name: String,
}

#[derive(Debug, Deserialize)]
pub struct LoginRequest {
    pub email: String,
    pub password: String,
}

/// Builds an `HttpOnly` session cookie header value.
pub fn build_session_cookie(token: &str, max_age_secs: i64, secure: bool) -> String {
    let secure_attr = if secure { "; Secure" } else { "" };
    format!(
        "{SESSION_COOKIE_NAME}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age_secs}{secure_attr}"
    )
}

/// Extracts the `aura_session` cookie value from request headers.
pub fn extract_session_cookie(headers: &HeaderMap) -> Option<&str> {
    let cookie_header = headers.get(COOKIE)?.to_str().ok()?;
    for pair in cookie_header.split(';') {
        let trimmed = pair.trim();
        if let Some(value) = trimmed.strip_prefix(&format!("{SESSION_COOKIE_NAME}=")) {
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

/// Authenticates the incoming request via the HttpOnly session cookie.
pub fn require_user_id(headers: &HeaderMap, session_secret: &str) -> Result<Uuid, ApiError> {
    let token = extract_session_cookie(headers).ok_or(CoreError::Unauthorized)?;
    let user_id = verify_session_token(token, session_secret)?;
    Ok(user_id)
}

fn attach_session_cookie(mut response: Response, token: &str, secure: bool) -> Response {
    let cookie = build_session_cookie(token, SESSION_TTL_SECS, secure);
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(SET_COOKIE, value);
    }
    response
}

pub async fn register(
    State(state): State<AppState>,
    Json(req): Json<RegisterRequest>,
) -> Result<Response, ApiError> {
    let email = normalize_email(&req.email)?;
    validate_password(&req.password)?;
    let display_name = validate_display_name(&req.display_name)?;

    let password_hash = hash_password(req.password).await?;
    let user: User = db::create_user(&state.pool, &email, &password_hash, &display_name).await?;
    let token = sign_session_token(user.id, &state.session_secret)?;

    let response = (StatusCode::CREATED, Json(user)).into_response();
    Ok(attach_session_cookie(response, &token, state.cookie_secure))
}

pub async fn login(
    State(state): State<AppState>,
    Json(req): Json<LoginRequest>,
) -> Result<Response, ApiError> {
    let email = normalize_email(&req.email).map_err(|_| CoreError::BadCredentials)?;
    let Some((user, stored_hash)) =
        db::find_user_with_password_by_email(&state.pool, &email).await?
    else {
        return Err(CoreError::BadCredentials.into());
    };

    let valid = verify_password(req.password, stored_hash).await?;
    if !valid {
        return Err(CoreError::BadCredentials.into());
    }

    let token = sign_session_token(user.id, &state.session_secret)?;
    let response = (StatusCode::OK, Json(user)).into_response();
    Ok(attach_session_cookie(response, &token, state.cookie_secure))
}

pub async fn logout(State(state): State<AppState>) -> Response {
    let mut response = StatusCode::NO_CONTENT.into_response();
    let cookie = build_session_cookie("", 0, state.cookie_secure);
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(SET_COOKIE, value);
    }
    response
}

pub async fn me(State(state): State<AppState>, headers: HeaderMap) -> Result<Json<User>, ApiError> {
    let user_id = require_user_id(&headers, &state.session_secret)?;
    let user = db::find_user_by_id(&state.pool, user_id)
        .await?
        .ok_or(CoreError::Unauthorized)?;
    Ok(Json(user))
}

#[cfg(test)]
mod tests {
    use super::{build_session_cookie, extract_session_cookie, require_user_id};
    use aura_core::auth::sign_session_token;
    use axum::http::header::COOKIE;
    use axum::http::{HeaderMap, HeaderValue, StatusCode};
    use uuid::Uuid;

    #[test]
    fn builds_httponly_cookie_with_optional_secure_flag() {
        let dev = build_session_cookie("tok123", 3600, false);
        assert!(dev.contains("aura_session=tok123"));
        assert!(dev.contains("HttpOnly"));
        assert!(dev.contains("SameSite=Lax"));
        assert!(dev.contains("Max-Age=3600"));
        assert!(!dev.contains("; Secure"));

        let prod = build_session_cookie("tok123", 3600, true);
        assert!(prod.contains("; Secure"));
    }

    #[test]
    fn extracts_session_cookie_from_multiple_cookies() {
        let mut headers = HeaderMap::new();
        headers.insert(
            COOKIE,
            HeaderValue::from_static("other=1; aura_session=abc.def.ghi; theme=dark"),
        );
        assert_eq!(extract_session_cookie(&headers), Some("abc.def.ghi"));
    }

    #[test]
    fn require_user_id_verifies_valid_cookie_and_rejects_missing() {
        let empty = HeaderMap::new();
        assert_eq!(
            require_user_id(&empty, "secret-key-12345")
                .expect_err("missing cookie should fail")
                .status,
            StatusCode::UNAUTHORIZED
        );

        let user_id = Uuid::new_v4();
        let token = sign_session_token(user_id, "secret-key-12345").expect("sign ok");
        let mut headers = HeaderMap::new();
        headers.insert(
            COOKIE,
            HeaderValue::from_str(&format!("aura_session={token}")).expect("header ok"),
        );
        assert_eq!(
            require_user_id(&headers, "secret-key-12345").expect("valid cookie"),
            user_id
        );
    }
}
