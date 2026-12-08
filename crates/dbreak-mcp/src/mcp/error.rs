//! `McpError` (review S2): the MCP crate's one error type. Tool refusals and
//! other messages for the client or the user are `Msg`, worded as before
//! (clients and tests see the same text); I/O and JSON keep their source.

/// An error from the tool layer, the proposal inbox, a session or a server.
#[derive(Debug, thiserror::Error)]
pub enum McpError {
    /// Already worded for the MCP client / the user.
    #[error("{0}")]
    Msg(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

impl From<String> for McpError {
    fn from(m: String) -> Self {
        Self::Msg(m)
    }
}

impl From<&str> for McpError {
    fn from(m: &str) -> Self {
        Self::Msg(m.to_owned())
    }
}

/// `Result` with [`McpError`].
pub type McpResult<T> = Result<T, McpError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_keep_their_text() {
        let e: McpError = format!("no data source `{}`", "shop").into();
        assert_eq!(e.to_string(), "no data source `shop`");
        let e: McpError = "one statement per call".into();
        assert!(matches!(e, McpError::Msg(_)));
        let io = std::io::Error::other("disk full");
        assert_eq!(McpError::from(io).to_string(), "disk full");
    }
}
