//! `CoreError` (review S2): the pure crate's error. Every message here is
//! for the user (a filter that does not parse, an export that cannot be
//! written as asked, a find query), worded as before.

/// A refusal or failure from the pure logic.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CoreError {
    /// Already worded for the user.
    #[error("{0}")]
    Msg(String),
}

impl From<String> for CoreError {
    fn from(m: String) -> Self {
        Self::Msg(m)
    }
}

impl From<&str> for CoreError {
    fn from(m: &str) -> Self {
        Self::Msg(m.to_owned())
    }
}

/// `Result` with [`CoreError`].
pub type CoreResult<T> = Result<T, CoreError>;
