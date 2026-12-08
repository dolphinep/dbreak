//! `ErdError` (review S2): the ERD crate's error type. Messages for the
//! user (a bad `.design.json`, a reference that does not resolve, an
//! import that cannot apply) are `Msg`, worded as before; SVG parsing keeps
//! its source.

/// An error from a design edit, an import or an export.
#[derive(Debug, thiserror::Error)]
pub enum ErdError {
    /// Already worded for the user.
    #[error("{0}")]
    Msg(String),
    #[error(transparent)]
    Svg(#[from] resvg::usvg::Error),
}

impl From<String> for ErdError {
    fn from(m: String) -> Self {
        Self::Msg(m)
    }
}

impl From<&str> for ErdError {
    fn from(m: &str) -> Self {
        Self::Msg(m.to_owned())
    }
}

/// `Result` with [`ErdError`].
pub type ErdResult<T> = Result<T, ErdError>;
