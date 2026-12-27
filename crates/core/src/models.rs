use crate::CoreError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use std::str::FromStr;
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

/// Voice session lifecycle record (`sessions` table).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub id: Uuid,
    pub room_id: Uuid,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
}

/// Post-call summary generation status (`summaries.status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SummaryStatus {
    Pending,
    Ready,
    Failed,
}

impl SummaryStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Ready => "ready",
            Self::Failed => "failed",
        }
    }
}

impl FromStr for SummaryStatus {
    type Err = CoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "pending" => Ok(Self::Pending),
            "ready" => Ok(Self::Ready),
            "failed" => Ok(Self::Failed),
            other => Err(CoreError::Database(format!(
                "unknown summary status: {other}"
            ))),
        }
    }
}

/// Structured action item within a post-call summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionItem {
    #[serde(default)]
    pub owner: Option<String>,
    pub task: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ActionItemOrString {
    Structured(ActionItem),
    Plain(String),
}

fn deserialize_action_items<'de, D>(deserializer: D) -> Result<Vec<ActionItem>, D::Error>
where
    D: Deserializer<'de>,
{
    let raw = Option::<Vec<ActionItemOrString>>::deserialize(deserializer)?;
    Ok(raw
        .unwrap_or_default()
        .into_iter()
        .map(|item| match item {
            ActionItemOrString::Structured(structured) => structured,
            ActionItemOrString::Plain(task) => ActionItem { owner: None, task },
        })
        .collect())
}

/// Structured post-call summary payload stored in `summaries.content`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SummaryContent {
    pub summary: String,
    #[serde(default)]
    pub topics: Vec<String>,
    #[serde(default)]
    pub decisions: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_action_items")]
    pub action_items: Vec<ActionItem>,
}

/// Contract C1 `GET /api/v1/sessions/:id/summary` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub session_id: Uuid,
    pub status: SummaryStatus,
    pub content: Option<SummaryContent>,
}

/// Contract C1 `GET /api/v1/sessions/:id/transcript` turn item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Turn {
    pub id: Uuid,
    pub session_id: Uuid,
    pub seq: i64,
    pub speaker_id: Option<Uuid>,
    pub speaker_name: String,
    pub text: String,
    pub started_at: DateTime<Utc>,
    pub interrupted: bool,
}

/// Room session listing item (`GET /api/v1/rooms/:id/sessions`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomSessionInfo {
    pub id: Uuid,
    pub room_id: Uuid,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub summary_status: Option<SummaryStatus>,
}

#[cfg(test)]
mod tests {
    use super::{
        ActionItem, RoomSessionInfo, Session, SessionSummary, SummaryContent, SummaryStatus, Turn,
    };
    use chrono::Utc;
    use uuid::Uuid;

    #[test]
    fn summary_status_round_trips_strings_and_json() {
        for (status, text) in [
            (SummaryStatus::Pending, "pending"),
            (SummaryStatus::Ready, "ready"),
            (SummaryStatus::Failed, "failed"),
        ] {
            assert_eq!(status.as_str(), text);
            assert_eq!(text.parse::<SummaryStatus>().expect("valid"), status);
            let json = serde_json::to_string(&status).expect("serialize");
            assert_eq!(json, format!("\"{text}\""));
            let parsed: SummaryStatus = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(parsed, status);
        }

        assert!("unknown".parse::<SummaryStatus>().is_err());
    }

    #[test]
    fn summary_content_normalizes_plain_and_structured_action_items() {
        let raw = r#"{
            "summary": "Team reviewed TG4.",
            "topics": ["Transcripts", "Summaries"],
            "decisions": ["Use Gemini JSON mode"],
            "action_items": [
                {"owner": "Alice", "task": "Ship backend"},
                "Verify frontend polling"
            ]
        }"#;

        let parsed: SummaryContent = serde_json::from_str(raw).expect("valid summary JSON");
        assert_eq!(parsed.summary, "Team reviewed TG4.");
        assert_eq!(parsed.topics, vec!["Transcripts", "Summaries"]);
        assert_eq!(parsed.decisions, vec!["Use Gemini JSON mode"]);
        assert_eq!(
            parsed.action_items,
            vec![
                ActionItem {
                    owner: Some("Alice".to_string()),
                    task: "Ship backend".to_string(),
                },
                ActionItem {
                    owner: None,
                    task: "Verify frontend polling".to_string(),
                },
            ]
        );

        let reserialized = serde_json::to_value(&parsed).expect("serialize");
        assert_eq!(
            reserialized["action_items"][1]["owner"],
            serde_json::Value::Null
        );
        assert_eq!(
            reserialized["action_items"][1]["task"],
            "Verify frontend polling"
        );
    }

    #[test]
    fn summary_content_defaults_missing_or_null_lists() {
        let raw = r#"{"summary": "Short call.", "action_items": null}"#;
        let parsed: SummaryContent = serde_json::from_str(raw).expect("valid minimal JSON");
        assert_eq!(parsed.summary, "Short call.");
        assert!(parsed.topics.is_empty());
        assert!(parsed.decisions.is_empty());
        assert!(parsed.action_items.is_empty());
    }

    #[test]
    fn session_turn_and_summary_serialize_rfc3339_timestamps() {
        let now = Utc::now();
        let session = Session {
            id: Uuid::new_v4(),
            room_id: Uuid::new_v4(),
            started_at: now,
            ended_at: None,
        };
        let session_json = serde_json::to_value(&session).expect("serialize session");
        assert!(session_json["started_at"].is_string());
        assert!(session_json["ended_at"].is_null());

        let turn = Turn {
            id: Uuid::new_v4(),
            session_id: session.id,
            seq: 1,
            speaker_id: None,
            speaker_name: "AURA".to_string(),
            text: "Hello!".to_string(),
            started_at: now,
            interrupted: true,
        };
        let turn_json = serde_json::to_value(&turn).expect("serialize turn");
        assert_eq!(turn_json["speaker_name"], "AURA");
        assert_eq!(turn_json["interrupted"], true);

        let summary = SessionSummary {
            session_id: session.id,
            status: SummaryStatus::Pending,
            content: None,
        };
        let summary_json = serde_json::to_value(&summary).expect("serialize summary");
        assert_eq!(summary_json["status"], "pending");

        let info = RoomSessionInfo {
            id: session.id,
            room_id: session.room_id,
            started_at: now,
            ended_at: Some(now),
            summary_status: Some(SummaryStatus::Ready),
        };
        let info_json = serde_json::to_value(&info).expect("serialize info");
        assert_eq!(info_json["summary_status"], "ready");
    }
}
