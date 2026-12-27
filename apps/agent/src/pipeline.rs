use crate::events::AgentState;
use aura_providers::deepgram_tts::{start_tts_stream, DeepgramTtsConfig, DEFAULT_TTS_SAMPLE_RATE};
use aura_providers::gemini::{start_gemini_stream, GeminiConfig};
use aura_providers::llm::{ChatMessage, ChatRole};
use aura_providers::tts::{TtsCommand, TtsEvent};
use aura_providers::ProviderError;
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

pub const MAX_HISTORY_TURNS: usize = 12;

const VOICE_SYSTEM_PROMPT: &str =
    "You are AURA, a helpful voice assistant in a live room. Reply in 1 to 2 short, natural spoken sentences with no markdown or bullet points.";

/// Returns `true` if `text` contains the standalone word `aura` (case-insensitive).
pub fn is_addressed(text: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric())
        .any(|word| word.eq_ignore_ascii_case("aura"))
}

/// Appends a turn to the bounded conversation history, dropping the oldest turn if over `max_turns`.
pub fn append_bounded_history(
    history: &mut VecDeque<ChatMessage>,
    role: ChatRole,
    text: String,
    max_turns: usize,
) {
    if max_turns == 0 {
        history.clear();
        return;
    }
    while history.len() >= max_turns {
        history.pop_front();
    }
    history.push_back(ChatMessage { role, text });
}

/// Events emitted by a running reply pipeline back to the room event loop.
#[derive(Debug, Clone)]
pub enum PipelineEvent {
    State {
        reply_id: u64,
        state: AgentState,
    },
    Finished {
        reply_id: u64,
        text: String,
        cancelled: bool,
        failed: bool,
    },
}

/// Incrementally buffers streamed LLM text deltas and yields speakable sentences.
#[derive(Debug, Default)]
pub struct SentenceChunker {
    buf: String,
}

impl SentenceChunker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a streamed text delta and returns any completed sentences.
    pub fn push(&mut self, delta: &str) -> Vec<String> {
        self.buf.push_str(delta);
        let mut ready = Vec::new();

        while let Some(split_at) = find_sentence_end(&self.buf) {
            let sentence = self.buf[..split_at].trim().to_string();
            self.buf.drain(..split_at);
            if !sentence.is_empty() {
                ready.push(sentence);
            }
        }

        ready
    }

    /// Emits any remaining buffered text when the LLM stream finishes.
    pub fn flush(&mut self) -> Option<String> {
        let rest = self.buf.trim().to_string();
        self.buf.clear();
        if rest.is_empty() {
            None
        } else {
            Some(rest)
        }
    }
}

fn find_sentence_end(s: &str) -> Option<usize> {
    let mut chars = s.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\n' {
            return Some(idx + ch.len_utf8());
        }
        if matches!(ch, '.' | '!' | '?') {
            if let Some(&(_, next)) = chars.peek() {
                if next.is_whitespace() {
                    return Some(idx + ch.len_utf8());
                }
            }
        }
    }
    None
}

/// Tracks per-turn latency milestones required by voice observability rules.
#[derive(Debug)]
struct TurnTimings {
    turn_end: Instant,
    llm_first_token_ms: Option<u128>,
    tts_first_byte_ms: Option<u128>,
    audio_published_ms: Option<u128>,
}

impl TurnTimings {
    fn new(turn_end: Instant) -> Self {
        Self {
            turn_end,
            llm_first_token_ms: None,
            tts_first_byte_ms: None,
            audio_published_ms: None,
        }
    }

    fn mark_llm_first_token(&mut self) {
        if self.llm_first_token_ms.is_none() {
            self.llm_first_token_ms = Some(self.turn_end.elapsed().as_millis());
        }
    }

    fn log_summary(&self, cancelled: bool) {
        info!(
            turn_end_ms = 0,
            llm_first_token_ms = ?self.llm_first_token_ms,
            tts_first_byte_ms = ?self.tts_first_byte_ms,
            audio_published_ms = ?self.audio_published_ms,
            cancelled,
            "AI turn latency"
        );
    }
}

