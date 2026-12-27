use aura_core::{db, SummaryContent, Turn};
use aura_providers::gemini::{generate_gemini_content, GeminiConfig};
use aura_providers::llm::{ChatMessage, ChatRole};
use aura_providers::ProviderError;
use sqlx::PgPool;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};
use uuid::Uuid;

const SUMMARY_SYSTEM_INSTRUCTION: &str = "\
You are summarizing a voice room conversation transcript that may include multiple human participants and AURA (the AI assistant). \
Return a JSON object with this exact schema: \
{\"summary\": string, \"topics\": string[], \"decisions\": string[], \"action_items\": [{\"owner\": string | null, \"task\": string}]}. \
Be concise, factual, and grounded only in the transcript. \
If there are no decisions or action items, return empty arrays.";

/// Spawns a background task to generate and persist the post-call summary for `session_id`.
/// Callers should only spawn this when `db::upsert_summary_pending` or
/// `db::requeue_failed_summary` returned `true`.
pub fn spawn_summary_task(
    pool: PgPool,
    session_id: Uuid,
    llm_api_key: Option<String>,
    llm_model: String,
    cancel: CancellationToken,
) {
    tokio::spawn(async move {
        generate_summary_for_session(
            &pool,
            session_id,
            llm_api_key.as_deref(),
            &llm_model,
            cancel,
        )
        .await;
    });
}

/// Loads saved turns for `session_id` and persists either a `ready` or `failed` summary.
pub async fn generate_summary_for_session(
    pool: &PgPool,
    session_id: Uuid,
    llm_api_key: Option<&str>,
    llm_model: &str,
    cancel: CancellationToken,
) {
    let turns = match db::list_turns_for_session(pool, session_id).await {
        Ok(turns) => turns,
        Err(err) => {
            error!(session_id = %session_id, error = %err, "failed to load turns for summary");
            mark_failed_best_effort(pool, session_id).await;
            return;
        }
    };

    if turns.is_empty() {
        let content = empty_session_summary();
        match db::set_summary_ready(pool, session_id, &content).await {
            Ok(()) => info!(
                session_id = %session_id,
                turn_count = 0,
                status = "ready",
                "saved deterministic summary for empty session"
            ),
            Err(err) => {
                error!(session_id = %session_id, error = %err, "failed to save empty session summary");
                mark_failed_best_effort(pool, session_id).await;
            }
        }
        return;
    }

    let Some(api_key) = llm_api_key.map(str::trim).filter(|k| !k.is_empty()) else {
        warn!(
            session_id = %session_id,
            turn_count = turns.len(),
            "LLM_API_KEY is not configured; marking summary failed"
        );
        mark_failed_best_effort(pool, session_id).await;
        return;
    };

    let messages = build_summary_prompt(&turns);
    let mut cfg = GeminiConfig::new(api_key, llm_model);
    cfg.system_instruction = Some(SUMMARY_SYSTEM_INSTRUCTION.to_string());
    cfg.disable_thinking = true;

    let raw_response = match call_gemini_with_retry(cfg, messages, session_id, &cancel).await {
        Ok(raw) => raw,
        Err(err) => {
            warn!(
                session_id = %session_id,
                turn_count = turns.len(),
                error = %err,
                "post-call summary LLM generation failed"
            );
            mark_failed_best_effort(pool, session_id).await;
            return;
        }
    };

    let content = match parse_summary_content(&raw_response) {
        Ok(parsed) => parsed,
        Err(err) => {
            warn!(
                session_id = %session_id,
                turn_count = turns.len(),
                error = %err,
                "post-call summary JSON parsing failed"
            );
            mark_failed_best_effort(pool, session_id).await;
            return;
        }
    };

    match db::set_summary_ready(pool, session_id, &content).await {
        Ok(()) => info!(
            session_id = %session_id,
            turn_count = turns.len(),
            status = "ready",
            "post-call summary persisted"
        ),
        Err(err) => {
            error!(session_id = %session_id, error = %err, "failed to persist ready summary");
            mark_failed_best_effort(pool, session_id).await;
        }
    }
}

async fn mark_failed_best_effort(pool: &PgPool, session_id: Uuid) {
    if let Err(err) = db::set_summary_failed(pool, session_id).await {
        error!(session_id = %session_id, error = %err, "failed to mark summary as failed");
    }
}

async fn call_gemini_with_retry(
    cfg: GeminiConfig,
    messages: Vec<ChatMessage>,
    session_id: Uuid,
    cancel: &CancellationToken,
) -> Result<String, ProviderError> {
    let mut cfg = Some(cfg);
    for attempt in 0..2 {
        let attempt_cfg = match attempt {
            0 => {
                let c = cfg.as_ref().ok_or_else(|| {
                    ProviderError::Unavailable("missing Gemini config".to_string())
                })?;
                let mut cloned = GeminiConfig::new(c.api_key.clone(), c.model.clone());
                cloned.system_instruction = c.system_instruction.clone();
                cloned.disable_thinking = c.disable_thinking;
                cloned
            }
            _ => cfg
                .take()
                .ok_or_else(|| ProviderError::Unavailable("missing Gemini config".to_string()))?,
        };

        match generate_gemini_content(attempt_cfg, messages.clone(), true, cancel.clone()).await {
            Ok(raw) => return Ok(raw),
            Err(err)
                if attempt == 0 && !cancel.is_cancelled() && is_retryable_provider_error(&err) =>
            {
                warn!(
                    session_id = %session_id,
                    error = %err,
                    "transient summary LLM error; retrying once"
                );
            }
            Err(err) => return Err(err),
        }
    }

    Err(ProviderError::Unavailable(
        "summary generation exhausted retries".to_string(),
    ))
}

