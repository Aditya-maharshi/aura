use crate::{CoreError, Room, User};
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

#[cfg(test)]
mod tests {
    use super::{generate_invite_code, normalize_invite_code, validate_room_name};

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
}