pub struct ReplyParams {
    pub reply_id: u64,
    pub messages: Vec<ChatMessage>,
    pub turn_end: Instant,
    pub llm_api_key: String,
    pub llm_model: String,
    pub deepgram_api_key: String,
    pub audio_source: NativeAudioSource,
    pub event_tx: Option<mpsc::Sender<PipelineEvent>>,
    pub cancel: CancellationToken,
}

/// Contract C5: retry once only if nothing has been played yet and the error is transient.
pub fn should_retry_turn(err: &ProviderError, audio_played: bool, attempts: u8) -> bool {
    if audio_played || attempts >= 2 {
        return false;
    }
    matches!(
        err,
        ProviderError::Timeout(_) | ProviderError::Unavailable(_) | ProviderError::RateLimited(_)
    )
}

/// Tracks per-sentence TTS synthesis and playback progress so barge-in saves only
/// the sentences whose audio actually reached LiveKit.
#[derive(Debug, Default)]
pub struct PlaybackTracker {
    queued_sentences: VecDeque<String>,
    played_sentences: Vec<String>,
    current_sentence_started: bool,
    audio_played: bool,
}

impl PlaybackTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_sentence(&mut self, sentence: String) {
        self.queued_sentences.push_back(sentence);
    }

    pub fn mark_audio_played(&mut self) {
        self.audio_played = true;
        self.current_sentence_started = true;
    }

    pub fn mark_flushed(&mut self) {
        if let Some(sentence) = self.queued_sentences.pop_front() {
            self.played_sentences.push(sentence);
        }
        self.current_sentence_started = false;
    }

    pub fn audio_played(&self) -> bool {
        self.audio_played
    }

    /// Returns only the text whose audio was actually played to LiveKit.
    pub fn played_text(&self) -> String {
        if !self.audio_played {
            return String::new();
        }
        let mut parts: Vec<&str> = self.played_sentences.iter().map(String::as_str).collect();
        if self.current_sentence_started {
            if let Some(current) = self.queued_sentences.front() {
                parts.push(current.as_str());
            }
        }
        parts.join(" ")
    }
}

fn lock_tracker(tracker: &Mutex<PlaybackTracker>) -> MutexGuard<'_, PlaybackTracker> {
    tracker
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

enum AttemptOutcome {
    Completed {
        reply_text: String,
    },
    Cancelled {
        played_text: String,
    },
    Failed {
        err: ProviderError,
        audio_played: bool,
    },
}

fn emit_state(event_tx: &Option<mpsc::Sender<PipelineEvent>>, reply_id: u64, state: AgentState) {
    if let Some(tx) = event_tx {
        let _ = tx.try_send(PipelineEvent::State { reply_id, state });
    }
}

fn emit_finished(
    event_tx: &Option<mpsc::Sender<PipelineEvent>>,
    reply_id: u64,
    text: String,
    cancelled: bool,
    failed: bool,
) {
    if let Some(tx) = event_tx {
        let _ = tx.try_send(PipelineEvent::Finished {
            reply_id,
            text,
            cancelled,
            failed,
        });
    }
}

