use crate::{
    CoreError, Room, RoomSessionInfo, Session, SessionSummary, SummaryContent, SummaryStatus, Turn,
    User,
};
use chrono::{DateTime, Utc};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row};
use std::time::Duration;
use uuid::Uuid;

/// Contract C1: each room holds at most 3 human participants.
pub const MAX_HUMANS_PER_ROOM: i64 = 3;

/// Validates a room name (trimmed, 1..=80 chars).
pub fn validate_room_name(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CoreError::Validation("room name is required".into()));
    }
    if trimmed.chars().count() > 80 {
        return Err(CoreError::Validation(
            "room name must be 80 characters or fewer".into(),
        ));
    }
    Ok(trimmed.to_string())
}

/// Generates an uppercase 8-character invite code derived from a random UUID v4.
pub fn generate_invite_code() -> String {
    let simple = Uuid::new_v4().simple().to_string();
    simple[..8].to_ascii_uppercase()
}

/// Normalizes an invite code for lookup.
pub fn normalize_invite_code(raw: &str) -> Result<String, CoreError> {
    let trimmed = raw.trim().to_ascii_uppercase();
    if trimmed.is_empty() {
        return Err(CoreError::BadInvite);
    }
    Ok(trimmed)
}

/// Connects to PostgreSQL (works with local Postgres or Supabase pooler/direct URL).
pub async fn connect_pool(database_url: &str) -> Result<PgPool, CoreError> {
    PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(10))
        .connect(database_url)
        .await
        .map_err(|err| CoreError::Database(format!("failed to connect to postgres: {err}")))
}

/// Runs migrations from `migrations/0001_init.sql` (relative to workspace root).
pub async fn run_migrations(pool: &PgPool) -> Result<(), CoreError> {
    sqlx::migrate!("../../migrations")
        .run(pool)
        .await
        .map_err(|err| CoreError::Database(format!("failed to run migrations: {err}")))
}

/// Inserts a new user. Maps Postgres unique violation (`23505`) to `CoreError::EmailTaken`.
pub async fn create_user(
    pool: &PgPool,
    email: &str,
    password_hash: &str,
    display_name: &str,
) -> Result<User, CoreError> {
    let row = sqlx::query(
        r#"
        INSERT INTO users (email, password_hash, display_name)
        VALUES ($1, $2, $3)
        RETURNING id, email, display_name
        "#,
    )
    .bind(email)
    .bind(password_hash)
    .bind(display_name)
    .fetch_one(pool)
    .await
    .map_err(|err| {
        if let sqlx::Error::Database(db_err) = &err {
            if db_err.code().as_deref() == Some("23505") {
                return CoreError::EmailTaken;
            }
        }
        CoreError::Database(format!("create_user failed: {err}"))
    })?;

    Ok(User {
        id: row.get("id"),
        email: row.get("email"),
        display_name: row.get("display_name"),
    })
}

/// Looks up a user and their stored argon2 hash by normalized email.
pub async fn find_user_with_password_by_email(
    pool: &PgPool,
    email: &str,
) -> Result<Option<(User, String)>, CoreError> {
    let row = sqlx::query(
        r#"
        SELECT id, email, display_name, password_hash
        FROM users
        WHERE email = $1
        "#,
    )
    .bind(email)
    .fetch_optional(pool)
    .await
    .map_err(|err| CoreError::Database(format!("find_user_by_email failed: {err}")))?;

    Ok(row.map(|r| {
        (
            User {
                id: r.get("id"),
                email: r.get("email"),
                display_name: r.get("display_name"),
            },
            r.get("password_hash"),
        )
    }))
}

/// Looks up a user's public projection by ID.
pub async fn find_user_by_id(pool: &PgPool, id: Uuid) -> Result<Option<User>, CoreError> {
    let row = sqlx::query(
        r#"
        SELECT id, email, display_name
        FROM users
        WHERE id = $1
        "#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(|err| CoreError::Database(format!("find_user_by_id failed: {err}")))?;

    Ok(row.map(|r| User {
        id: r.get("id"),
        email: r.get("email"),
        display_name: r.get("display_name"),
    }))
}

/// Creates a room and adds its owner to `room_members` inside a single transaction.
pub async fn create_room(pool: &PgPool, owner_id: Uuid, name: &str) -> Result<Room, CoreError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|err| CoreError::Database(format!("begin tx failed: {err}")))?;

    let invite_code = generate_invite_code();
    let row = sqlx::query(
        r#"
        INSERT INTO rooms (owner_id, name, invite_code)
        VALUES ($1, $2, $3)
        RETURNING id, name, invite_code, owner_id
        "#,
    )
    .bind(owner_id)
    .bind(name)
    .bind(&invite_code)
    .fetch_one(&mut *tx)
    .await
    .map_err(|err| CoreError::Database(format!("create_room failed: {err}")))?;

    let room = Room {
        id: row.get("id"),
        name: row.get("name"),
        invite_code: row.get("invite_code"),
        owner_id: row.get("owner_id"),
    };

    sqlx::query(
        r#"
        INSERT INTO room_members (room_id, user_id)
        VALUES ($1, $2)
        "#,
    )
    .bind(room.id)
    .bind(owner_id)
    .execute(&mut *tx)
    .await
    .map_err(|err| CoreError::Database(format!("insert room owner failed: {err}")))?;

    tx.commit()
        .await
        .map_err(|err| CoreError::Database(format!("commit tx failed: {err}")))?;

    Ok(room)
}

