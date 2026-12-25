use crate::config::Config;
use crate::pipeline::{is_addressed, run_reply_turn, ReplyParams};
use anyhow::Context;
use aura_providers::deepgram_flux::{start_flux_stream, DeepgramFluxConfig};
use aura_providers::deepgram_tts::DEFAULT_TTS_SAMPLE_RATE;
use aura_providers::stt::{AudioChunk, SttEvent, SttStreamHandle};
use futures_util::StreamExt;
use livekit::options::TrackPublishOptions;
use livekit::prelude::*;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use livekit::webrtc::audio_source::{AudioSourceOptions, RtcAudioSource};
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use livekit_api::access_token::{AccessToken, VideoGrants};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::error::TrySendError;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

pub const AGENT_IDENTITY: &str = "aura";
pub const INPUT_SAMPLE_RATE: u32 = 16_000;
pub const INPUT_CHANNELS: u32 = 1;
const OUTPUT_QUEUE_SIZE_MS: u32 = 100;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const TOKEN_TTL: Duration = Duration::from_secs(3600);

struct ActiveTrack {
    participant_id: String,
    track_sid: String,
    cancel: CancellationToken,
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

pub async fn run_room_spike(config: &Config, shutdown: CancellationToken) -> anyhow::Result<()> {
    let token = mint_agent_token(
        &config.livekit_api_key,
        &config.livekit_api_secret,
        &config.spike_room,
    )?;

    info!(
        url = %config.livekit_url,
        room = %config.spike_room,
        identity = AGENT_IDENTITY,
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

    let mut active_track: Option<ActiveTrack> = None;

    loop {
        let event = tokio::select! {
            _ = shutdown.cancelled() => {
                info!("shutdown requested, leaving room");
                break;
            }
            ev = room_events.recv() => match ev {
                Some(event) => event,
                None => {
                    info!("room event channel closed");
                    break;
                }
            }
        };

        match event {
            RoomEvent::TrackSubscribed {
                track: RemoteTrack::Audio(audio_track),
                participant,
                ..
            } => {
                let participant_id = participant.identity().to_string();
                if participant_id == AGENT_IDENTITY {
                    continue;
                }

                let track_sid = audio_track.sid().to_string();
                if let Some(current) = &active_track {
                    info!(
                        active_participant = %current.participant_id,
                        active_track_sid = %current.track_sid,
                        ignored_participant = %participant_id,
                        ignored_track_sid = %track_sid,
                        "human audio track already active; ignoring extra track for TG1 spike"
                    );
                    continue;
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
                    requested_sample_rate = INPUT_SAMPLE_RATE,
                    requested_channels = INPUT_CHANNELS,
                    "subscribed to human audio track"
                );

                spawn_audio_reader(
                    participant_id.clone(),
                    track_sid.clone(),
                    stream,
                    config.deepgram_api_key.clone(),
                    config.llm_api_key.clone(),
                    config.llm_model.clone(),
                    output_source.clone(),
                    track_cancel.clone(),
                );

                active_track = Some(ActiveTrack {
                    participant_id,
                    track_sid,
                    cancel: track_cancel,
                });
            }
            RoomEvent::TrackUnsubscribed { track, .. } => {
                let track_sid = track.sid().to_string();
                if let Some(current) = &active_track {
                    if current.track_sid == track_sid {
                        info!(
                            participant_id = %current.participant_id,
                            track_sid = %current.track_sid,
                            "active human audio track unsubscribed"
                        );
                        current.cancel.cancel();
                        active_track = None;
                    }
                }
            }
            RoomEvent::ParticipantDisconnected(participant) => {
                let participant_id = participant.identity().to_string();
                if let Some(current) = &active_track {
                    if current.participant_id == participant_id {
                        info!(
                            participant_id = %current.participant_id,
                            track_sid = %current.track_sid,
                            "active participant disconnected"
                        );
                        current.cancel.cancel();
                        active_track = None;
                    }
                }
            }
            RoomEvent::Disconnected { reason } => {
                info!(?reason, "disconnected from LiveKit room");
                break;
            }
            _ => {}
        }
    }

    if let Some(current) = active_track.take() {
        current.cancel.cancel();
    }

    if let Err(err) = room.close().await {
        warn!(error = %err, "error closing LiveKit room");
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn spawn_audio_reader(
    participant_id: String,
    track_sid: String,
    mut stream: NativeAudioStream,
    deepgram_api_key: Option<String>,
    llm_api_key: Option<String>,
    llm_model: String,
    output_source: NativeAudioSource,
    cancel: CancellationToken,
) {
    tokio::spawn(async move {
        let mut stt_audio_tx = match deepgram_api_key.clone() {
            Some(api_key) => {
                let flux_cfg = DeepgramFluxConfig::new(api_key, INPUT_SAMPLE_RATE);
                match start_flux_stream(flux_cfg, cancel.child_token()).await {
                    Ok(SttStreamHandle { audio_tx, event_rx }) => {
                        spawn_stt_handler(
                            participant_id.clone(),
                            event_rx,
                            deepgram_api_key,
                            llm_api_key,
                            llm_model,
                            output_source,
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

fn spawn_stt_handler(
    participant_id: String,
    mut event_rx: tokio::sync::mpsc::Receiver<Result<SttEvent, aura_providers::ProviderError>>,
    deepgram_api_key: Option<String>,
    llm_api_key: Option<String>,
    llm_model: String,
    output_source: NativeAudioSource,
    cancel: CancellationToken,
) {
    tokio::spawn(async move {
        let mut active_reply: Option<CancellationToken> = None;

        loop {
            let item = tokio::select! {
                _ = cancel.cancelled() => {
                    if let Some(reply_cancel) = active_reply.take() {
                        reply_cancel.cancel();
                    }
                    break;
                }
                next = event_rx.recv() => match next {
                    Some(item) => item,
                    None => {
                        if let Some(reply_cancel) = active_reply.take() {
                            reply_cancel.cancel();
                        }
                        break;
                    }
                }
            };

            match item {
                Ok(SttEvent::SpeechStarted) => {
                    info!(participant_id = %participant_id, event = "speech_started", "STT event");
                    if let Some(reply_cancel) = active_reply.take() {
                        info!(participant_id = %participant_id, "barge-in detected; cancelling active reply");
                        reply_cancel.cancel();
                        output_source.clear_buffer();
                    }
                }
                Ok(SttEvent::Partial { text }) => {
                    // Never log transcript text at info level.
                    debug!(
                        participant_id = %participant_id,
                        event = "partial",
                        text_len = text.len(),
                        text = %text,
                        "STT partial"
                    );
                }
                Ok(SttEvent::TurnEnded { text }) => {
                    let addressed = is_addressed(&text);
                    info!(
                        participant_id = %participant_id,
                        event = "turn_ended",
                        text_len = text.len(),
                        addressed,
                        "STT turn ended"
                    );
                    debug!(
                        participant_id = %participant_id,
                        event = "turn_ended",
                        text = %text,
                        "STT turn transcript"
                    );

                    if !addressed {
                        continue;
                    }

                    if let Some(prev) = active_reply.take() {
                        prev.cancel();
                        output_source.clear_buffer();
                    }

                    let (Some(dg_key), Some(gemini_key)) = (&deepgram_api_key, &llm_api_key) else {
                        warn!("DEEPGRAM_API_KEY or LLM_API_KEY unset; skipping AI reply");
                        continue;
                    };

                    let reply_cancel = cancel.child_token();
                    active_reply = Some(reply_cancel.clone());
                    let params = ReplyParams {
                        user_text: text,
                        turn_end: Instant::now(),
                        llm_api_key: gemini_key.clone(),
                        llm_model: llm_model.clone(),
                        deepgram_api_key: dg_key.clone(),
                        audio_source: output_source.clone(),
                        cancel: reply_cancel,
                    };
                    tokio::spawn(run_reply_turn(params));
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
