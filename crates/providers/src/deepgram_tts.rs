use crate::tts::{decode_linear16_le_bytes, TtsAudioChunk, TtsCommand, TtsEvent, TtsStreamHandle};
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

const TTS_BASE_URL: &str = "wss://api.deepgram.com/v1/speak";
const DEFAULT_TTS_MODEL: &str = "aura-2-thalia-en";
pub const DEFAULT_TTS_SAMPLE_RATE: u32 = 24_000;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const SEND_TIMEOUT: Duration = Duration::from_secs(5);
const CMD_QUEUE_CAPACITY: usize = 32;
const AUDIO_QUEUE_CAPACITY: usize = 128;

/// Configuration for a Deepgram Aura-2 `/v1/speak` WebSocket TTS session.
pub struct DeepgramTtsConfig {
    pub api_key: String,
    pub model: String,
    pub sample_rate: u32,
}

impl fmt::Debug for DeepgramTtsConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeepgramTtsConfig")
            .field("api_key", &"[REDACTED]")
            .field("model", &self.model)
            .field("sample_rate", &self.sample_rate)
            .finish()
    }
}

impl DeepgramTtsConfig {
    pub fn new(api_key: impl Into<String>, sample_rate: u32) -> Self {
        Self {
            api_key: api_key.into(),
            model: DEFAULT_TTS_MODEL.to_string(),
            sample_rate,
        }
    }
}

/// Builds the Deepgram Aura-2 WebSocket URL for raw `linear16` mono PCM output.
pub fn build_tts_url(config: &DeepgramTtsConfig) -> String {
    format!(
        "{TTS_BASE_URL}?model={}&encoding=linear16&sample_rate={}",
        config.model, config.sample_rate
    )
}

/// Serializes a `TtsCommand` into Deepgram's JSON WebSocket control format.
pub fn serialize_tts_command(cmd: &TtsCommand) -> String {
    match cmd {
        TtsCommand::Speak(text) => serde_json::json!({
            "type": "Speak",
            "text": text,
        })
        .to_string(),
        TtsCommand::Flush => r#"{"type":"Flush"}"#.to_string(),
        TtsCommand::Clear => r#"{"type":"Clear"}"#.to_string(),
    }
}

#[derive(Debug, Deserialize)]
struct TtsControlMessage {
    #[serde(rename = "type")]
    msg_type: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

/// Parsed control frame outcome from Deepgram `/v1/speak`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtsControlEvent {
    Ignored,
    Flushed,
}

/// Parses a JSON text frame from Deepgram `/v1/speak`.
/// Returns `Ok(TtsControlEvent::Flushed)` for `"Flushed"`, `Ok(TtsControlEvent::Ignored)`
/// for other benign control acknowledgements, and `Err` for server errors.
pub fn parse_tts_control(raw: &str) -> Result<TtsControlEvent, ProviderError> {
    let msg: TtsControlMessage = serde_json::from_str(raw)
        .map_err(|err| ProviderError::InvalidResponse(format!("invalid TTS JSON: {err}")))?;

    match msg.msg_type.as_str() {
        "Flushed" => {
            debug!("TTS Flushed control message");
            Ok(TtsControlEvent::Flushed)
        }
        "Metadata" | "Cleared" | "Warning" => {
            debug!(msg_type = %msg.msg_type, "TTS control message");
            Ok(TtsControlEvent::Ignored)
        }
        "Error" | "FatalError" => {
            let detail = msg
                .description
                .or(msg.message)
                .unwrap_or_else(|| "deepgram tts error".to_string());
            Err(ProviderError::Unavailable(detail))
        }
        other => {
            debug!(msg_type = %other, "ignoring unknown TTS control message");
            Ok(TtsControlEvent::Ignored)
        }
    }
}

