//! `DriverError` (PLAN follow-up after X7): the driver's one error type.
//! Engine errors keep their own type, so [`crate::describe`] can show the
//! server's code, detail and hint; everything else is a message.

/// An error from a session, a driver or a tunnel.
#[derive(Debug, thiserror::Error)]
pub enum DriverError {
    #[cfg(feature = "postgres")]
    #[error(transparent)]
    Postgres(#[from] tokio_postgres::Error),
    #[cfg(feature = "postgres")]
    #[error(transparent)]
    Tls(#[from] native_tls::Error),
    #[cfg(feature = "mysql")]
    #[error(transparent)]
    Mysql(#[from] mysql_async::Error),
    #[cfg(feature = "sqlite")]
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[cfg(feature = "duckdb")]
    #[error(transparent)]
    Duckdb(#[from] duckdb::Error),
    #[cfg(feature = "ssh")]
    #[error(transparent)]
    Ssh(#[from] russh::Error),
    #[cfg(feature = "ssh")]
    #[error(transparent)]
    SshKey(#[from] russh::keys::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The file an export writes to failed (disk full, a pipe that closed):
    /// the connection and its transaction are fine.
    #[error("writing the export file: {0}")]
    LocalFile(std::io::Error),
    #[error(transparent)]
    Join(#[from] tokio::task::JoinError),
    /// X8: the source's password command failed (review S2: kept typed).
    #[error(transparent)]
    Password(#[from] dbreak_config::secrets::command::CommandError),
    /// Anything else, already worded for the user.
    #[error("{0}")]
    Msg(String),
}

impl DriverError {
    /// A plain message.
    pub fn msg(m: impl std::fmt::Display) -> Self {
        Self::Msg(m.to_string())
    }
}

/// `Result` with [`DriverError`].
pub type DbResult<T> = Result<T, DriverError>;

/// `DriverError::msg(format!(…))`.
macro_rules! err {
    ($($t:tt)*) => {
        $crate::DriverError::Msg(format!($($t)*))
    };
}

/// `return Err(err!(…))`.
macro_rules! bail {
    ($($t:tt)*) => {
        return Err(err!($($t)*))
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fails(missing: &str) -> DbResult<String> {
        if missing.is_empty() {
            bail!("nothing to open");
        }
        Ok(std::fs::read_to_string(missing)?)
    }

    #[test]
    fn messages_and_sources_keep_their_text() {
        let e = fails("").unwrap_err();
        assert!(matches!(e, DriverError::Msg(_)));
        assert_eq!(crate::describe(&e), "nothing to open");
        let e = fails("/nonexistent/dbreak-driver-error-test").unwrap_err();
        assert!(matches!(e, DriverError::Io(_)), "{e:?}");
        assert_eq!(crate::describe(&e), e.to_string());
        assert_eq!(err!("x {}", 1).to_string(), "x 1");
    }
}