/// Lists rooms the user is a member of, newest first.
pub async fn list_rooms_for_user(pool: &PgPool, user_id: Uuid) -> Result<Vec<Room>, CoreError> {
    let rows = sqlx::query(
        r#"
        SELECT r.id, r.name, r.invite_code, r.owner_id
        FROM rooms r
        INNER JOIN room_members rm ON rm.room_id = r.id
        WHERE rm.user_id = $1
        ORDER BY r.created_at DESC
        "#,
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    .map_err(|err| CoreError::Database(format!("list_rooms_for_user failed: {err}")))?;

    Ok(rows
        .into_iter()
        .map(|r| Room {
            id: r.get("id"),
            name: r.get("name"),
            invite_code: r.get("invite_code"),
            owner_id: r.get("owner_id"),
        })
        .collect())
}

/// Atomically joins a room by invite code. Locks the room row (`FOR UPDATE`) so
/// concurrent joins cannot exceed `MAX_HUMANS_PER_ROOM` (3).
pub async fn join_room_by_invite(
    pool: &PgPool,
    user_id: Uuid,
    invite_code: &str,
) -> Result<Room, CoreError> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|err| CoreError::Database(format!("begin tx failed: {err}")))?;

    let Some(room_row) = sqlx::query(
        r#"
        SELECT id, name, invite_code, owner_id
        FROM rooms
        WHERE invite_code = $1
        FOR UPDATE
        "#,
    )
    .bind(invite_code)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|err| CoreError::Database(format!("find room by invite failed: {err}")))?
    else {
        return Err(CoreError::BadInvite);
    };

    let room = Room {
        id: room_row.get("id"),
        name: room_row.get("name"),
        invite_code: room_row.get("invite_code"),
        owner_id: room_row.get("owner_id"),
    };

    let already_member: bool = sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1 FROM room_members WHERE room_id = $1 AND user_id = $2
        )
        "#,
    )
    .bind(room.id)
    .bind(user_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|err| CoreError::Database(format!("check membership failed: {err}")))?;

    if !already_member {
        let member_count: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*) FROM room_members WHERE room_id = $1
            "#,
        )
        .bind(room.id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|err| CoreError::Database(format!("count room members failed: {err}")))?;

        if member_count >= MAX_HUMANS_PER_ROOM {
            return Err(CoreError::RoomFull);
        }

        sqlx::query(
            r#"
            INSERT INTO room_members (room_id, user_id)
            VALUES ($1, $2)
            "#,
        )
        .bind(room.id)
        .bind(user_id)
        .execute(&mut *tx)
        .await
        .map_err(|err| CoreError::Database(format!("insert room member failed: {err}")))?;
    }

    tx.commit()
        .await
        .map_err(|err| CoreError::Database(format!("commit tx failed: {err}")))?;

    Ok(room)
}

/// Checks whether `user_id` is a member of `room_id`.
pub async fn is_room_member(
    pool: &PgPool,
    room_id: Uuid,
    user_id: Uuid,
) -> Result<bool, CoreError> {
    sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1 FROM room_members WHERE room_id = $1 AND user_id = $2
        )
        "#,
    )
    .bind(room_id)
    .bind(user_id)
    .fetch_one(pool)
    .await
    .map_err(|err| CoreError::Database(format!("is_room_member failed: {err}")))
}

/// Records participant consent for a room (idempotent).
pub async fn record_consent(pool: &PgPool, room_id: Uuid, user_id: Uuid) -> Result<(), CoreError> {
    sqlx::query(
        r#"
        INSERT INTO consents (room_id, user_id)
        VALUES ($1, $2)
        ON CONFLICT (room_id, user_id) DO NOTHING
        "#,
    )
    .bind(room_id)
    .bind(user_id)
    .execute(pool)
    .await
    .map_err(|err| CoreError::Database(format!("record_consent failed: {err}")))?;
    Ok(())
}

