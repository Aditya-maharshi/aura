use crate::ProviderError;
use tokio::sync::mpsc;

/// Control and synthesis commands sent to a streaming TTS session (contract C5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TtsCommand {
    Speak(String),
    Flush,
    Clear,
}

/// Raw signed 16-bit little-endian PCM chunk (mono) emitted by TTS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TtsAudioChunk {
    pub samples: Vec<i16>,
    pub sample_rate: u32,
    pub channels: u32,
}

/// Converts little-endian `linear16` bytes into `i16` samples, carrying any
/// trailing odd byte in `remainder` until the next WebSocket frame arrives.
pub fn decode_linear16_le_bytes(bytes: &[u8], remainder: &mut Option<u8>) -> Vec<i16> {
    let mut samples = Vec::with_capacity((bytes.len() + usize::from(remainder.is_some())) / 2);
    let mut idx = 0;

    if let Some(prev) = remainder.take() {
        if let Some(&next) = bytes.first() {
            samples.push(i16::from_le_bytes([prev, next]));
            idx = 1;
        } else {
            *remainder = Some(prev);
            return samples;
        }
    }

    while idx + 1 < bytes.len() {
        samples.push(i16::from_le_bytes([bytes[idx], bytes[idx + 1]]));
        idx += 2;
    }

    if idx < bytes.len() {
        *remainder = Some(bytes[idx]);
    }

    samples
}

/// Events emitted by a running streaming TTS session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TtsEvent {
    Audio(TtsAudioChunk),
    Flushed,
}

/// Handle to a running, cancellable streaming TTS session.
pub struct TtsStreamHandle {
    pub cmd_tx: mpsc::Sender<TtsCommand>,
    pub event_rx: mpsc::Receiver<Result<TtsEvent, ProviderError>>,
}

#[cfg(test)]
mod tests {
    use super::{decode_linear16_le_bytes, TtsAudioChunk, TtsEvent};

    #[test]
    fn decodes_split_odd_byte_frames_without_misalignment() {
        let mut remainder = None;
        let first = decode_linear16_le_bytes(&[0x01, 0x00, 0x34], &mut remainder);
        assert_eq!(first, vec![1]);
        assert_eq!(remainder, Some(0x34));

        let second = decode_linear16_le_bytes(&[0x12, 0xFF, 0xFF], &mut remainder);
        assert_eq!(second, vec![0x1234, -1]);
        assert_eq!(remainder, None);
    }

    #[test]
    fn decodes_empty_chunk_preserving_remainder() {
        let mut remainder = Some(0xAB);
        let samples = decode_linear16_le_bytes(&[], &mut remainder);
        assert!(samples.is_empty());
        assert_eq!(remainder, Some(0xAB));
    }

    #[test]
    fn tts_event_wraps_audio_and_flushed() {
        let chunk = TtsAudioChunk {
            samples: vec![10, -20],
            sample_rate: 24_000,
            channels: 1,
        };
        let audio = TtsEvent::Audio(chunk.clone());
        assert_eq!(audio, TtsEvent::Audio(chunk));
        assert_ne!(audio, TtsEvent::Flushed);
    }
}