/// Runs one addressed turn: Gemini SSE -> sentence chunker -> Aura-2 TTS -> LiveKit audio.
/// Implements contract C5 retry-once when a transient error occurs before any audio plays.
pub async fn run_reply_turn(params: ReplyParams) {
    let mut timings = TurnTimings::new(params.turn_end);
    let mut attempts: u8 = 0;

    emit_state(&params.event_tx, params.reply_id, AgentState::Thinking);

    loop {
        attempts += 1;
        match run_reply_attempt(&params, &mut timings).await {
            AttemptOutcome::Completed { reply_text } => {
                timings.log_summary(false);
                emit_finished(&params.event_tx, params.reply_id, reply_text, false, false);
                break;
            }
            AttemptOutcome::Cancelled { played_text } => {
                timings.log_summary(true);
                emit_finished(&params.event_tx, params.reply_id, played_text, true, false);
                break;
            }
            AttemptOutcome::Failed { err, audio_played } => {
                if should_retry_turn(&err, audio_played, attempts) {
                    warn!(
                        attempt = attempts,
                        error = %err,
                        "provider error before audio played; retrying once"
                    );
                    continue;
                }
                warn!(
                    attempt = attempts,
                    audio_played,
                    error = %err,
                    "AI turn failed; returning to listening"
                );
                emit_state(&params.event_tx, params.reply_id, AgentState::Error);
                timings.log_summary(params.cancel.is_cancelled());
                emit_finished(
                    &params.event_tx,
                    params.reply_id,
                    String::new(),
                    params.cancel.is_cancelled(),
                    true,
                );
                break;
            }
        }
    }
}

