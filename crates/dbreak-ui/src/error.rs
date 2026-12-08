//! `UiError` (review S2): a theme file, a VS Code / TextMate theme or a
//! `keymap.toml` that cannot be read. The text is what the app shows
//! (Output, toasts, the Settings page), worded as before.

/// Why a theme or keymap file was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UiError {
    /// Already worded for the user.
    #[error("{0}")]
    Message(String),
}

impl From<String> for UiError {
    fn from(m: String) -> Self {
        Self::Message(m)
    }
}

impl From<&str> for UiError {
    fn from(m: &str) -> Self {
        Self::Message(m.to_owned())
    }
}

/// `Result` with [`UiError`].
pub type UiResult<T> = Result<T, UiError>;
