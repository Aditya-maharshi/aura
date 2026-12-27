use crate::llm::{ChatMessage, ChatRole, LlmStreamHandle};
use crate::ProviderError;
use futures_util::StreamExt;
use reqwest::header::{HeaderValue, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info};

const GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta/models";
const DEFAULT_GEMINI_MODEL: &str = "gemini-2.5-flash";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const GENERATE_TIMEOUT: Duration = Duration::from_secs(30);
const CHUNK_TIMEOUT: Duration = Duration::from_secs(15);
const CHUNK_QUEUE_CAPACITY: usize = 64;

/// Configuration for Google Gemini REST SSE streaming (`streamGenerateContent`).
pub struct GeminiConfig {
    pub api_key: String,
    pub model: String,
    pub system_instruction: Option<String>,
    pub disable_thinking: bool,
}

impl fmt::Debug for GeminiConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeminiConfig")
            .field("api_key", &"[REDACTED]")
            .field("model", &self.model)
            .field("has_system_instruction", &self.system_instruction.is_some())
            .field("disable_thinking", &self.disable_thinking)
            .finish()
    }
}

impl GeminiConfig {
    pub fn new(api_key: impl Into<String>, model: impl Into<String>) -> Self {
        let model = model.into();
        let resolved_model = if model.trim().is_empty() {
            DEFAULT_GEMINI_MODEL.to_string()
        } else {
            model
        };
        Self {
            api_key: api_key.into(),
            model: resolved_model,
            system_instruction: None,
            disable_thinking: true,
        }
    }
}

/// Builds the Gemini `streamGenerateContent?alt=sse` endpoint URL.
pub fn build_gemini_url(model: &str) -> String {
    format!("{GEMINI_BASE_URL}/{model}:streamGenerateContent?alt=sse")
}

/// Builds the Gemini `generateContent` endpoint URL for non-streaming calls.
pub fn build_generate_url(model: &str) -> String {
    format!("{GEMINI_BASE_URL}/{model}:generateContent")
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GenerateContentRequest {
    contents: Vec<Content>,
    #[serde(skip_serializing_if = "Option::is_none")]
    system_instruction: Option<Content>,
    #[serde(skip_serializing_if = "Option::is_none")]
    generation_config: Option<GenerationConfig>,
}

#[derive(Debug, Serialize)]
struct Content {
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<&'static str>,
    parts: Vec<RequestPart>,
}

#[derive(Debug, Serialize)]
struct RequestPart {
    text: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GenerationConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking_config: Option<ThinkingConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_mime_type: Option<&'static str>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ThinkingConfig {
    thinking_budget: u32,
}

/// Serializes chat messages and system instruction into a Gemini request payload.
pub fn build_request_json(
    config: &GeminiConfig,
    messages: &[ChatMessage],
) -> Result<String, ProviderError> {
    build_generate_request_json(config, messages, false)
}

/// Serializes chat messages and system instruction into a Gemini request payload,
/// optionally enabling JSON mode (`responseMimeType: "application/json"`).
pub fn build_generate_request_json(
    config: &GeminiConfig,
    messages: &[ChatMessage],
    json_mode: bool,
) -> Result<String, ProviderError> {
    let contents = messages
        .iter()
        .map(|msg| Content {
            role: Some(match msg.role {
                ChatRole::User => "user",
                ChatRole::Model => "model",
            }),
            parts: vec![RequestPart {
                text: msg.text.clone(),
            }],
        })
        .collect();

    let system_instruction = config.system_instruction.as_ref().map(|text| Content {
        role: None,
        parts: vec![RequestPart { text: text.clone() }],
    });

    let thinking_config = config
        .disable_thinking
        .then_some(ThinkingConfig { thinking_budget: 0 });
    let response_mime_type = json_mode.then_some("application/json");
    let generation_config =
        (thinking_config.is_some() || response_mime_type.is_some()).then_some(GenerationConfig {
            thinking_config,
            response_mime_type,
        });

    let req = GenerateContentRequest {
        contents,
        system_instruction,
        generation_config,
    };

    serde_json::to_string(&req)
        .map_err(|err| ProviderError::InvalidResponse(format!("failed to encode request: {err}")))
}

#[derive(Debug, Deserialize)]
struct GenerateContentResponse {
    #[serde(default)]
    candidates: Vec<Candidate>,
}

#[derive(Debug, Deserialize)]
struct Candidate {
    #[serde(default)]
    content: Option<ResponseContent>,
}

#[derive(Debug, Deserialize)]
struct ResponseContent {
    #[serde(default)]
    parts: Vec<ResponsePart>,
}

#[derive(Debug, Deserialize)]
struct ResponsePart {
    #[serde(default)]
    text: Option<String>,
}

fn extract_candidate_text(parsed: &GenerateContentResponse) -> String {
    let mut out = String::new();
    if let Some(candidate) = parsed.candidates.first() {
        if let Some(content) = &candidate.content {
            for part in &content.parts {
                if let Some(text) = &part.text {
                    out.push_str(text);
                }
            }
        }
    }
    out
}

fn map_http_status_error(code: u16) -> ProviderError {
    match code {
        429 => ProviderError::RateLimited(format!("Gemini HTTP {code}")),
        408 | 504 => ProviderError::Timeout(format!("Gemini HTTP {code}")),
        500..=599 => ProviderError::Unavailable(format!("Gemini HTTP {code}")),
        _ => ProviderError::InvalidResponse(format!("Gemini HTTP {code}")),
    }
}

/// Parses a full non-streaming `:generateContent` JSON response.
/// Empty `candidates`, missing `content.parts`, or empty concatenated text returns
/// non-retryable `ProviderError::InvalidResponse`.
pub fn parse_generate_response(raw: &str) -> Result<String, ProviderError> {
    let parsed: GenerateContentResponse = serde_json::from_str(raw)
        .map_err(|err| ProviderError::InvalidResponse(format!("invalid Gemini JSON: {err}")))?;

    let out = extract_candidate_text(&parsed);
    if out.trim().is_empty() {
        return Err(ProviderError::InvalidResponse(
            "Gemini response contained no text".into(),
        ));
    }

    Ok(out)
}

/// Parses a single SSE line (expects `data: {...}`). Returns `Ok(None)` for
/// blank lines, SSE comments, or events with no text parts.
pub fn parse_sse_line(line: &str) -> Result<Option<String>, ProviderError> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with(':') {
        return Ok(None);
    }
    let Some(payload) = trimmed.strip_prefix("data:") else {
        return Ok(None);
    };
    let payload = payload.trim();
    if payload.is_empty() || payload == "[DONE]" {
        return Ok(None);
    }

    let parsed: GenerateContentResponse = serde_json::from_str(payload)
        .map_err(|err| ProviderError::InvalidResponse(format!("invalid Gemini SSE JSON: {err}")))?;

    let out = extract_candidate_text(&parsed);
    if out.is_empty() {
        Ok(None)
    } else {
        Ok(Some(out))
    }
}

