//! `AiError` (review S2): the assistant crate's error type. Provider and
//! parse failures are `Msg`, worded for the chat exactly as before (they
//! reach the user as `AiEvent::Error`); API keys never appear in them.

/// An error from a provider, a reply parser or an agent-CLI run.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AiError {
    /// Already worded for the chat.
    #[error("{0}")]
    Msg(String),
}

impl From<String> for AiError {
    fn from(m: String) -> Self {
        Self::Msg(m)
    }
}

impl From<&str> for AiError {
    fn from(m: &str) -> Self {
        Self::Msg(m.to_owned())
    }
}

/// `Result` with [`AiError`].
pub type AiResult<T> = Result<T, AiError>;
