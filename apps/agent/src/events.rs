use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

pub const ENVELOPE_VERSION: u8 = 1;

/// Contract C4 `agent.state` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Listening,
    Thinking,
    Speaking,
    Interrupted,
    Error,
}

/// Contract C4 data-channel envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutgoingEnvelope<P: Serialize> {
    pub v: u8,
    #[serde(rename = "type")]
    pub event_type: &'static str,
    pub seq: u64,
    pub ts: String,
    pub payload: P,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentStatePayload {
    pub state: AgentState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TranscriptPartialPayload {
    pub speaker_id: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TranscriptFinalPayload {
    pub turn_id: String,
    pub speaker_id: String,
    pub text: String,
}

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn agent_state(seq: u64, state: AgentState) -> OutgoingEnvelope<AgentStatePayload> {
    OutgoingEnvelope {
        v: ENVELOPE_VERSION,
        event_type: "agent.state",
        seq,
        ts: now_rfc3339(),
        payload: AgentStatePayload { state },
    }
}

pub fn transcript_partial(
    seq: u64,
    speaker_id: impl Into<String>,
    text: impl Into<String>,
) -> OutgoingEnvelope<TranscriptPartialPayload> {
    OutgoingEnvelope {
        v: ENVELOPE_VERSION,
        event_type: "transcript.partial",
        seq,
        ts: now_rfc3339(),
        payload: TranscriptPartialPayload {
            speaker_id: speaker_id.into(),
            text: text.into(),
        },
    }
}

pub fn transcript_final(
    seq: u64,
    turn_id: impl Into<String>,
    speaker_id: impl Into<String>,
    text: impl Into<String>,
) -> OutgoingEnvelope<TranscriptFinalPayload> {
    OutgoingEnvelope {
        v: ENVELOPE_VERSION,
        event_type: "transcript.final",
        seq,
        ts: now_rfc3339(),
        payload: TranscriptFinalPayload {
            turn_id: turn_id.into(),
            speaker_id: speaker_id.into(),
            text: text.into(),
        },
    }
}

pub fn encode_envelope<P: Serialize>(
    envelope: &OutgoingEnvelope<P>,
) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(envelope)
}

/// Contract C4 commands sent from browsers to the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IncomingCommand {
    Ask,
    Mute { muted: bool },
    Unknown(String),
}

#[derive(Debug, Deserialize)]
struct RawIncomingEnvelope {
    v: u8,
    #[serde(rename = "type")]
    event_type: String,
    #[serde(default)]
    payload: serde_json::Value,
}

#[derive(Debug, Deserialize)]
struct MutePayload {
    muted: bool,
}

/// Parses a Contract C4 incoming data-channel message.
/// Unknown types and unsupported envelope versions return `Ok(IncomingCommand::Unknown(_))`.
pub fn parse_incoming_command(bytes: &[u8]) -> Result<IncomingCommand, serde_json::Error> {
    let raw: RawIncomingEnvelope = serde_json::from_slice(bytes)?;
    if raw.v != ENVELOPE_VERSION {
        return Ok(IncomingCommand::Unknown(raw.event_type));
    }

    match raw.event_type.as_str() {
        "agent.ask" => Ok(IncomingCommand::Ask),
        "agent.mute" => {
            let payload: MutePayload = serde_json::from_value(raw.payload)?;
            Ok(IncomingCommand::Mute {
                muted: payload.muted,
            })
        }
        _ => Ok(IncomingCommand::Unknown(raw.event_type)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn encodes_agent_state_envelope() {
        let env = agent_state(7, AgentState::Thinking);
        let bytes = encode_envelope(&env).expect("should serialize");
        let v: Value = serde_json::from_slice(&bytes).expect("valid json");

        assert_eq!(v["v"], 1);
        assert_eq!(v["type"], "agent.state");
        assert_eq!(v["seq"], 7);
        assert!(v["ts"].as_str().is_some_and(|s| s.ends_with('Z')));
        assert_eq!(v["payload"]["state"], "thinking");
    }

    #[test]
    fn encodes_transcript_partial_envelope() {
        let env = transcript_partial(12, "user-1", "hel");
        let bytes = encode_envelope(&env).expect("should serialize");
        let v: Value = serde_json::from_slice(&bytes).expect("valid json");

        assert_eq!(v["v"], 1);
        assert_eq!(v["type"], "transcript.partial");
        assert_eq!(v["seq"], 12);
        assert_eq!(v["payload"]["speaker_id"], "user-1");
        assert_eq!(v["payload"]["text"], "hel");
    }

    #[test]
    fn encodes_transcript_final_envelope() {
        let env = transcript_final(13, "turn-abc", "user-2", "hello aura");
        let bytes = encode_envelope(&env).expect("should serialize");
        let v: Value = serde_json::from_slice(&bytes).expect("valid json");

        assert_eq!(v["v"], 1);
        assert_eq!(v["type"], "transcript.final");
        assert_eq!(v["seq"], 13);
        assert_eq!(v["payload"]["turn_id"], "turn-abc");
        assert_eq!(v["payload"]["speaker_id"], "user-2");
        assert_eq!(v["payload"]["text"], "hello aura");
    }

    #[test]
    fn parses_agent_ask_and_mute_commands() {
        let ask = br#"{"v":1,"type":"agent.ask","seq":1,"ts":"2026-01-01T00:00:00Z","payload":{}}"#;
        assert_eq!(parse_incoming_command(ask).unwrap(), IncomingCommand::Ask);

        let mute_on = br#"{"v":1,"type":"agent.mute","seq":2,"ts":"2026-01-01T00:00:00Z","payload":{"muted":true}}"#;
        assert_eq!(
            parse_incoming_command(mute_on).unwrap(),
            IncomingCommand::Mute { muted: true }
        );

        let mute_off = br#"{"v":1,"type":"agent.mute","seq":3,"ts":"2026-01-01T00:00:00Z","payload":{"muted":false}}"#;
        assert_eq!(
            parse_incoming_command(mute_off).unwrap(),
            IncomingCommand::Mute { muted: false }
        );
    }

    #[test]
    fn ignores_unknown_type_and_version_cleanly() {
        let unknown =
            br#"{"v":1,"type":"room.ping","seq":4,"ts":"2026-01-01T00:00:00Z","payload":{"a":1}}"#;
        assert_eq!(
            parse_incoming_command(unknown).unwrap(),
            IncomingCommand::Unknown("room.ping".to_string())
        );

        let future_ver =
            br#"{"v":2,"type":"agent.ask","seq":5,"ts":"2026-01-01T00:00:00Z","payload":{}}"#;
        assert_eq!(
            parse_incoming_command(future_ver).unwrap(),
            IncomingCommand::Unknown("agent.ask".to_string())
        );
    }

    #[test]
    fn rejects_invalid_json() {
        assert!(parse_incoming_command(b"not-json").is_err());
    }
}