async fn run_reply_attempt(params: &ReplyParams, timings: &mut TurnTimings) -> AttemptOutcome {
    let mut gemini_cfg = GeminiConfig::new(params.llm_api_key.clone(), params.llm_model.clone());
    gemini_cfg.system_instruction = Some(VOICE_SYSTEM_PROMPT.to_string());

    let llm_handle = match start_gemini_stream(
        gemini_cfg,
        params.messages.clone(),
        params.cancel.child_token(),
    )
    .await
    {
        Ok(h) => h,
        Err(err) => {
            if params.cancel.is_cancelled() {
                return AttemptOutcome::Cancelled {
                    played_text: String::new(),
                };
            }
            return AttemptOutcome::Failed {
                err,
                audio_played: false,
            };
        }
    };

    let tts_cfg = DeepgramTtsConfig::new(params.deepgram_api_key.clone(), DEFAULT_TTS_SAMPLE_RATE);
    let tts_handle = match start_tts_stream(tts_cfg, params.cancel.child_token()).await {
        Ok(h) => h,
        Err(err) => {
            if params.cancel.is_cancelled() {
                return AttemptOutcome::Cancelled {
                    played_text: String::new(),
                };
            }
            return AttemptOutcome::Failed {
                err,
                audio_played: false,
            };
        }
    };

    let mut llm_rx = llm_handle.chunk_rx;
    let tts_cmd_tx = tts_handle.cmd_tx;
    let mut tts_event_rx = tts_handle.event_rx;
    let mut chunker = SentenceChunker::new();
    let mut reply_text = String::new();
    let mut llm_done = false;
    let mut cancelled = false;
    let mut first_err: Option<ProviderError> = None;

    let tracker = Arc::new(Mutex::new(PlaybackTracker::new()));

    // Pump streamed TTS PCM frames straight into LiveKit concurrently with LLM generation.
    let audio_source = params.audio_source.clone();
    let audio_cancel = params.cancel.child_token();
    let event_tx = params.event_tx.clone();
    let reply_id = params.reply_id;
    let mut tts_first_byte_at: Option<u128> = None;
    let mut audio_published_at: Option<u128> = None;
    let turn_end = params.turn_end;
    let play_tracker = Arc::clone(&tracker);

    let play_task = tokio::spawn(async move {
        let mut tts_err: Option<ProviderError> = None;
        loop {
            let item = tokio::select! {
                _ = audio_cancel.cancelled() => {
                    audio_source.clear_buffer();
                    return (tts_first_byte_at, audio_published_at, true, tts_err);
                }
                next = tts_event_rx.recv() => match next {
                    Some(item) => item,
                    None => break,
                }
            };

            match item {
                Ok(TtsEvent::Audio(chunk)) => {
                    if tts_first_byte_at.is_none() {
                        tts_first_byte_at = Some(turn_end.elapsed().as_millis());
                    }
                    let frame = AudioFrame {
                        data: Cow::Borrowed(&chunk.samples),
                        sample_rate: chunk.sample_rate,
                        num_channels: chunk.channels,
                        samples_per_channel: chunk.samples.len() as u32 / chunk.channels.max(1),
                    };
                    if let Err(err) = audio_source.capture_frame(&frame).await {
                        tts_err = Some(ProviderError::Unavailable(format!(
                            "failed to publish TTS audio frame: {err}"
                        )));
                        return (tts_first_byte_at, audio_published_at, false, tts_err);
                    }
                    {
                        let mut guard = lock_tracker(&play_tracker);
                        guard.mark_audio_played();
                    }
                    if audio_published_at.is_none() {
                        audio_published_at = Some(turn_end.elapsed().as_millis());
                        emit_state(&event_tx, reply_id, AgentState::Speaking);
                    }
                }
                Ok(TtsEvent::Flushed) => {
                    let mut guard = lock_tracker(&play_tracker);
                    guard.mark_flushed();
                }
                Err(err) => {
                    tts_err = Some(err);
                    break;
                }
            }
        }
        (tts_first_byte_at, audio_published_at, false, tts_err)
    });

    while !llm_done {
        let item = tokio::select! {
            _ = params.cancel.cancelled() => {
                cancelled = true;
                let _ = tts_cmd_tx.try_send(TtsCommand::Clear);
                params.audio_source.clear_buffer();
                break;
            }
            next = llm_rx.recv() => match next {
                Some(item) => item,
                None => {
                    llm_done = true;
                    continue;
                }
            }
        };

        match item {
            Ok(delta) => {
                timings.mark_llm_first_token();
                reply_text.push_str(&delta);
                for sentence in chunker.push(&delta) {
                    debug!(sentence_len = sentence.len(), "sending sentence to TTS");
                    {
                        let mut guard = lock_tracker(&tracker);
                        guard.push_sentence(sentence.clone());
                    }
                    if tts_cmd_tx.send(TtsCommand::Speak(sentence)).await.is_err()
                        || tts_cmd_tx.send(TtsCommand::Flush).await.is_err()
                    {
                        llm_done = true;
                        break;
                    }
                }
            }
            Err(err) => {
                first_err = Some(err);
                llm_done = true;
            }
        }
    }

    if !cancelled && first_err.is_none() {
        if let Some(tail) = chunker.flush() {
            debug!(sentence_len = tail.len(), "sending final sentence to TTS");
            {
                let mut guard = lock_tracker(&tracker);
                guard.push_sentence(tail.clone());
            }
            if tts_cmd_tx.send(TtsCommand::Speak(tail)).await.is_ok() {
                let _ = tts_cmd_tx.send(TtsCommand::Flush).await;
            }
        }
    }

    drop(tts_cmd_tx);

    let mut audio_played = false;
    if let Ok((tts_ms, pub_ms, play_cancelled, tts_err)) = play_task.await {
        timings.tts_first_byte_ms = tts_ms;
        timings.audio_published_ms = pub_ms;
        audio_played = pub_ms.is_some();
        cancelled = cancelled || play_cancelled;
        if first_err.is_none() {
            first_err = tts_err;
        }
    }

    if cancelled {
        let played_text = {
            let guard = lock_tracker(&tracker);
            guard.played_text()
        };
        AttemptOutcome::Cancelled { played_text }
    } else if let Some(err) = first_err {
        AttemptOutcome::Failed { err, audio_played }
    } else {
        AttemptOutcome::Completed {
            reply_text: reply_text.trim().to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{append_bounded_history, is_addressed, ChatMessage, ChatRole, SentenceChunker};
    use std::collections::VecDeque;

    #[test]
    fn detects_aura_on_word_boundaries() {
        assert!(is_addressed("Aura, what time is it?"));
        assert!(is_addressed("hey aura!"));
        assert!(is_addressed("AURA"));
        assert!(!is_addressed("I saw the aurora borealis."));
        assert!(!is_addressed("We went to a restaurant."));
        assert!(!is_addressed("hello everyone"));
    }

    #[test]
    fn chunks_streamed_text_into_sentences() {
        let mut chunker = SentenceChunker::new();
        assert!(chunker.push("Hello ").is_empty());
        assert!(chunker.push("world.").is_empty());
        assert_eq!(chunker.push(" Next"), vec!["Hello world.".to_string()]);
        assert_eq!(
            chunker.push(" sentence! More text"),
            vec!["Next sentence!".to_string()]
        );
        assert_eq!(chunker.flush(), Some("More text".to_string()));
        assert_eq!(chunker.flush(), None);
    }

    #[test]
    fn handles_newlines_and_empty_flush() {
        let mut chunker = SentenceChunker::new();
        assert_eq!(
            chunker.push("First line\nSecond"),
            vec!["First line".to_string()]
        );
        assert_eq!(chunker.flush(), Some("Second".to_string()));
        assert_eq!(chunker.flush(), None);
    }

    #[test]
    fn bounds_history_dropping_oldest_turns() {
        let mut history: VecDeque<ChatMessage> = VecDeque::new();
        for i in 0..15 {
            let role = if i % 2 == 0 {
                ChatRole::User
            } else {
                ChatRole::Model
            };
            append_bounded_history(&mut history, role, format!("turn-{i}"), 12);
        }

        assert_eq!(history.len(), 12);
        assert_eq!(history.front().unwrap().text, "turn-3");
        assert_eq!(history.back().unwrap().text, "turn-14");
    }

    #[test]
    fn retries_once_on_transient_error_before_audio_played() {
        use super::{should_retry_turn, ProviderError};

        assert!(should_retry_turn(
            &ProviderError::Timeout("5s".into()),
            false,
            1
        ));
        assert!(should_retry_turn(
            &ProviderError::Unavailable("ws dropped".into()),
            false,
            1
        ));
        assert!(should_retry_turn(
            &ProviderError::RateLimited("429".into()),
            false,
            1
        ));
    }

    #[test]
    fn does_not_retry_after_audio_played_or_second_attempt() {
        use super::{should_retry_turn, ProviderError};

        assert!(!should_retry_turn(
            &ProviderError::Timeout("5s".into()),
            true,
            1
        ));
        assert!(!should_retry_turn(
            &ProviderError::Unavailable("ws dropped".into()),
            false,
            2
        ));
    }

    #[test]
    fn does_not_retry_invalid_response() {
        use super::{should_retry_turn, ProviderError};

        assert!(!should_retry_turn(
            &ProviderError::InvalidResponse("bad json".into()),
            false,
            1
        ));
    }

    #[test]
    fn playback_tracker_returns_empty_when_cancelled_before_any_audio() {
        use super::PlaybackTracker;

        let mut tracker = PlaybackTracker::new();
        tracker.push_sentence("First sentence.".to_string());
        tracker.push_sentence("Second sentence.".to_string());

        assert!(!tracker.audio_played());
        assert_eq!(tracker.played_text(), "");
    }

    #[test]
    fn playback_tracker_returns_only_played_and_active_sentences_on_barge_in() {
        use super::PlaybackTracker;

        let mut tracker = PlaybackTracker::new();
        tracker.push_sentence("First sentence.".to_string());
        tracker.push_sentence("Second sentence.".to_string());
        tracker.push_sentence("Third sentence.".to_string());

        // First sentence audio plays and flushes.
        tracker.mark_audio_played();
        tracker.mark_flushed();
        // Second sentence hasn't played any audio yet -> only first sentence returned.
        assert!(tracker.audio_played());
        assert_eq!(tracker.played_text(), "First sentence.");

        // Second sentence audio starts playing, then barge-in happens before flush.
        tracker.mark_audio_played();
        assert_eq!(tracker.played_text(), "First sentence. Second sentence.");

        // Second sentence flushes, third hasn't started -> third is excluded.
        tracker.mark_flushed();
        assert_eq!(tracker.played_text(), "First sentence. Second sentence.");
    }
}
