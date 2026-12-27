use crate::config::Config;
use crate::events::{
    agent_state, encode_envelope, parse_incoming_command, transcript_final, transcript_partial,
    AgentState, IncomingCommand, OutgoingEnvelope,
};
use crate::pipeline::{
    append_bounded_history, is_addressed, run_reply_turn, PipelineEvent, ReplyParams,
    MAX_HISTORY_TURNS,
};
use anyhow::Context;
use aura_core::db;
use aura_providers::deepgram_flux::{start_flux_stream, DeepgramFluxConfig};
use aura_providers::deepgram_tts::DEFAULT_TTS_SAMPLE_RATE;
use aura_providers::llm::{ChatMessage, ChatRole};
use aura_providers::stt::{AudioChunk, SttEvent, SttStreamHandle};
use chrono::{DateTime, Utc};
use futures_util::StreamExt;
use livekit::options::TrackPublishOptions;
use livekit::prelude::*;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use livekit_api::access_token::{AccessToken, VideoGrants};
use serde::Serialize;
use sqlx::PgPool;
use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{self, error::TrySendError};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};
use uuid::Uuid;

pub const AGENT_IDENTITY: &str = "aura";
pub const INPUT_SAMPLE_RATE: u32 = 16_000;
pub const INPUT_CHANNELS: u32 = 1;
const OUTPUT_QUEUE_SIZE_MS: u32 = 100;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const PUBLISH_TIMEOUT: Duration = Duration::from_secs(2);
const DB_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const TOKEN_TTL: Duration = Duration::from_secs(3600);
const INTERNAL_QUEUE_CAP: usize = 128;
const PIPELINE_QUEUE_CAP: usize = 64;

struct SessionContext {
    pool: PgPool,
    session_id: Uuid,
}

struct SpeakerTrack {
    participant_id: String,
    cancel: CancellationToken,
}

struct PendingTurn {
    started_at: Instant,
    ended_at: Instant,
    participant_id: String,
    text: String,
    addressed: bool,
}

struct SttDispatch {
    participant_id: String,
    event: SttEvent,
    at: Instant,
}

struct RoomState {
    tracks: HashMap<String, SpeakerTrack>,
    history: VecDeque<ChatMessage>,
    seq: u64,
    muted: bool,
    speaking_participants: HashMap<String, (Instant, DateTime<Utc>)>,
    pending_turns: Vec<PendingTurn>,
    pending_ask: bool,
    next_reply_id: u64,
    active_reply: Option<(u64, CancellationToken)>,
}

impl RoomState {
    fn new() -> Self {
        Self {
            tracks: HashMap::new(),
            history: VecDeque::with_capacity(MAX_HISTORY_TURNS),
            seq: 0,
            muted: false,
            speaking_participants: HashMap::new(),
            pending_turns: Vec::new(),
            pending_ask: false,
            next_reply_id: 0,
            active_reply: None,
        }
    }

    fn next_seq(&mut self) -> u64 {
        self.seq = self.seq.saturating_add(1);
        self.seq
    }

    fn cancel_active_reply(&mut self, output_source: &NativeAudioSource) -> bool {
        if let Some((_, cancel)) = self.active_reply.take() {
            cancel.cancel();
            output_source.clear_buffer();
            true
        } else {
            false
        }
    }
}

pub fn mint_agent_token(
    api_key: &str,
    api_secret: &str,
    room_name: &str,
) -> anyhow::Result<String> {
    AccessToken::with_api_key(api_key, api_secret)
        .with_identity(AGENT_IDENTITY)
        .with_name("AURA")
        .with_ttl(TOKEN_TTL)
        .with_grants(VideoGrants {
            room_join: true,
            room: room_name.to_string(),
            can_publish: Some(true),
            can_subscribe: Some(true),
            ..Default::default()
        })
        .to_jwt()
        .context("failed to mint LiveKit agent token")
}

async fn publish_envelope<P: Serialize>(
    room: &Room,
    envelope: &OutgoingEnvelope<P>,
    reliable: bool,
) {
    let payload = match encode_envelope(envelope) {
        Ok(bytes) => bytes,
        Err(err) => {
            warn!(
                event_type = envelope.event_type,
                seq = envelope.seq,
                error = %err,
                "failed to serialize data-channel event"
            );
            return;
        }
    };

    let packet = DataPacket {
        payload,
        topic: None,
        reliable,
        destination_identities: Vec::new(),
    };

    match tokio::time::timeout(
        PUBLISH_TIMEOUT,
        room.local_participant().publish_data(packet),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            warn!(
                event_type = envelope.event_type,
                seq = envelope.seq,
                error = %err,
                "failed to publish data-channel event"
            );
        }
        Err(_) => {
            warn!(
                event_type = envelope.event_type,
                seq = envelope.seq,
                "timed out publishing data-channel event"
            );
        }
    }
}

