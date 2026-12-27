use aura_core::CoreError;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use tracing::error;

/// Contract C1 error envelope: `{"error":{"code":"string","message":"string"}}`.
#[derive(Debug, Serialize)]
pub struct ErrorEnvelope {
    pub error: ErrorBody,
}

#[derive(Debug, Serialize)]
pub struct ErrorBody {
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

impl ApiError {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }
}

impl From<CoreError> for ApiError {
    fn from(err: CoreError) -> Self {
        match err {
            CoreError::Validation(msg) => Self::new(StatusCode::BAD_REQUEST, "bad_request", msg),
            CoreError::EmailTaken => Self::new(
                StatusCode::CONFLICT,
                "email_taken",
                "An account with this email already exists.",
            ),
            CoreError::BadCredentials => Self::new(
                StatusCode::UNAUTHORIZED,
                "bad_credentials",
                "Invalid email or password.",
            ),
            CoreError::Unauthorized => Self::new(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "Authentication required.",
            ),
            CoreError::NotFound => Self::new(StatusCode::NOT_FOUND, "not_found", "Not found."),
            CoreError::BadInvite => {
                Self::new(StatusCode::NOT_FOUND, "bad_invite", "Invalid invite code.")
            }
            CoreError::RoomFull => Self::new(
                StatusCode::CONFLICT,
                "room_full",
                "This room already has 3 participants.",
            ),
            CoreError::NotMember => Self::new(
                StatusCode::FORBIDDEN,
                "not_member",
                "You are not a member of this room.",
            ),
            CoreError::ConsentRequired => Self::new(
                StatusCode::BAD_REQUEST,
                "consent_required",
                "Consent is required before joining the voice room.",
            ),
            CoreError::AlreadyRunning => Self::new(
                StatusCode::CONFLICT,
                "already_running",
                "AURA is already active in this room.",
            ),
            CoreError::ServiceUnavailable(detail) => {
                error!(error = %detail, "downstream agent service unavailable");
                Self::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "agent_unavailable",
                    "Voice agent is currently unavailable.",
                )
            }
            CoreError::Database(detail) | CoreError::Crypto(detail) => {
                error!(error = %detail, "internal server error");
                Self::new(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "Internal server error.",
                )
            }
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = ErrorEnvelope {
            error: ErrorBody {
                code: self.code,
                message: self.message,
            },
        };
        (self.status, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::ApiError;
    use aura_core::CoreError;
    use axum::http::StatusCode;

    #[test]
    fn maps_core_errors_to_contract_c1_codes() {
        let email_taken: ApiError = CoreError::EmailTaken.into();
        assert_eq!(email_taken.status, StatusCode::CONFLICT);
        assert_eq!(email_taken.code, "email_taken");

        let bad_creds: ApiError = CoreError::BadCredentials.into();
        assert_eq!(bad_creds.status, StatusCode::UNAUTHORIZED);
        assert_eq!(bad_creds.code, "bad_credentials");

        let bad_invite: ApiError = CoreError::BadInvite.into();
        assert_eq!(bad_invite.status, StatusCode::NOT_FOUND);
        assert_eq!(bad_invite.code, "bad_invite");

        let room_full: ApiError = CoreError::RoomFull.into();
        assert_eq!(room_full.status, StatusCode::CONFLICT);
        assert_eq!(room_full.code, "room_full");

        let not_member: ApiError = CoreError::NotMember.into();
        assert_eq!(not_member.status, StatusCode::FORBIDDEN);
        assert_eq!(not_member.code, "not_member");

        let consent: ApiError = CoreError::ConsentRequired.into();
        assert_eq!(consent.status, StatusCode::BAD_REQUEST);
        assert_eq!(consent.code, "consent_required");

        let already_running: ApiError = CoreError::AlreadyRunning.into();
        assert_eq!(already_running.status, StatusCode::CONFLICT);
        assert_eq!(already_running.code, "already_running");

        let unavailable: ApiError =
            CoreError::ServiceUnavailable("worker unreachable".to_string()).into();
        assert_eq!(unavailable.status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(unavailable.code, "agent_unavailable");
    }
}
