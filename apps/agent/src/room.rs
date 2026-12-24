use crate::config::Config;
use anyhow::Context;
use futures_util::StreamExt;
use livekit::prelude::*;
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use livekit_api::access_token::{AccessToken, VideoGrants};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

pub const AGENT_IDENTITY: &str = "aura";
pub const INPUT_SAMPLE_RATE: u32 = 16_000;
pub const INPUT_CHANNELS: u32 = 1;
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
        "connected to LiveKit room"
    );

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
                    track_cancel.clone(),
                );

                active_track = Some(ActiveTrack {
                    participant_id,
                    track_sid,
                    cancel: track_cancel,
                });
            }
            RoomEvent::TrackUnsubscribed {
                track, participant, ..
            } => {
                let track_sid = track.sid().to_string();
                let participant_id = participant.identity().to_string();
                if let Some(current) = &active_track {
                    if current.track_sid == track_sid || current.participant_id == participant_id {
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

fn spawn_audio_reader(
    participant_id: String,
    track_sid: String,
    mut stream: NativeAudioStream,
    cancel: CancellationToken,
) {
    tokio::spawn(async move {
        let mut frames_received: u64 = 0;

        loop {
            let next_frame = tokio::select! {
                _ = cancel.cancelled() => {
                    info!(
                        participant_id = %participant_id,
                        track_sid = %track_sid,
                        frames_received,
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

            frames_received += 1;
            if frames_received.is_multiple_of(100) {
                debug!(
                    participant_id = %participant_id,
                    track_sid = %track_sid,
                    frames_received,
                    sample_rate = frame.sample_rate,
                    num_channels = frame.num_channels,
                    "receiving audio frames"
                );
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