async fn publish_state(room: &Room, state: &mut RoomState, agent: AgentState) {
    let seq = state.next_seq();
    let env = agent_state(seq, agent);
    publish_envelope(room, &env, true).await;
}

#[allow(clippy::too_many_arguments)]
async fn persist_turn(
    session_ctx: Option<&SessionContext>,
    turn_id: Uuid,
    seq: u64,
    speaker_id: Option<Uuid>,
    text: &str,
    started_at: DateTime<Utc>,
    interrupted: bool,
) {
    let Some(ctx) = session_ctx else {
        return;
    };

    let seq_i64 = i64::try_from(seq).unwrap_or(i64::MAX);
    match tokio::time::timeout(
        DB_WRITE_TIMEOUT,
        db::insert_turn(
            &ctx.pool,
            turn_id,
            ctx.session_id,
            seq_i64,
            speaker_id,
            text,
            started_at,
            interrupted,
        ),
    )
    .await
    {
        Ok(Ok(())) => {
            debug!(
                session_id = %ctx.session_id,
                turn_id = %turn_id,
                seq,
                interrupted,
                "persisted transcript turn"
            );
        }
        Ok(Err(err)) => {
            warn!(
                session_id = %ctx.session_id,
                turn_id = %turn_id,
                seq,
                error = %err,
                "failed to persist transcript turn"
            );
        }
        Err(_) => {
            warn!(
                session_id = %ctx.session_id,
                turn_id = %turn_id,
                seq,
                "timed out persisting transcript turn"
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn start_reply(
    state: &mut RoomState,
    config: &Config,
    output_source: &NativeAudioSource,
    pipeline_tx: &mpsc::Sender<PipelineEvent>,
    turn_end: Instant,
    shutdown: &CancellationToken,
) {
    let (Some(dg_key), Some(gemini_key)) = (&config.deepgram_api_key, &config.llm_api_key) else {
        warn!("DEEPGRAM_API_KEY or LLM_API_KEY unset; skipping AI reply");
        return;
    };

    let _ = state.cancel_active_reply(output_source);

    let messages = if state.history.is_empty() {
        vec![ChatMessage {
            role: ChatRole::User,
            text: "The user asked you to join the conversation.".to_string(),
        }]
    } else {
        state.history.iter().cloned().collect()
    };

    state.next_reply_id = state.next_reply_id.saturating_add(1);
    let reply_id = state.next_reply_id;
    let reply_cancel = shutdown.child_token();
    state.active_reply = Some((reply_id, reply_cancel.clone()));

    let params = ReplyParams {
        reply_id,
        messages,
        turn_end,
        llm_api_key: gemini_key.clone(),
        llm_model: config.llm_model.clone(),
        deepgram_api_key: dg_key.clone(),
        audio_source: output_source.clone(),
        event_tx: Some(pipeline_tx.clone()),
        cancel: reply_cancel,
    };
    tokio::spawn(run_reply_turn(params));
}

fn flush_pending_turns(
    state: &mut RoomState,
    config: &Config,
    output_source: &NativeAudioSource,
    pipeline_tx: &mpsc::Sender<PipelineEvent>,
    shutdown: &CancellationToken,
) {
    if !state.speaking_participants.is_empty() {
        return;
    }

    state.pending_turns.sort_by_key(|turn| turn.started_at);
    let mut should_reply = state.pending_ask;
    state.pending_ask = false;
    let mut last_turn_end = Instant::now();

    for turn in state.pending_turns.drain(..) {
        if turn.addressed {
            should_reply = true;
        }
        last_turn_end = turn.ended_at;
        let formatted = format!("{}: {}", turn.participant_id, turn.text);
        append_bounded_history(
            &mut state.history,
            ChatRole::User,
            formatted,
            MAX_HISTORY_TURNS,
        );
    }

    if should_reply && !state.muted {
        start_reply(
            state,
            config,
            output_source,
            pipeline_tx,
            last_turn_end,
            shutdown,
        );
    }
}

pub async fn run_room_spike(config: &Config, shutdown: CancellationToken) -> anyhow::Result<()> {
    run_room_inner(config, &config.spike_room, None, shutdown).await
}

/// Runs a voice session for a specific room and session (Contract C2/C3/C4).
pub async fn run_room_session(
    config: &Config,
    pool: Option<PgPool>,
    room_id: Uuid,
    session_id: Uuid,
    shutdown: CancellationToken,
) -> anyhow::Result<()> {
    let room_name = room_id.to_string();
    let session_ctx = pool.map(|p| SessionContext {
        pool: p,
        session_id,
    });
    run_room_inner(config, &room_name, session_ctx.as_ref(), shutdown).await
}

async fn run_room_inner(
    config: &Config,
    room_name: &str,
    session_ctx: Option<&SessionContext>,
    shutdown: CancellationToken,
) -> anyhow::Result<()> {
    let token = mint_agent_token(
        &config.livekit_api_key,
        &config.livekit_api_secret,
        room_name,
    )?;

    info!(
        url = %config.livekit_url,
        room = %room_name,
        identity = AGENT_IDENTITY,
        persisting_turns = session_ctx.is_some(),
        "connecting to LiveKit room"
    );

    let connect_result = tokio::select! {
        _ = shutdown.cancelled() => {
            info!("shutdown requested before connecting");
            return Ok(());
        }
        res = tokio::time::timeout(
            CONNECT_TIMEOUT,
            Room::connect(&config.livekit_url, &token, RoomOptions::default()),
        ) => res,
    };

    let (room, mut room_events) = match connect_result {
        Ok(Ok(connected)) => connected,
        Ok(Err(err)) => return Err(err).context("failed to connect to LiveKit room"),
        Err(_) => {
            anyhow::bail!(
                "timed out connecting to LiveKit room after {}s",
                CONNECT_TIMEOUT.as_secs()
            );
        }
    };

    info!(
        room = %room.name(),
        identity = AGENT_IDENTITY,
        input_sample_rate = INPUT_SAMPLE_RATE,
        input_channels = INPUT_CHANNELS,
        output_sample_rate = DEFAULT_TTS_SAMPLE_RATE,
        output_channels = 1,
        "connected to LiveKit room"
    );

    let output_source = NativeAudioSource::new(
        AudioSourceOptions::default(),
        DEFAULT_TTS_SAMPLE_RATE,
        1,
        OUTPUT_QUEUE_SIZE_MS,
    );
    let local_track = LocalAudioTrack::create_audio_track(
        "aura-voice",
        RtcAudioSource::Native(output_source.clone()),
    );
    room.local_participant()
        .publish_track(
            LocalTrack::Audio(local_track),
            TrackPublishOptions {
                source: TrackSource::Microphone,
                ..Default::default()
            },
        )
        .await
        .context("failed to publish AURA audio track")?;

    let (stt_tx, mut stt_rx) = mpsc::channel::<SttDispatch>(INTERNAL_QUEUE_CAP);
    let (pipeline_tx, mut pipeline_rx) = mpsc::channel::<PipelineEvent>(PIPELINE_QUEUE_CAP);
    let mut state = RoomState::new();

    publish_state(&room, &mut state, AgentState::Listening).await;

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                info!("shutdown requested, leaving room");
                break;
            }
            ev = room_events.recv() => match ev {
                Some(event) => {
                    if !handle_room_event(
                        &room,
                        event,
                        &mut state,
                        config,
                        &output_source,
                        &stt_tx,
                        &pipeline_tx,
                        &shutdown,
                    ).await {
                        break;
                    }
                }
                None => {
                    info!("room event channel closed");
                    break;
                }
            },
            stt = stt_rx.recv() => {
                if let Some(dispatch) = stt {
                    handle_stt_event(
                        &room,
                        dispatch,
                        &mut state,
                        config,
                        session_ctx,
                        &output_source,
                        &pipeline_tx,
                        &shutdown,
                    ).await;
                }
            },
            pipe = pipeline_rx.recv() => {
                if let Some(event) = pipe {
                    handle_pipeline_event(&room, event, &mut state, session_ctx).await;
                }
            },
        }
    }

    let _ = state.cancel_active_reply(&output_source);
    for (_, track) in state.tracks.drain() {
        track.cancel.cancel();
    }

    if let Err(err) = room.close().await {
        warn!(error = %err, "error closing LiveKit room");
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn handle_room_event(
    room: &Room,
    event: RoomEvent,
    state: &mut RoomState,
    config: &Config,
    output_source: &NativeAudioSource,
    stt_tx: &mpsc::Sender<SttDispatch>,
    pipeline_tx: &mpsc::Sender<PipelineEvent>,
    shutdown: &CancellationToken,
) -> bool {
    match event {
        RoomEvent::TrackSubscribed {
            track: RemoteTrack::Audio(audio_track),
            participant,
            ..
        } => {
            let participant_id = participant.identity().to_string();
            if participant_id == AGENT_IDENTITY {
                return true;
            }

            let track_sid = audio_track.sid().to_string();
            if let Some(existing) = state.tracks.remove(&track_sid) {
                existing.cancel.cancel();
            }

            let track_cancel = shutdown.child_token();
            let stream = NativeAudioStream::new(
                audio_track.rtc_track(),
                INPUT_SAMPLE_RATE as i32,
                INPUT_CHANNELS as i32,
            );

            info!(
                participant_id = %participant_id,
                track_sid = %track_sid,
                active_tracks = state.tracks.len() + 1,
                requested_sample_rate = INPUT_SAMPLE_RATE,
                requested_channels = INPUT_CHANNELS,
                "subscribed to human audio track"
            );

            spawn_audio_reader(
                participant_id.clone(),
                track_sid.clone(),
                stream,
                config.deepgram_api_key.clone(),
                stt_tx.clone(),
                track_cancel.clone(),
            );

            state.tracks.insert(
                track_sid,
                SpeakerTrack {
                    participant_id,
                    cancel: track_cancel,
                },
            );
        }
        RoomEvent::TrackUnsubscribed { track, .. } => {
            let track_sid = track.sid().to_string();
            if let Some(removed) = state.tracks.remove(&track_sid) {
                info!(
                    participant_id = %removed.participant_id,
                    track_sid = %track_sid,
                    remaining_tracks = state.tracks.len(),
                    "human audio track unsubscribed"
                );
                removed.cancel.cancel();
                state.speaking_participants.remove(&removed.participant_id);
                flush_pending_turns(state, config, output_source, pipeline_tx, shutdown);
            }
        }
        RoomEvent::ParticipantDisconnected(participant) => {
            let participant_id = participant.identity().to_string();
            let mut removed_any = false;
            state.tracks.retain(|track_sid, track| {
                if track.participant_id == participant_id {
                    info!(
                        participant_id = %participant_id,
                        track_sid = %track_sid,
                        "participant disconnected; cancelling STT track"
                    );
                    track.cancel.cancel();
                    removed_any = true;
                    false
                } else {
                    true
                }
            });
            if state
                .speaking_participants
                .remove(&participant_id)
                .is_some()
                || removed_any
            {
                flush_pending_turns(state, config, output_source, pipeline_tx, shutdown);
            }
        }
        RoomEvent::DataReceived {
            payload,
            participant,
            ..
        } => {
            if let Some(sender) = participant {
                if sender.identity().as_str() == AGENT_IDENTITY {
                    return true;
                }
            }

            match parse_incoming_command(&payload) {
                Ok(IncomingCommand::Ask) => {
                    info!(muted = state.muted, "received agent.ask command");
                    if state.muted {
                        return true;
                    }
                    if state.speaking_participants.is_empty() {
                        start_reply(
                            state,
                            config,
                            output_source,
                            pipeline_tx,
                            Instant::now(),
                            shutdown,
                        );
                    } else {
                        state.pending_ask = true;
                    }
                }
                Ok(IncomingCommand::Mute { muted }) => {
                    state.muted = muted;
                    info!(muted, "received agent.mute command");
                    if muted {
                        state.pending_ask = false;
                        if state.cancel_active_reply(output_source) {
                            publish_state(room, state, AgentState::Listening).await;
                        }
                    }
                }
                Ok(IncomingCommand::Unknown(event_type)) => {
                    debug!(event_type = %event_type, "ignoring unknown data-channel message");
                }
                Err(err) => {
                    warn!(error = %err, "failed to parse incoming data-channel message");
                }
            }
        }
        RoomEvent::Disconnected { reason } => {
            info!(?reason, "disconnected from LiveKit room");
            return false;
        }
        _ => {}
    }

    true
}

#[allow(clippy::too_many_arguments)]
async fn handle_stt_event(
    room: &Room,
    dispatch: SttDispatch,
    state: &mut RoomState,
    config: &Config,
    session_ctx: Option<&SessionContext>,
    output_source: &NativeAudioSource,
    pipeline_tx: &mpsc::Sender<PipelineEvent>,
    shutdown: &CancellationToken,
) {
    let SttDispatch {
        participant_id,
        event,
        at,
    } = dispatch;

    match event {
        SttEvent::SpeechStarted => {
            info!(participant_id = %participant_id, event = "speech_started", "STT event");
            state
                .speaking_participants
                .entry(participant_id.clone())
                .or_insert_with(|| (at, Utc::now()));

            if state.cancel_active_reply(output_source) {
                info!(participant_id = %participant_id, "barge-in detected; cancelling active reply");
                publish_state(room, state, AgentState::Interrupted).await;
                publish_state(room, state, AgentState::Listening).await;
            }
        }
        SttEvent::Partial { text } => {
            // Never log transcript text at info level.
            debug!(
                participant_id = %participant_id,
                event = "partial",
                text_len = text.len(),
                text = %text,
                "STT partial"
            );
            let seq = state.next_seq();
            let env = transcript_partial(seq, participant_id, text);
            publish_envelope(room, &env, false).await;
        }
        SttEvent::TurnEnded { text } => {
            let (started_at, started_at_utc) = state
                .speaking_participants
                .remove(&participant_id)
                .unwrap_or_else(|| (at, Utc::now()));
            let trimmed = text.trim().to_string();
            if trimmed.is_empty() {
                flush_pending_turns(state, config, output_source, pipeline_tx, shutdown);
                return;
            }

            let addressed = is_addressed(&trimmed);
            info!(
                participant_id = %participant_id,
                event = "turn_ended",
                text_len = trimmed.len(),
                addressed,
                "STT turn ended"
            );
            debug!(
                participant_id = %participant_id,
                event = "turn_ended",
                text = %trimmed,
                "STT turn transcript"
            );

            let turn_uuid = Uuid::new_v4();
            let turn_id = turn_uuid.to_string();
            let seq = state.next_seq();
            let env = transcript_final(seq, turn_id, participant_id.clone(), trimmed.clone());
            publish_envelope(room, &env, true).await;

            let speaker_uuid = Uuid::parse_str(&participant_id).ok();
            persist_turn(
                session_ctx,
                turn_uuid,
                seq,
                speaker_uuid,
                &trimmed,
                started_at_utc,
                false,
            )
            .await;

            state.pending_turns.push(PendingTurn {
                started_at,
                ended_at: at,
                participant_id,
                text: trimmed,
                addressed,
            });
            flush_pending_turns(state, config, output_source, pipeline_tx, shutdown);
        }
    }
}

async fn handle_pipeline_event(
    room: &Room,
    event: PipelineEvent,
    state: &mut RoomState,
    session_ctx: Option<&SessionContext>,
) {
    match event {
        PipelineEvent::State {
            reply_id,
            state: agent,
        } => {
            let is_current = state
                .active_reply
                .as_ref()
                .is_some_and(|(id, _)| *id == reply_id);
            if is_current {
                publish_state(room, state, agent).await;
            }
        }
        PipelineEvent::Finished {
            reply_id,
            text,
            cancelled,
            failed,
        } => {
            let is_current = state
                .active_reply
                .as_ref()
                .is_some_and(|(id, _)| *id == reply_id);
            if !is_current {
                return;
            }
            state.active_reply = None;

            if !failed && !text.is_empty() {
                if !cancelled {
                    append_bounded_history(
                        &mut state.history,
                        ChatRole::Model,
                        text.clone(),
                        MAX_HISTORY_TURNS,
                    );
                }
                let turn_uuid = Uuid::new_v4();
                let turn_id = turn_uuid.to_string();
                let seq = state.next_seq();
                let env = transcript_final(seq, turn_id, AGENT_IDENTITY, text.clone());
                publish_envelope(room, &env, true).await;

                persist_turn(
                    session_ctx,
                    turn_uuid,
                    seq,
                    None,
                    &text,
                    Utc::now(),
                    cancelled,
                )
                .await;
            }

            if !cancelled {
                publish_state(room, state, AgentState::Listening).await;
            }
        }
    }
}

fn spawn_audio_reader(
    participant_id: String,
    track_sid: String,
    mut stream: NativeAudioStream,
    deepgram_api_key: Option<String>,
    stt_tx: mpsc::Sender<SttDispatch>,
    cancel: CancellationToken,
) {
    tokio::spawn(async move {
        let mut stt_audio_tx = match deepgram_api_key {
            Some(api_key) => {
                let flux_cfg = DeepgramFluxConfig::new(api_key, INPUT_SAMPLE_RATE);
                match start_flux_stream(flux_cfg, cancel.child_token()).await {
                    Ok(SttStreamHandle { audio_tx, event_rx }) => {
                        spawn_stt_forwarder(
                            participant_id.clone(),
                            event_rx,
                            stt_tx,
                            cancel.child_token(),
                        );
                        Some(audio_tx)
                    }
                    Err(err) => {
                        warn!(
                            participant_id = %participant_id,
                            error = %err,
                            "failed to start Deepgram Flux STT stream; continuing audio read only"
                        );
                        None
                    }
                }
            }
            None => {
                warn!(
                    participant_id = %participant_id,
                    "DEEPGRAM_API_KEY is unset; skipping STT streaming"
                );
                None
            }
        };

        let mut frames_received: u64 = 0;
        let mut frames_dropped: u64 = 0;

        loop {
            let next_frame = tokio::select! {
                _ = cancel.cancelled() => {
                    info!(
                        participant_id = %participant_id,
                        track_sid = %track_sid,
                        frames_received,
                        frames_dropped,
                        "stopping audio reader"
                    );
                    break;
                }
                frame = stream.next() => frame,
            };

            let Some(frame) = next_frame else {
                info!(
                    participant_id = %participant_id,
                    track_sid = %track_sid,
                    frames_received,
                    frames_dropped,
                    "audio stream ended"
                );
                break;
            };

            if frames_received == 0 {
                info!(
                    participant_id = %participant_id,
                    track_sid = %track_sid,
                    sample_rate = frame.sample_rate,
                    num_channels = frame.num_channels,
                    samples_per_channel = frame.samples_per_channel,
                    samples = frame.data.len(),
                    "received first audio frame"
                );
            }

            if let Some(tx) = &stt_audio_tx {
                let chunk = AudioChunk {
                    samples: frame.data.to_vec(),
                    sample_rate: frame.sample_rate,
                    channels: frame.num_channels,
                };
                // Drop newest frame when the bounded queue is full so real-time latency
                // does not build up if STT stalls.
                match tx.try_send(chunk) {
                    Ok(()) => {}
                    Err(TrySendError::Full(_)) => {
                        frames_dropped += 1;
                        if frames_dropped == 1 || frames_dropped.is_multiple_of(50) {
                            warn!(
                                participant_id = %participant_id,
                                frames_dropped,
                                "STT audio queue full; dropping frame"
                            );
                        }
                    }
                    Err(TrySendError::Closed(_)) => {
                        warn!(
                            participant_id = %participant_id,
                            "STT audio channel closed; stopping forwarding"
                        );
                        stt_audio_tx = None;
                    }
                }
            }

            frames_received += 1;
            if frames_received.is_multiple_of(100) {
                debug!(
                    participant_id = %participant_id,
                    track_sid = %track_sid,
                    frames_received,
                    frames_dropped,
                    sample_rate = frame.sample_rate,
                    num_channels = frame.num_channels,
                    "receiving audio frames"
                );
            }
        }
    });
}

fn spawn_stt_forwarder(
    participant_id: String,
    mut event_rx: mpsc::Receiver<Result<SttEvent, aura_providers::ProviderError>>,
    stt_tx: mpsc::Sender<SttDispatch>,
    cancel: CancellationToken,
) {
    tokio::spawn(async move {
        loop {
            let item = tokio::select! {
                _ = cancel.cancelled() => break,
                next = event_rx.recv() => match next {
                    Some(item) => item,
                    None => break,
                }
            };

            match item {
                Ok(event) => {
                    let is_partial = matches!(event, SttEvent::Partial { .. });
                    let dispatch = SttDispatch {
                        participant_id: participant_id.clone(),
                        event,
                        at: Instant::now(),
                    };
                    if is_partial {
                        // Drop partials under backpressure so speech_started/turn_ended are never delayed.
                        let _ = stt_tx.try_send(dispatch);
                    } else if stt_tx.send(dispatch).await.is_err() {
                        break;
                    }
                }
                Err(err) => {
                    warn!(
                        participant_id = %participant_id,
                        error = %err,
                        "STT provider error"
                    );
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::mint_agent_token;

    #[test]
    fn mint_agent_token_returns_three_part_jwt() {
        let token = mint_agent_token("devkey", "secret_key_for_testing_only", "spike")
            .expect("token minting should succeed");
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|part| !part.is_empty()));
    }
}
