use crate::stt::{AudioChunk, SttEvent, SttStreamHandle};
use crate::ProviderError;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use std::fmt;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{HeaderValue, AUTHORIZATION};
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

const FLUX_BASE_URL: &str = "wss://api.deepgram.com/v2/listen";
const DEFAULT_FLUX_MODEL: &str = "flux-general-en";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const SEND_TIMEOUT: Duration = Duration::from_secs(5);
const AUDIO_QUEUE_CAPACITY: usize = 64;
const EVENT_QUEUE_CAPACITY: usize = 64;

/// Configuration for a Deepgram Flux `/v2/listen` streaming STT session.
pub struct DeepgramFluxConfig {
    pub api_key: String,
    pub model: String,
    pub sample_rate: u32,
    pub eot_threshold: Option<f32>,
    pub eot_timeout_ms: Option<u32>,
}

impl fmt::Debug for DeepgramFluxConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeepgramFluxConfig")
            .field("api_key", &"[REDACTED]")
            .field("model", &self.model)
            .field("sample_rate", &self.sample_rate)
            .field("eot_threshold", &self.eot_threshold)
            .field("eot_timeout_ms", &self.eot_timeout_ms)
            .finish()
    }
}

impl DeepgramFluxConfig {
    pub fn new(api_key: impl Into<String>, sample_rate: u32) -> Self {
        Self {
            api_key: api_key.into(),
            model: DEFAULT_FLUX_MODEL.to_string(),
            sample_rate,
            eot_threshold: None,
            eot_timeout_ms: None,
        }
    }
}

/// Builds the Deepgram Flux WebSocket URL for raw `linear16` mono PCM.
pub fn build_flux_url(config: &DeepgramFluxConfig) -> String {
    let mut url = format!(
        "{FLUX_BASE_URL}?model={}&encoding=linear16&sample_rate={}",
        config.model, config.sample_rate
    );
    if let Some(threshold) = config.eot_threshold {
        url.push_str(&format!("&eot_threshold={threshold}"));
    }
    if let Some(timeout_ms) = config.eot_timeout_ms {
        url.push_str(&format!("&eot_timeout_ms={timeout_ms}"));
    }
    url
}

#[derive(Debug, Deserialize)]
struct FluxEnvelope {
    #[serde(rename = "type")]
    msg_type: String,
    #[serde(default)]
    event: Option<String>,
    #[serde(default)]
    transcript: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

/// Parses a single JSON text frame from Deepgram Flux `/v2/listen`.
///
/// Returns:
/// - `Ok(Some(event))` for actionable turn events
/// - `Ok(None)` for benign control/metadata frames or empty partials
/// - `Err(ProviderError)` for malformed JSON or server-reported errors
pub fn parse_flux_message(raw: &str) -> Result<Option<SttEvent>, ProviderError> {
    let env: FluxEnvelope = serde_json::from_str(raw)
        .map_err(|err| ProviderError::InvalidResponse(format!("invalid Flux JSON: {err}")))?;

    match env.msg_type.as_str() {
        "TurnInfo" => {
            let event = env.event.as_deref().unwrap_or("");
            let text = env
                .transcript
                .map(|t| t.trim().to_string())
                .unwrap_or_default();

            match event {
                "StartOfTurn" | "TurnResumed" => Ok(Some(SttEvent::SpeechStarted)),
                "Update" | "EagerEndOfTurn" => {
                    if text.is_empty() {
                        Ok(None)
                    } else {
                        Ok(Some(SttEvent::Partial { text }))
                    }
                }
                "EndOfTurn" => {
                    if text.is_empty() {
                        Ok(None)
                    } else {
                        Ok(Some(SttEvent::TurnEnded { text }))
                    }
                }
                other => {
                    debug!(event = %other, "ignoring unknown Flux TurnInfo event");
                    Ok(None)
                }
            }
        }
        "Connected" | "Metadata" => Ok(None),
        "Error" | "FatalError" => {
            let detail = env
                .description
                .or(env.message)
                .unwrap_or_else(|| "deepgram flux error".to_string());
            Err(ProviderError::Unavailable(detail))
        }
        other => {
            debug!(msg_type = %other, "ignoring unknown Flux message type");
            Ok(None)
        }
    }
}

/// Connects to Deepgram Flux and spawns a background task forwarding PCM frames
/// and emitting `SttEvent`s over bounded channels.
pub async fn start_flux_stream(
    config: DeepgramFluxConfig,
    cancel: CancellationToken,
) -> Result<SttStreamHandle, ProviderError> {
    let url = build_flux_url(&config);
    let mut request = url
        .into_client_request()
        .map_err(|err| ProviderError::InvalidResponse(format!("invalid Flux URL: {err}")))?;

    let auth_value = HeaderValue::from_str(&format!("Token {}", config.api_key))
        .map_err(|_| ProviderError::InvalidResponse("invalid Deepgram API key header".into()))?;
    request.headers_mut().insert(AUTHORIZATION, auth_value);

    info!(
        model = %config.model,
        sample_rate = config.sample_rate,
        "connecting to Deepgram Flux STT"
    );

    let connect_result = tokio::select! {
        _ = cancel.cancelled() => {
            return Err(ProviderError::Unavailable("cancelled before Flux connect".into()));
        }
        res = tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(request)) => res,
    };