/// Executes a non-streaming, cancellable Gemini `:generateContent` request with a 30s timeout.
pub async fn generate_gemini_content(
    config: GeminiConfig,
    messages: Vec<ChatMessage>,
    json_mode: bool,
    cancel: CancellationToken,
) -> Result<String, ProviderError> {
    let url = build_generate_url(&config.model);
    let body = build_generate_request_json(&config, &messages, json_mode)?;

    let api_key_header = HeaderValue::from_str(&config.api_key)
        .map_err(|_| ProviderError::InvalidResponse("invalid Gemini API key header".into()))?;

    let client = reqwest::Client::builder()
        .timeout(GENERATE_TIMEOUT)
        .build()
        .map_err(|err| ProviderError::Unavailable(format!("failed to build HTTP client: {err}")))?;

    info!(
        model = %config.model,
        messages = messages.len(),
        json_mode,
        "calling Gemini generateContent"
    );

    let request_fut = async {
        let response = client
            .post(&url)
            .header("x-goog-api-key", api_key_header)
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await
            .map_err(|err| {
                if err.is_timeout() {
                    ProviderError::Timeout(format!("Gemini request timed out: {err}"))
                } else {
                    ProviderError::Unavailable(format!("Gemini request failed: {err}"))
                }
            })?;

        let status = response.status();
        if !status.is_success() {
            return Err(map_http_status_error(status.as_u16()));
        }

        response
            .text()
            .await
            .map_err(|err| ProviderError::Unavailable(format!("Gemini body read failed: {err}")))
    };

    let raw = tokio::select! {
        _ = cancel.cancelled() => {
            return Err(ProviderError::Unavailable("cancelled before Gemini response".into()));
        }
        res = tokio::time::timeout(GENERATE_TIMEOUT, request_fut) => match res {
            Ok(inner) => inner?,
            Err(_) => {
                return Err(ProviderError::Timeout(format!(
                    "Gemini request timed out after {}s",
                    GENERATE_TIMEOUT.as_secs()
                )));
            }
        }
    };

    parse_generate_response(&raw)
}