fn map_create_live_session_error(err: sqlx::Error) -> CoreError {
    if let sqlx::Error::Database(db_err) = &err {
        match db_err.code().as_deref() {
            Some("23505") => return CoreError::AlreadyRunning,
            Some("23503") => return CoreError::NotFound,
            _ => {}
        }
    }
    CoreError::Database(format!("create_live_session failed: {err}"))
}

fn session_from_row(row: &sqlx::postgres::PgRow) -> Session {
    Session {
        id: row.get("id"),
        room_id: row.get("room_id"),
        started_at: row.get("started_at"),
        ended_at: row.get("ended_at"),
    }
}

fn decode_summary_content(
    raw: Option<serde_json::Value>,
) -> Result<Option<SummaryContent>, CoreError> {
    raw.map(|value| {
        serde_json::from_value::<SummaryContent>(value)
            .map_err(|err| CoreError::Database(format!("invalid summary content JSON: {err}")))
    })
    .transpose()
}

/// Creates a live session for `room_id`. Maps Postgres `23505` on `one_live_session`
/// to `CoreError::AlreadyRunning`.
pub async fn create_live_session(pool: &PgPool, room_id: Uuid) -> Result<Session, CoreError> {
    let row = sqlx::query(
        r#"
        INSERT INTO sessions (room_id)
        VALUES ($1)
        RETURNING id, room_id, started_at, ended_at
        "#,
    )
    .bind(room_id)
    .fetch_one(pool)
    .await
    .map_err(map_create_live_session_error)?;

    Ok(session_from_row(&row))
}

/// Finds the currently active (`ended_at IS NULL`) session for a room.
pub async fn find_live_session_for_room(
    pool: &PgPool,
    room_id: Uuid,
) -> Result<Option<Session>, CoreError> {
    let row = sqlx::query(
        r#"
        SELECT id, room_id, started_at, ended_at
        FROM sessions
        WHERE room_id = $1 AND ended_at IS NULL
        "#,
    )
    .bind(room_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| CoreError::Database(format!("find_live_session_for_room failed: {err}")))?;

    Ok(row.as_ref().map(session_from_row))
}

/// Finds a session by its ID.
pub async fn find_session_by_id(
    pool: &PgPool,
    session_id: Uuid,
) -> Result<Option<Session>, CoreError> {
    let row = sqlx::query(
        r#"
        SELECT id, room_id, started_at, ended_at
        FROM sessions
        WHERE id = $1
        "#,
    )
    .bind(session_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| CoreError::Database(format!("find_session_by_id failed: {err}")))?;

    Ok(row.as_ref().map(session_from_row))
}

/// Lists sessions for a room, newest first, including each session's summary status.
pub async fn list_sessions_for_room(
    pool: &PgPool,
    room_id: Uuid,
) -> Result<Vec<RoomSessionInfo>, CoreError> {
    let rows = sqlx::query(
        r#"
        SELECT s.id, s.room_id, s.started_at, s.ended_at, sum.status AS summary_status
        FROM sessions s
        LEFT JOIN summaries sum ON sum.session_id = s.id
        WHERE s.room_id = $1
        ORDER BY s.started_at DESC
        "#,
    )
    .bind(room_id)
    .fetch_all(pool)
    .await
    .map_err(|err| CoreError::Database(format!("list_sessions_for_room failed: {err}")))?;

    let mut sessions = Vec::with_capacity(rows.len());
    for row in rows {
        let raw_status: Option<String> = row.get("summary_status");
        let summary_status = raw_status
            .map(|status| status.parse::<SummaryStatus>())
            .transpose()?;
        sessions.push(RoomSessionInfo {
            id: row.get("id"),
            room_id: row.get("room_id"),
            started_at: row.get("started_at"),
            ended_at: row.get("ended_at"),
            summary_status,
        });
    }
    Ok(sessions)
}

/// Marks a session as ended if not already ended (idempotent).
pub async fn end_session(pool: &PgPool, session_id: Uuid) -> Result<Option<Session>, CoreError> {
    let row = sqlx::query(
        r#"
        UPDATE sessions
        SET ended_at = COALESCE(ended_at, now())
        WHERE id = $1
        RETURNING id, room_id, started_at, ended_at
        "#,
    )
    .bind(session_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| CoreError::Database(format!("end_session failed: {err}")))?;

    Ok(row.as_ref().map(session_from_row))
}