    let (ws_stream, _response) = match connect_result {
        Ok(Ok(pair)) => pair,
        Ok(Err(err)) => {
            return Err(ProviderError::Unavailable(format!(
                "Flux WebSocket connect failed: {err}"
            )));
        }
        Err(_) => {
            return Err(ProviderError::Timeout(format!(
                "Flux connect timed out after {}s",
                CONNECT_TIMEOUT.as_secs()
            )));
        }
    };

    info!(
        model = %config.model,
        sample_rate = config.sample_rate,
        "connected to Deepgram Flux STT"
    );

    let (mut ws_sink, mut ws_source) = ws_stream.split();
    let (audio_tx, mut audio_rx) = mpsc::channel::<AudioChunk>(AUDIO_QUEUE_CAPACITY);
    let (event_tx, event_rx) =
        mpsc::channel::<Result<SttEvent, ProviderError>>(EVENT_QUEUE_CAPACITY);

    tokio::spawn(async move {
        let close_reason = loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    break "cancelled";
                }
                maybe_chunk = audio_rx.recv() => {
                    let Some(chunk) = maybe_chunk else {
                        break "audio_channel_closed";
                    };
                    if chunk.sample_rate != config.sample_rate || chunk.channels != 1 {
                        let _ = event_tx.try_send(Err(ProviderError::InvalidResponse(format!(
                            "unexpected audio format: {}Hz {}ch (expected {}Hz 1ch)",
                            chunk.sample_rate, chunk.channels, config.sample_rate
                        ))));
                        break "invalid_audio_format";
                    }
                    let bytes = chunk.to_linear16_le_bytes();
                    match tokio::time::timeout(SEND_TIMEOUT, ws_sink.send(Message::Binary(bytes.into()))).await {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => {
                            let _ = event_tx.try_send(Err(ProviderError::Unavailable(format!(
                                "Flux send failed: {err}"
                            ))));
                            break "send_error";
                        }
                        Err(_) => {
                            let _ = event_tx.try_send(Err(ProviderError::Timeout(
                                "Flux send timed out".into(),
                            )));
                            break "send_timeout";
                        }
                    }
                }
                maybe_msg = ws_source.next() => {
                    match maybe_msg {
                        Some(Ok(Message::Text(text))) => {
                            match parse_flux_message(text.as_str()) {
                                Ok(Some(event)) => {
                                    // Bounded queue: drop newest event if consumer falls behind.
                                    if event_tx.try_send(Ok(event)).is_err() {
                                        warn!("STT event channel full or closed; dropping event");
                                    }
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    let _ = event_tx.try_send(Err(err));
                                }
                            }
                        }
                        Some(Ok(Message::Close(_))) | None => {
                            break "remote_closed";
                        }
                        Some(Ok(_)) => {}
                        Some(Err(err)) => {
                            let _ = event_tx.try_send(Err(ProviderError::Unavailable(format!(
                                "Flux receive failed: {err}"
                            ))));
                            break "receive_error";
                        }
                    }
                }
            }
        };

        let _ = tokio::time::timeout(
            SEND_TIMEOUT,
            ws_sink.send(Message::Text(r#"{"type":"CloseStream"}"#.into())),
        )
        .await;
        let _ = tokio::time::timeout(SEND_TIMEOUT, ws_sink.close()).await;
        info!(reason = close_reason, "closed Deepgram Flux STT stream");
    });

    Ok(SttStreamHandle { audio_tx, event_rx })
}

