//! Logging: `tracing` to stderr, quiet unless something goes wrong.
//!
//! The filter comes from `DBREAK_LOG` (then `RUST_LOG`), in `EnvFilter`
//! syntax; the default prints only warnings from DBreak itself and errors
//! from dependencies. stdout is never used: in `--mcp` mode it carries the
//! protocol. `log` records from dependencies are bridged in as well.

use tracing_subscriber::EnvFilter;

/// Default filter when neither `DBREAK_LOG` nor `RUST_LOG` is set: warnings
/// from every DBreak crate (X7: one target per workspace crate), errors from
/// dependencies.
const DEFAULT_FILTER: &str = "error,dbreak=warn,dbreak_core=warn,dbreak_config=warn,\
dbreak_driver=warn,dbreak_erd=warn,dbreak_term=warn,dbreak_ai=warn,dbreak_mcp=warn,dbreak_ui=warn";

/// Installs the global subscriber. Safe to call once at start.
pub fn init() {
    init_with(DEFAULT_FILTER.to_owned());
}

/// `dbreak --mcp`: like [`init`], but the default also shows `info` from
/// `dbreak_mcp` (the start line and one line per tool call, on stderr).
pub fn init_headless_mcp() {
    init_with(format!("{DEFAULT_FILTER},dbreak_mcp=info"));
}

fn init_with(default_filter: String) {
    let filter = std::env::var("DBREAK_LOG")
        .or_else(|_| std::env::var("RUST_LOG"))
        .ok()
        .and_then(|s| EnvFilter::try_new(s).ok())
        .unwrap_or_else(|| EnvFilter::new(default_filter));
    // `try_init` so a second call (or a test harness) is not fatal.
    let _ignored = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(true)
        .try_init();
}

/// Logs the error of a fallible side effect instead of dropping it.
///
/// For best-effort work (create a directory, write a scratch file, roll back
/// after a failed statement) where the caller has nothing better to do than
/// keep going, but a silent failure would hide lost data.
pub trait LogErr<T> {
    /// `tracing::warn!` with `what` when this is an error; the value otherwise.
    fn log_warn(self, what: &str) -> Option<T>;
    /// Same at debug level, for failures that are normal (peer hung up).
    fn log_debug(self, what: &str) -> Option<T>;
}

impl<T, E: std::fmt::Display> LogErr<T> for Result<T, E> {
    fn log_warn(self, what: &str) -> Option<T> {
        match self {
            Ok(v) => Some(v),
            Err(e) => {
                tracing::warn!("{what}: {e}");
                None
            }
        }
    }

    fn log_debug(self, what: &str) -> Option<T> {
        match self {
            Ok(v) => Some(v),
            Err(e) => {
                tracing::debug!("{what}: {e}");
                None
            }
        }
    }
}

/// Starts a named background thread (names show up in debuggers and panic
/// messages); a failed spawn is logged instead of panicking. True when the
/// thread started (a caller waiting for an answer can report it otherwise).
pub fn spawn<F>(name: &str, f: F) -> bool
where
    F: FnOnce() + Send + 'static,
{
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(f)
        .log_warn(&format!("start the {name} thread"))
        .is_some()
}

#[cfg(test)]
mod tests {
    use super::LogErr;

    #[test]
    fn log_warn_passes_values_through() {
        let ok: Result<u8, String> = Ok(3);
        assert_eq!(ok.log_warn("x"), Some(3));
        let err: Result<u8, String> = Err("boom".into());
        assert_eq!(err.log_warn("x"), None);
        let err: Result<u8, String> = Err("boom".into());
        assert_eq!(err.log_debug("x"), None);
    }
}