/// Inserts a finalized turn idempotently (`ON CONFLICT (session_id, seq) DO NOTHING`).
#[allow(clippy::too_many_arguments)]
pub async fn insert_turn(
    pool: &PgPool,
    id: Uuid,
    session_id: Uuid,
    seq: i64,
    speaker_id: Option<Uuid>,
    text: &str,
    started_at: DateTime<Utc>,
    interrupted: bool,
) -> Result<(), CoreError> {
    sqlx::query(
        r#"
        INSERT INTO turns (id, session_id, seq, speaker_id, text, started_at, interrupted)
        VALUES ($1, $2, $3, $4, $5, $6, $7)
        ON CONFLICT (session_id, seq) DO NOTHING
        "#,
    )
    .bind(id)
    .bind(session_id)
    .bind(seq)
    .bind(speaker_id)
    .bind(text)
    .bind(started_at)
    .bind(interrupted)
    .execute(pool)
    .await
    .map_err(|err| CoreError::Database(format!("insert_turn failed: {err}")))?;

    Ok(())
}

/// Lists all saved turns for a session in ascending `seq` order.
pub async fn list_turns_for_session(
    pool: &PgPool,
    session_id: Uuid,
) -> Result<Vec<Turn>, CoreError> {
    let rows = sqlx::query(
        r#"
        SELECT
            t.id,
            t.session_id,
            t.seq,
            t.speaker_id,
            COALESCE(u.display_name, 'AURA') AS speaker_name,
            t.text,
            t.started_at,
            t.interrupted
        FROM turns t
        LEFT JOIN users u ON u.id = t.speaker_id
        WHERE t.session_id = $1
        ORDER BY t.seq ASC
        "#,
    )
    .bind(session_id)
    .fetch_all(pool)
    .await
    .map_err(|err| CoreError::Database(format!("list_turns_for_session failed: {err}")))?;

    Ok(rows
        .into_iter()
        .map(|row| Turn {
            id: row.get("id"),
            session_id: row.get("session_id"),
            seq: row.get("seq"),
            speaker_id: row.get("speaker_id"),
            speaker_name: row.get("speaker_name"),
            text: row.get("text"),
            started_at: row.get("started_at"),
            interrupted: row.get("interrupted"),
        })
        .collect())
}

/// Inserts a `pending` summary row if none exists yet. Returns `true` only when newly inserted
/// so concurrent callers never spawn duplicate summary tasks.
pub async fn upsert_summary_pending(pool: &PgPool, session_id: Uuid) -> Result<bool, CoreError> {
    let row = sqlx::query(
        r#"
        INSERT INTO summaries (session_id, status, content)
        VALUES ($1, 'pending', NULL)
        ON CONFLICT (session_id) DO NOTHING
        RETURNING session_id
        "#,
    )
    .bind(session_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| CoreError::Database(format!("upsert_summary_pending failed: {err}")))?;

    Ok(row.is_some())
}

/// Transitions a `failed` summary back to `pending`. Returns `true` only if transitioned.
pub async fn requeue_failed_summary(pool: &PgPool, session_id: Uuid) -> Result<bool, CoreError> {
    let row = sqlx::query(
        r#"
        UPDATE summaries
        SET status = 'pending', content = NULL
        WHERE session_id = $1 AND status = 'failed'
        RETURNING session_id
        "#,
    )
    .bind(session_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| CoreError::Database(format!("requeue_failed_summary failed: {err}")))?;

    Ok(row.is_some())
}

/// Persists a completed structured summary (`status = 'ready'`).
pub async fn set_summary_ready(
    pool: &PgPool,
    session_id: Uuid,
    content: &SummaryContent,
) -> Result<(), CoreError> {
    let content_json = serde_json::to_value(content)
        .map_err(|err| CoreError::Database(format!("serialize summary content failed: {err}")))?;

    sqlx::query(
        r#"
        INSERT INTO summaries (session_id, status, content)
        VALUES ($1, 'ready', $2)
        ON CONFLICT (session_id) DO UPDATE
        SET status = 'ready', content = EXCLUDED.content
        "#,
    )
    .bind(session_id)
    .bind(content_json)
    .execute(pool)
    .await
    .map_err(|err| CoreError::Database(format!("set_summary_ready failed: {err}")))?;

    Ok(())
}

/// Marks summary generation as failed (`status = 'failed'`).
pub async fn set_summary_failed(pool: &PgPool, session_id: Uuid) -> Result<(), CoreError> {
    sqlx::query(
        r#"
        INSERT INTO summaries (session_id, status, content)
        VALUES ($1, 'failed', NULL)
        ON CONFLICT (session_id) DO UPDATE
        SET status = 'failed', content = NULL
        "#,
    )
    .bind(session_id)
    .execute(pool)
    .await
    .map_err(|err| CoreError::Database(format!("set_summary_failed failed: {err}")))?;

    Ok(())
}