#[cfg(test)]
mod tests {
    use super::{build_flux_url, parse_flux_message, DeepgramFluxConfig};
    use crate::stt::SttEvent;
    use crate::ProviderError;

    #[test]
    fn builds_expected_flux_url() {
        let mut cfg = DeepgramFluxConfig::new("dg-secret", 16_000);
        assert_eq!(
            build_flux_url(&cfg),
            "wss://api.deepgram.com/v2/listen?model=flux-general-en&encoding=linear16&sample_rate=16000"
        );

        cfg.eot_threshold = Some(0.8);
        cfg.eot_timeout_ms = Some(1500);
        assert_eq!(
            build_flux_url(&cfg),
            "wss://api.deepgram.com/v2/listen?model=flux-general-en&encoding=linear16&sample_rate=16000&eot_threshold=0.8&eot_timeout_ms=1500"
        );
    }

    #[test]
    fn config_debug_redacts_api_key() {
        let cfg = DeepgramFluxConfig::new("super-secret-deepgram-key", 16_000);
        let rendered = format!("{cfg:?}");
        assert!(!rendered.contains("super-secret-deepgram-key"));
        assert!(rendered.contains("[REDACTED]"));
    }

    #[test]
    fn parses_turn_info_events() {
        let start = r#"{"type":"TurnInfo","event":"StartOfTurn","turn_index":0}"#;
        assert_eq!(parse_flux_message(start), Ok(Some(SttEvent::SpeechStarted)));

        let resumed = r#"{"type":"TurnInfo","event":"TurnResumed","turn_index":0}"#;
        assert_eq!(
            parse_flux_message(resumed),
            Ok(Some(SttEvent::SpeechStarted))
        );

        let update = r#"{"type":"TurnInfo","event":"Update","transcript":"  hello aura  "}"#;
        assert_eq!(
            parse_flux_message(update),
            Ok(Some(SttEvent::Partial {
                text: "hello aura".to_string()
            }))
        );

        let end = r#"{"type":"TurnInfo","event":"EndOfTurn","transcript":"Hello, how are you?","trigger":"model"}"#;
        assert_eq!(
            parse_flux_message(end),
            Ok(Some(SttEvent::TurnEnded {
                text: "Hello, how are you?".to_string()
            }))
        );
    }

    #[test]
    fn ignores_empty_transcripts_and_metadata() {
        let empty_end = r#"{"type":"TurnInfo","event":"EndOfTurn","transcript":"   "}"#;
        assert_eq!(parse_flux_message(empty_end), Ok(None));

        let connected = r#"{"type":"Connected","request_id":"abc"}"#;
        assert_eq!(parse_flux_message(connected), Ok(None));
    }

    #[test]
    fn maps_errors_and_malformed_json() {
        let bad_json = "{not valid json";
        assert!(matches!(
            parse_flux_message(bad_json),
            Err(ProviderError::InvalidResponse(_))
        ));

        let truncated = r#"{"type":"TurnInfo","event":"EndOfTurn""#;
        assert!(matches!(
            parse_flux_message(truncated),
            Err(ProviderError::InvalidResponse(_))
        ));

        let server_err = r#"{"type":"Error","description":"unauthorized"}"#;
        assert_eq!(
            parse_flux_message(server_err),
            Err(ProviderError::Unavailable("unauthorized".to_string()))
        );

        let fatal_err = r#"{"type":"FatalError","message":"quota exceeded"}"#;
        assert_eq!(
            parse_flux_message(fatal_err),
            Err(ProviderError::Unavailable("quota exceeded".to_string()))
        );

        let unknown_turn_event = r#"{"type":"TurnInfo","event":"FutureEvent","transcript":"hi"}"#;
        assert_eq!(parse_flux_message(unknown_turn_event), Ok(None));

        let unknown_type = r#"{"type":"KeepAliveAck"}"#;
        assert_eq!(parse_flux_message(unknown_type), Ok(None));
    }
}
