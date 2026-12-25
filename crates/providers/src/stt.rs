use crate::ProviderError;
use tokio::sync::mpsc;

/// Events emitted by a streaming speech-to-text provider (contract C5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SttEvent {
    SpeechStarted,
    Partial { text: String },
    TurnEnded { text: String },
}

/// Raw signed 16-bit little-endian PCM chunk (mono) passed to STT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioChunk {
    pub samples: Vec<i16>,
    pub sample_rate: u32,
    pub channels: u32,
}

impl AudioChunk {
    /// Encodes `i16` PCM samples into little-endian `linear16` bytes.
    pub fn to_linear16_le_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.samples.len() * 2);
        for sample in &self.samples {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        bytes
    }
}

/// Handle to a running, cancellable STT stream.
///
/// Audio frames are sent over `audio_tx` (bounded queue) and turn events are
/// received from `event_rx`. Drop `audio_tx` or cancel the stream's
/// `CancellationToken` to close the stream cleanly.
pub struct SttStreamHandle {
    pub audio_tx: mpsc::Sender<AudioChunk>,
    pub event_rx: mpsc::Receiver<Result<SttEvent, ProviderError>>,
}

#[cfg(test)]
mod tests {
    use super::AudioChunk;

    #[test]
    fn encodes_i16_samples_as_little_endian_bytes() {
        let chunk = AudioChunk {
            samples: vec![0, 1, -1, 0x1234],
            sample_rate: 16_000,
            channels: 1,
        };
        assert_eq!(
            chunk.to_linear16_le_bytes(),
            vec![0x00, 0x00, 0x01, 0x00, 0xFF, 0xFF, 0x34, 0x12]
        );
    }
}
