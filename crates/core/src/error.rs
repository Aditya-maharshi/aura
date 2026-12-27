use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("validation error: {0}")]
    Validation(String),
    #[error("email is already registered")]
    EmailTaken,
    #[error("invalid email or password")]
    BadCredentials,
    #[error("unauthorized")]
    Unauthorized,
    #[error("not found")]
    NotFound,
    #[error("invalid invite code")]
    BadInvite,
    #[error("room is full")]
    RoomFull,
    #[error("not a member of this room")]
    NotMember,
    #[error("consent is required before joining")]
    ConsentRequired,
    #[error("agent session is already running")]
    AlreadyRunning,
    #[error("service unavailable: {0}")]
    ServiceUnavailable(String),
    #[error("internal database error: {0}")]
    Database(String),
    #[error("crypto error: {0}")]
    Crypto(String),
}