/// Starts a cancellable streaming Gemini completion request.
pub async fn start_gemini_stream(
    config: GeminiConfig,
    messages: Vec<ChatMessage>,
    cancel: CancellationToken,
) -> Result<LlmStreamHandle, ProviderError> {
    let url = build_gemini_url(&config.model);
    let body = build_request_json(&config, &messages)?;

    let api_key_header = HeaderValue::from_str(&config.api_key)
        .map_err(|_| ProviderError::InvalidResponse("invalid Gemini API key header".into()))?;

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|err| ProviderError::Unavailable(format!("failed to build HTTP client: {err}")))?;

    info!(model = %config.model, messages = messages.len(), "starting Gemini stream");

    let send_fut = client
        .post(&url)
        .header("x-goog-api-key", api_key_header)
        .header(CONTENT_TYPE, "application/json")
        .body(body)
        .send();

    let response = tokio::select! {
        _ = cancel.cancelled() => {
            return Err(ProviderError::Unavailable("cancelled before Gemini request".into()));
        }
        res = tokio::time::timeout(REQUEST_TIMEOUT, send_fut) => match res {
            Ok(Ok(resp)) => resp,
            Ok(Err(err)) => {
                return Err(ProviderError::Unavailable(format!(
                    "Gemini request failed: {err}"
                )));
            }
            Err(_) => {
                return Err(ProviderError::Timeout(format!(
                    "Gemini request timed out after {}s",
                    REQUEST_TIMEOUT.as_secs()
                )));
            }
        }
    };

    let status = response.status();
    if !status.is_success() {
        return Err(map_http_status_error(status.as_u16()));
    }

    let (chunk_tx, chunk_rx) = mpsc::channel::<Result<String, ProviderError>>(CHUNK_QUEUE_CAPACITY);

    tokio::spawn(async move {
        let mut byte_stream = response.bytes_stream();
        let mut line_buf = String::new();

        loop {
            let next_bytes = tokio::select! {
                _ = cancel.cancelled() => {
                    debug!("Gemini stream cancelled");
                    break;
                }
                res = tokio::time::timeout(CHUNK_TIMEOUT, byte_stream.next()) => match res {
                    Ok(Some(Ok(bytes))) => bytes,
                    Ok(Some(Err(err))) => {
                        let _ = chunk_tx.send(Err(ProviderError::Unavailable(format!(
                            "Gemini stream read error: {err}"
                        )))).await;
                        break;
                    }
                    Ok(None) => break,
                    Err(_) => {
                        let _ = chunk_tx.send(Err(ProviderError::Timeout(
                            "Gemini stream stalled".into(),
                        ))).await;
                        break;
                    }
                }
            };

            let text = match std::str::from_utf8(&next_bytes) {
                Ok(t) => t,
                Err(_) => {
                    let _ = chunk_tx
                        .send(Err(ProviderError::InvalidResponse(
                            "non-UTF8 bytes in Gemini SSE stream".into(),
                        )))
                        .await;
                    break;
                }
            };
            line_buf.push_str(text);

            while let Some(newline_idx) = line_buf.find('\n') {
                let line = line_buf[..newline_idx].to_string();
                line_buf.drain(..=newline_idx);

                match parse_sse_line(&line) {
                    Ok(Some(delta)) => {
                        if chunk_tx.send(Ok(delta)).await.is_err() {
                            return;
                        }
                    }
                    Ok(None) => {}
                    Err(err) => {
                        let _ = chunk_tx.send(Err(err)).await;
                        return;
                    }
                }
            }
        }

        if !line_buf.trim().is_empty() {
            if let Ok(Some(delta)) = parse_sse_line(&line_buf) {
                let _ = chunk_tx.send(Ok(delta)).await;
            }
        }
    });

    Ok(LlmStreamHandle { chunk_rx })
}

#[cfg(test)]
mod tests {
    use super::{
        build_gemini_url, build_generate_request_json, build_generate_url, build_request_json,
        generate_gemini_content, map_http_status_error, parse_generate_response, parse_sse_line,
        GeminiConfig,
    };
    use crate::llm::{ChatMessage, ChatRole};
    use crate::ProviderError;
    use tokio_util::sync::CancellationToken;

