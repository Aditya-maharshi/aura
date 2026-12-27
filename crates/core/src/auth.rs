use crate::CoreError;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use chrono::Utc;
use jsonwebtoken::{decode, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const MIN_PASSWORD_LEN: usize = 8;
pub const SESSION_TTL_SECS: i64 = 24 * 60 * 60;

/// Normalizes an email address (trimmed + lowercased) and checks minimal format.
pub fn normalize_email(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim().to_ascii_lowercase();
    let Some((local, domain)) = trimmed.split_once('@') else {
        return Err(CoreError::Validation("invalid email address".into()));
    };
    if local.is_empty() || domain.is_empty() || !domain.contains('.') || trimmed.contains(' ') {
        return Err(CoreError::Validation("invalid email address".into()));
    }
    Ok(trimmed)
}

/// Validates minimum password length per contract C1.
pub fn validate_password(password: &str) -> Result<(), CoreError> {
    if password.chars().count() < MIN_PASSWORD_LEN {
        return Err(CoreError::Validation(format!(
            "password must be at least {MIN_PASSWORD_LEN} characters"
        )));
    }
    Ok(())
}

/// Validates a non-empty display name.
pub fn validate_display_name(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::Validation("display_name is required".into()));
    }
    if trimmed.chars().count() > 80 {
        return Err(CoreError::Validation(
            "display_name must be 80 characters or fewer".into(),
        ));
    }
    Ok(trimmed.to_string())
}

/// Hashes a password with argon2id on a blocking worker thread so the Tokio
/// async runtime is never stalled by CPU-heavy hashing.
pub async fn hash_password(password: String) -> Result<String, CoreError> {
    tokio::task::spawn_blocking(move || {
        let salt = SaltString::generate(&mut OsRng);
        Argon2::default()
            .hash_password(password.as_bytes(), &salt)
            .map(|h| h.to_string())
            .map_err(|err| CoreError::Crypto(format!("argon2 hash failed: {err}")))
    })
    .await
    .map_err(|err| CoreError::Crypto(format!("hash task join failed: {err}")))?
}

/// Verifies a plaintext password against a stored argon2 PHC hash string.
pub async fn verify_password(password: String, stored_hash: String) -> Result<bool, CoreError> {
    tokio::task::spawn_blocking(move || {
        let parsed = PasswordHash::new(&stored_hash)
            .map_err(|err| CoreError::Crypto(format!("invalid stored password hash: {err}")))?;
        Ok(Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok())
    })
    .await
    .map_err(|err| CoreError::Crypto(format!("verify task join failed: {err}")))?
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SessionClaims {
    sub: Uuid,
    iat: i64,
    exp: i64,
}

/// Signs an HttpOnly session token (HS256 JWT) for `user_id`.
pub fn sign_session_token(user_id: Uuid, secret: &str) -> Result<String, CoreError> {
    let now = Utc::now().timestamp();
    let claims = SessionClaims {
        sub: user_id,
        iat: now,
        exp: now + SESSION_TTL_SECS,
    };
    encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(secret.as_bytes()),
    )
    .map_err(|err| CoreError::Crypto(format!("failed to sign session token: {err}")))
}

/// Verifies a session token and returns the authenticated user ID.
pub fn verify_session_token(token: &str, secret: &str) -> Result<Uuid, CoreError> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.validate_exp = true;
    let data = decode::<SessionClaims>(
        token,
        &DecodingKey::from_secret(secret.as_bytes()),
        &validation,
    )
    .map_err(|_| CoreError::Unauthorized)?;
    Ok(data.claims.sub)
}

#[cfg(test)]
mod tests {
    use super::{
        hash_password, normalize_email, sign_session_token, validate_display_name,
        validate_password, verify_password, verify_session_token,
    };
    use uuid::Uuid;

    #[test]
    fn normalizes_valid_emails_and_rejects_bad_ones() {
        assert_eq!(
            normalize_email("  Alice@Example.COM ").expect("valid"),
            "alice@example.com"
        );
        assert!(normalize_email("not-an-email").is_err());
        assert!(normalize_email("@example.com").is_err());
        assert!(normalize_email("alice@localhost").is_err());
        assert!(normalize_email("a b@example.com").is_err());
    }

    #[test]
    fn validates_password_and_display_name() {
        assert!(validate_password("short").is_err());
        assert!(validate_password("12345678").is_ok());
        assert!(validate_display_name("   ").is_err());
        assert_eq!(validate_display_name("  Alice  ").expect("valid"), "Alice");
    }

    #[tokio::test]
    async fn argon2_hash_and_verify_roundtrip() {
        let hash = hash_password("correct-horse-battery".to_string())
            .await
            .expect("hash should succeed");
        assert!(hash.starts_with("$argon2"));
        assert!(
            verify_password("correct-horse-battery".to_string(), hash.clone())
                .await
                .expect("verify should succeed")
        );
        assert!(!verify_password("wrong-password".to_string(), hash)
            .await
            .expect("verify should succeed"));
    }

    #[test]
    fn session_token_roundtrip_and_wrong_secret_rejected() {
        let user_id = Uuid::new_v4();
        let token = sign_session_token(user_id, "test-session-secret").expect("sign ok");
        let parsed = verify_session_token(&token, "test-session-secret").expect("verify ok");
        assert_eq!(parsed, user_id);
        assert!(verify_session_token(&token, "wrong-secret").is_err());
    }
}