/// Connects to Deepgram Aura-2 TTS and spawns a background task converting
/// text commands into streamed `linear16` mono PCM chunks.
pub async fn start_tts_stream(
    config: DeepgramTtsConfig,
    cancel: CancellationToken,
) -> Result<TtsStreamHandle, ProviderError> {
    let url = build_tts_url(&config);
    let mut request = url
        .into_client_request()
        .map_err(|err| ProviderError::InvalidResponse(format!("invalid TTS URL: {err}")))?;

    let auth_value = HeaderValue::from_str(&format!("Token {}", config.api_key))
        .map_err(|_| ProviderError::InvalidResponse("invalid Deepgram API key header".into()))?;
    request.headers_mut().insert(AUTHORIZATION, auth_value);

    info!(
        model = %config.model,
        sample_rate = config.sample_rate,
        "connecting to Deepgram Aura-2 TTS"
    );

    let connect_result = tokio::select! {
        _ = cancel.cancelled() => {
            return Err(ProviderError::Unavailable("cancelled before TTS connect".into()));
        }
        res = tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(request)) => res,
    };

    let (ws_stream, _response) = match connect_result {
        Ok(Ok(pair)) => pair,
        Ok(Err(err)) => {
            return Err(ProviderError::Unavailable(format!(
                "TTS WebSocket connect failed: {err}"
            )));
        }
        Err(_) => {
            return Err(ProviderError::Timeout(format!(
                "TTS connect timed out after {}s",
                CONNECT_TIMEOUT.as_secs()
            )));
        }
    };

    info!(
        model = %config.model,
        sample_rate = config.sample_rate,
        "connected to Deepgram Aura-2 TTS"
    );

    let (mut ws_sink, mut ws_source) = ws_stream.split();
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<TtsCommand>(CMD_QUEUE_CAPACITY);
    let (event_tx, event_rx) =
        mpsc::channel::<Result<TtsEvent, ProviderError>>(AUDIO_QUEUE_CAPACITY);

    tokio::spawn(async move {
        let mut odd_byte_remainder: Option<u8> = None;

        let close_reason = loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    // Best-effort clear so Deepgram stops generating immediately on barge-in.
                    let _ = tokio::time::timeout(
                        Duration::from_millis(500),
                        ws_sink.send(Message::Text(r#"{"type":"Clear"}"#.into())),
                    ).await;
                    break "cancelled";
                }
                maybe_cmd = cmd_rx.recv() => {
                    let Some(cmd) = maybe_cmd else {
                        break "cmd_channel_closed";
                    };
                    let payload = serialize_tts_command(&cmd);
                    if matches!(cmd, TtsCommand::Clear) {
                        odd_byte_remainder = None;
                    }
                    match tokio::time::timeout(SEND_TIMEOUT, ws_sink.send(Message::Text(payload.into()))).await {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => {
                            let _ = event_tx.try_send(Err(ProviderError::Unavailable(format!(
                                "TTS send failed: {err}"
                            ))));
                            break "send_error";
                        }
                        Err(_) => {
                            let _ = event_tx.try_send(Err(ProviderError::Timeout(
                                "TTS send timed out".into(),
                            )));
                            break "send_timeout";
                        }
                    }
                }
                maybe_msg = ws_source.next() => {
                    match maybe_msg {
                        Some(Ok(Message::Binary(bytes))) => {
                            let samples = decode_linear16_le_bytes(&bytes, &mut odd_byte_remainder);
                            if !samples.is_empty() {
                                let chunk = TtsAudioChunk {
                                    samples,
                                    sample_rate: config.sample_rate,
                                    channels: 1,
                                };
                                if event_tx.send(Ok(TtsEvent::Audio(chunk))).await.is_err() {
                                    break "audio_receiver_closed";
                                }
                            }
                        }
                        Some(Ok(Message::Text(text))) => {
                            match parse_tts_control(text.as_str()) {
                                Ok(TtsControlEvent::Flushed) => {
                                    if event_tx.send(Ok(TtsEvent::Flushed)).await.is_err() {
                                        break "audio_receiver_closed";
                                    }
                                }
                                Ok(TtsControlEvent::Ignored) => {}
                                Err(err) => {
                                    warn!(error = %err, "TTS server error");
                                    let _ = event_tx.try_send(Err(err));
                                    break "server_error";
                                }
                            }
                        }
                        Some(Ok(Message::Close(_))) | None => {
                            break "remote_closed";
                        }
                        Some(Ok(_)) => {}
                        Some(Err(err)) => {
                            let _ = event_tx.try_send(Err(ProviderError::Unavailable(format!(
                                "TTS receive failed: {err}"
                            ))));
                            break "receive_error";
                        }
                    }
                }
            }
        };

        let _ = tokio::time::timeout(
            SEND_TIMEOUT,
            ws_sink.send(Message::Text(r#"{"type":"Close"}"#.into())),
        )
        .await;
        let _ = tokio::time::timeout(SEND_TIMEOUT, ws_sink.close()).await;
        info!(reason = close_reason, "closed Deepgram Aura-2 TTS stream");
    });

    Ok(TtsStreamHandle { cmd_tx, event_rx })
}

