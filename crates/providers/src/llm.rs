use crate::ProviderError;
use tokio::sync::mpsc;

/// Speaker role for a chat message sent to the LLM (contract C5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRole {
    User,
    Model,
}

/// Single turn in the conversation history passed to the LLM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub text: String,
}

/// Handle to a running, cancellable streaming LLM response.
///
/// Chunks arrive in order over `chunk_rx`. Drop `chunk_rx` or cancel the
/// `CancellationToken` passed when starting the stream to abort generation.
pub struct LlmStreamHandle {
    pub chunk_rx: mpsc::Receiver<Result<String, ProviderError>>,
}
