use crate::{CoreError, User};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row};
use std::time::Duration;
use uuid::Uuid;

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