#[cfg(test)]
mod tests {
    use super::{
        build_tts_url, parse_tts_control, serialize_tts_command, DeepgramTtsConfig, TtsControlEvent,
    };
    use crate::tts::TtsCommand;
    use crate::ProviderError;

    #[test]
    fn builds_expected_tts_url() {
        let cfg = DeepgramTtsConfig::new("dg-secret", 24_000);
        assert_eq!(
            build_tts_url(&cfg),
            "wss://api.deepgram.com/v1/speak?model=aura-2-thalia-en&encoding=linear16&sample_rate=24000"
        );
    }

    #[test]
    fn config_debug_redacts_api_key() {
        let cfg = DeepgramTtsConfig::new("super-secret-tts-key", 24_000);
        let rendered = format!("{cfg:?}");
        assert!(!rendered.contains("super-secret-tts-key"));
        assert!(rendered.contains("[REDACTED]"));
    }

    #[test]
    fn serializes_tts_commands() {
        let speak = serialize_tts_command(&TtsCommand::Speak("Hi there.".to_string()));
        let v: serde_json::Value = serde_json::from_str(&speak).expect("valid JSON");
        assert_eq!(v["type"], "Speak");
        assert_eq!(v["text"], "Hi there.");
        assert_eq!(
            serialize_tts_command(&TtsCommand::Flush),
            r#"{"type":"Flush"}"#
        );
        assert_eq!(
            serialize_tts_command(&TtsCommand::Clear),
            r#"{"type":"Clear"}"#
        );
    }

    #[test]
    fn parses_tts_control_messages() {
        assert_eq!(
            parse_tts_control(r#"{"type":"Flushed","sequence_id":0}"#),
            Ok(TtsControlEvent::Flushed)
        );
        assert_eq!(
            parse_tts_control(r#"{"type":"Cleared"}"#),
            Ok(TtsControlEvent::Ignored)
        );
        assert_eq!(
            parse_tts_control(r#"{"type":"Metadata","request_id":"req-1"}"#),
            Ok(TtsControlEvent::Ignored)
        );
        assert_eq!(
            parse_tts_control(r#"{"type":"Warning","description":"slow"}"#),
            Ok(TtsControlEvent::Ignored)
        );
        assert_eq!(
            parse_tts_control(r#"{"type":"UnknownFrame"}"#),
            Ok(TtsControlEvent::Ignored)
        );
        assert_eq!(
            parse_tts_control(r#"{"type":"Error","description":"bad voice"}"#),
            Err(ProviderError::Unavailable("bad voice".to_string()))
        );
        assert_eq!(
            parse_tts_control(r#"{"type":"FatalError","message":"auth failed"}"#),
            Err(ProviderError::Unavailable("auth failed".to_string()))
        );
        assert!(matches!(
            parse_tts_control("not json"),
            Err(ProviderError::InvalidResponse(_))
        ));
    }
}