    #[test]
    fn builds_expected_gemini_urls() {
        assert_eq!(
            build_gemini_url("gemini-2.5-flash"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            build_generate_url("gemini-2.5-flash"),
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash:generateContent"
        );
    }

    #[test]
    fn config_debug_redacts_api_key() {
        let cfg = GeminiConfig::new("super-secret-gemini-key", "gemini-2.5-flash");
        let rendered = format!("{cfg:?}");
        assert!(!rendered.contains("super-secret-gemini-key"));
        assert!(rendered.contains("[REDACTED]"));
    }

    #[test]
    fn builds_request_json_with_thinking_disabled() {
        let mut cfg = GeminiConfig::new("key", "gemini-2.5-flash");
        cfg.system_instruction = Some("Be concise.".to_string());
        let messages = vec![ChatMessage {
            role: ChatRole::User,
            text: "Aura, hi".to_string(),
        }];

        let raw = build_request_json(&cfg, &messages).expect("request should serialize");
        let value: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");
        assert_eq!(value["contents"][0]["role"], "user");
        assert_eq!(value["contents"][0]["parts"][0]["text"], "Aura, hi");
        assert_eq!(
            value["systemInstruction"]["parts"][0]["text"],
            "Be concise."
        );
        assert_eq!(
            value["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            0
        );
        assert!(value["generationConfig"]["responseMimeType"].is_null());
    }

    #[test]
    fn builds_generate_request_json_with_json_mode() {
        let mut cfg = GeminiConfig::new("key", "gemini-2.5-flash");
        cfg.disable_thinking = true;
        let messages = vec![ChatMessage {
            role: ChatRole::User,
            text: "Summarize".to_string(),
        }];

        let raw = build_generate_request_json(&cfg, &messages, true).expect("serialize");
        let value: serde_json::Value = serde_json::from_str(&raw).expect("valid JSON");
        assert_eq!(
            value["generationConfig"]["responseMimeType"],
            "application/json"
        );
        assert_eq!(
            value["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            0
        );

        cfg.disable_thinking = false;
        let raw_no_thinking =
            build_generate_request_json(&cfg, &messages, true).expect("serialize");
        let v2: serde_json::Value = serde_json::from_str(&raw_no_thinking).expect("valid JSON");
        assert_eq!(
            v2["generationConfig"]["responseMimeType"],
            "application/json"
        );
        assert!(v2["generationConfig"]["thinkingConfig"].is_null());
    }

    #[test]
    fn parses_sse_data_lines() {
        let line =
            r#"data: {"candidates":[{"content":{"parts":[{"text":"Hello "},{"text":"there."}]}}]}"#;
        assert_eq!(parse_sse_line(line), Ok(Some("Hello there.".to_string())));

        assert_eq!(parse_sse_line(""), Ok(None));
        assert_eq!(parse_sse_line(": keep-alive"), Ok(None));
        assert_eq!(parse_sse_line("data: [DONE]"), Ok(None));
        assert_eq!(parse_sse_line("event: message"), Ok(None));
    }

    #[test]
    fn rejects_invalid_sse_json() {
        assert!(matches!(
            parse_sse_line("data: {bad json"),
            Err(ProviderError::InvalidResponse(_))
        ));
    }

    #[test]
    fn parses_non_streaming_generate_responses() {
        let ok_json = r#"{"candidates":[{"content":{"parts":[{"text":"{\"summary\":"},{"text":"\"Done\"}"}]}}]}"#;
        assert_eq!(
            parse_generate_response(ok_json),
            Ok(r#"{"summary":"Done"}"#.to_string())
        );

        assert!(matches!(
            parse_generate_response(r#"{"candidates":[]}"#),
            Err(ProviderError::InvalidResponse(_))
        ));
        assert!(matches!(
            parse_generate_response(r#"{"candidates":[{}]}"#),
            Err(ProviderError::InvalidResponse(_))
        ));
        assert!(matches!(
            parse_generate_response(r#"{"candidates":[{"content":{"parts":[{"text":"   "}]}}]}"#),
            Err(ProviderError::InvalidResponse(_))
        ));
        assert!(matches!(
            parse_generate_response("{not json"),
            Err(ProviderError::InvalidResponse(_))
        ));
    }

    #[test]
    fn maps_http_status_codes_consistently() {
        assert!(matches!(
            map_http_status_error(429),
            ProviderError::RateLimited(_)
        ));
        assert!(matches!(
            map_http_status_error(408),
            ProviderError::Timeout(_)
        ));
        assert!(matches!(
            map_http_status_error(504),
            ProviderError::Timeout(_)
        ));
        assert!(matches!(
            map_http_status_error(503),
            ProviderError::Unavailable(_)
        ));
        assert!(matches!(
            map_http_status_error(400),
            ProviderError::InvalidResponse(_)
        ));
    }

    #[tokio::test]
    async fn generate_gemini_content_respects_pre_cancelled_token() {
        let cfg = GeminiConfig::new("key", "gemini-2.5-flash");
        let cancel = CancellationToken::new();
        cancel.cancel();

        let err = generate_gemini_content(
            cfg,
            vec![ChatMessage {
                role: ChatRole::User,
                text: "Hello".to_string(),
            }],
            true,
            cancel,
        )
        .await
        .expect_err("cancelled token should abort request");

        assert!(matches!(err, ProviderError::Unavailable(_)));
    }
}