/// Fetches the summary record for a session if one exists.
pub async fn find_summary_for_session(
    pool: &PgPool,
    session_id: Uuid,
) -> Result<Option<SessionSummary>, CoreError> {
    let row = sqlx::query(
        r#"
        SELECT session_id, status, content
        FROM summaries
        WHERE session_id = $1
        "#,
    )
    .bind(session_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| CoreError::Database(format!("find_summary_for_session failed: {err}")))?;

    let Some(row) = row else {
        return Ok(None);
    };

    let raw_status: String = row.get("status");
    let status = raw_status.parse::<SummaryStatus>()?;
    let raw_content: Option<serde_json::Value> = row.get("content");
    let content = decode_summary_content(raw_content)?;

    Ok(Some(SessionSummary {
        session_id: row.get("session_id"),
        status,
        content,
    }))
}

#[cfg(test)]
mod tests {
    use super::{
        decode_summary_content, generate_invite_code, map_create_live_session_error,
        normalize_invite_code, validate_room_name,
    };
    use crate::CoreError;
    use sqlx::error::DatabaseError;
    use std::borrow::Cow;
    use std::error::Error;
    use std::fmt;

    #[derive(Debug)]
    struct FakePgError {
        code: String,
    }

    impl fmt::Display for FakePgError {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "fake pg error {}", self.code)
        }
    }

    impl Error for FakePgError {}

    impl DatabaseError for FakePgError {
        fn message(&self) -> &str {
            "fake error"
        }

        fn code(&self) -> Option<Cow<'_, str>> {
            Some(Cow::Borrowed(&self.code))
        }

        fn as_error(&self) -> &(dyn Error + Send + Sync + 'static) {
            self
        }

        fn as_error_mut(&mut self) -> &mut (dyn Error + Send + Sync + 'static) {
            self
        }

        fn into_error(self: Box<Self>) -> Box<dyn Error + Send + Sync + 'static> {
            self
        }

        fn kind(&self) -> sqlx::error::ErrorKind {
            sqlx::error::ErrorKind::Other
        }
    }

    #[test]
    fn validates_room_names() {
        assert!(validate_room_name("   ").is_err());
        assert_eq!(
            validate_room_name("  Design Sync  ").expect("valid"),
            "Design Sync"
        );
        assert!(validate_room_name(&"a".repeat(81)).is_err());
    }

    #[test]
    fn generates_and_normalizes_invite_codes() {
        let code = generate_invite_code();
        assert_eq!(code.len(), 8);
        assert!(code
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_lowercase()));
        assert_eq!(
            normalize_invite_code("  ab12cd34 ").expect("valid"),
            "AB12CD34"
        );
        assert!(normalize_invite_code("   ").is_err());
    }

    #[test]
    fn maps_create_live_session_constraint_errors() {
        let unique_err = sqlx::Error::Database(Box::new(FakePgError {
            code: "23505".to_string(),
        }));
        assert!(matches!(
            map_create_live_session_error(unique_err),
            CoreError::AlreadyRunning
        ));

        let fk_err = sqlx::Error::Database(Box::new(FakePgError {
            code: "23503".to_string(),
        }));
        assert!(matches!(
            map_create_live_session_error(fk_err),
            CoreError::NotFound
        ));

        let other_err = sqlx::Error::Database(Box::new(FakePgError {
            code: "42P01".to_string(),
        }));
        assert!(matches!(
            map_create_live_session_error(other_err),
            CoreError::Database(_)
        ));
    }

    #[test]
    fn decodes_summary_content_from_jsonb_value() {
        assert_eq!(decode_summary_content(None).expect("none"), None);

        let valid = serde_json::json!({
            "summary": "Discussed launch.",
            "topics": ["Launch"],
            "decisions": ["Ship Friday"],
            "action_items": ["Update docs"]
        });
        let decoded = decode_summary_content(Some(valid))
            .expect("valid")
            .expect("some");
        assert_eq!(decoded.summary, "Discussed launch.");
        assert_eq!(decoded.action_items[0].owner, None);
        assert_eq!(decoded.action_items[0].task, "Update docs");

        let invalid = serde_json::json!({ "topics": ["Missing summary field"] });
        assert!(matches!(
            decode_summary_content(Some(invalid)),
            Err(CoreError::Database(_))
        ));
    }
}
