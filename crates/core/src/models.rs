use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Public user projection matching contract C1 (`id`, `email`, `display_name`).
/// Never includes `password_hash`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    pub display_name: String,
}

/// Public room projection matching contract C1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Room {
    pub id: Uuid,
    pub name: String,
    pub invite_code: String,
    pub owner_id: Uuid,
}