/// Contract C5: retry once on transient provider failures; never retry `InvalidResponse`.
pub fn is_retryable_provider_error(err: &ProviderError) -> bool {
    matches!(
        err,
        ProviderError::Timeout(_) | ProviderError::Unavailable(_) | ProviderError::RateLimited(_)
    )
}

/// Deterministic summary stored for sessions that ended with zero recorded turns.
pub fn empty_session_summary() -> SummaryContent {
    SummaryContent {
        summary: "No conversation was recorded during this session.".to_string(),
        topics: Vec::new(),
        decisions: Vec::new(),
        action_items: Vec::new(),
    }
}

/// Formats persisted turns into a user prompt for Gemini summary generation.
pub fn build_summary_prompt(turns: &[Turn]) -> Vec<ChatMessage> {
    let mut lines = Vec::with_capacity(turns.len() + 2);
    lines.push(
        "Summarize the following voice room transcript into the requested JSON structure."
            .to_string(),
    );
    lines.push(String::new());

    for turn in turns {
        let interrupted_tag = if turn.interrupted {
            " [interrupted]"
        } else {
            ""
        };
        lines.push(format!(
            "[{}] {}{}: {}",
            turn.seq, turn.speaker_name, interrupted_tag, turn.text
        ));
    }

    vec![ChatMessage {
        role: ChatRole::User,
        text: lines.join("\n"),
    }]
}

/// Parses and validates Gemini's JSON summary response.
pub fn parse_summary_content(raw: &str) -> Result<SummaryContent, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty summary JSON".to_string());
    }

    let parsed: SummaryContent =
        serde_json::from_str(trimmed).map_err(|err| format!("invalid summary JSON: {err}"))?;
    if parsed.summary.trim().is_empty() {
        return Err("summary field must not be empty".to_string());
    }

    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::{
        build_summary_prompt, empty_session_summary, is_retryable_provider_error,
        parse_summary_content,
    };
    use aura_core::{ActionItem, Turn};
    use aura_providers::llm::ChatRole;
    use aura_providers::ProviderError;
    use chrono::Utc;
    use uuid::Uuid;

    #[test]
    fn empty_session_summary_is_deterministic() {
        let content = empty_session_summary();
        assert!(!content.summary.is_empty());
        assert!(content.topics.is_empty());
        assert!(content.decisions.is_empty());
        assert!(content.action_items.is_empty());
    }

    #[test]
    fn build_summary_prompt_formats_turns_in_order() {
        let session_id = Uuid::new_v4();
        let now = Utc::now();
        let turns = vec![
            Turn {
                id: Uuid::new_v4(),
                session_id,
                seq: 1,
                speaker_id: Some(Uuid::new_v4()),
                speaker_name: "Alice".to_string(),
                text: "Let's ship TG4 today.".to_string(),
                started_at: now,
                interrupted: false,
            },
            Turn {
                id: Uuid::new_v4(),
                session_id,
                seq: 2,
                speaker_id: None,
                speaker_name: "AURA".to_string(),
                text: "Sounds good, I can".to_string(),
                started_at: now,
                interrupted: true,
            },
        ];

        let messages = build_summary_prompt(&turns);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].role, ChatRole::User);
        assert!(messages[0]
            .text
            .contains("[1] Alice: Let's ship TG4 today."));
        assert!(messages[0]
            .text
            .contains("[2] AURA [interrupted]: Sounds good, I can"));
    }

    #[test]
    fn parse_summary_content_accepts_valid_and_normalizes_action_items() {
        let raw = r#"{
            "summary": "The team aligned on TG4 delivery.",
            "topics": ["TG4"],
            "decisions": ["Ship post-call summaries"],
            "action_items": [
                {"owner": "Alice", "task": "Run tests"},
                "Review PR"
            ]
        }"#;

        let parsed = parse_summary_content(raw).expect("valid summary");
        assert_eq!(parsed.summary, "The team aligned on TG4 delivery.");
        assert_eq!(parsed.topics, vec!["TG4"]);
        assert_eq!(parsed.decisions, vec!["Ship post-call summaries"]);
        assert_eq!(
            parsed.action_items,
            vec![
                ActionItem {
                    owner: Some("Alice".to_string()),
                    task: "Run tests".to_string(),
                },
                ActionItem {
                    owner: None,
                    task: "Review PR".to_string(),
                },
            ]
        );
    }

    #[test]
    fn parse_summary_content_rejects_malformed_or_blank_summary() {
        assert!(parse_summary_content("").is_err());
        assert!(parse_summary_content("{bad json").is_err());
        assert!(parse_summary_content(r#"{"summary":"   "}"#).is_err());
    }

    #[test]
    fn retry_policy_retries_transient_errors_only() {
        assert!(is_retryable_provider_error(&ProviderError::Timeout(
            "timed out".to_string()
        )));
        assert!(is_retryable_provider_error(&ProviderError::Unavailable(
            "503".to_string()
        )));
        assert!(is_retryable_provider_error(&ProviderError::RateLimited(
            "429".to_string()
        )));
        assert!(!is_retryable_provider_error(
            &ProviderError::InvalidResponse("bad json".to_string())
        ));
    }
}
