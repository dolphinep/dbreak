//! Logging: `tracing` to stderr, quiet unless something goes wrong, and (X16
//! diagnostics) a log file the app can show when someone reports a bug.
//!
//! The stderr filter comes from `DBREAK_LOG` (then `RUST_LOG`), in
//! `EnvFilter` syntax; the default prints only warnings from DBreak itself
//! and errors from dependencies. stdout is never used: in `--mcp` mode it
//! carries the protocol. `log` records from dependencies are bridged in as
//! well.
//!
//! The file (`dbreak.log` in the folder the binary passes, normally
//! `~/.config/dbreak/logs`) keeps `info` from DBreak's crates and warnings
//! from dependencies. A new one starts every run; the last [`KEEP`] runs
//! stay (`dbreak.1.log` is the run before), each capped at [`MAX_BYTES`].
//! It stays on this machine: Copy diagnostics adds its tail only when asked,
//! after redaction.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use tracing_subscriber::EnvFilter;
use tracing_subscriber::Layer;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Default filter when neither `DBREAK_LOG` nor `RUST_LOG` is set: warnings
/// from every DBreak crate (X7: one target per workspace crate), errors from
/// dependencies.
const DEFAULT_FILTER: &str = "error,dbreak=warn,dbreak_core=warn,dbreak_config=warn,\
dbreak_driver=warn,dbreak_erd=warn,dbreak_term=warn,dbreak_ai=warn,dbreak_mcp=warn,dbreak_ui=warn";

/// The log file's filter: `info` from DBreak, warnings from dependencies.
const FILE_FILTER: &str = "warn,dbreak=info,dbreak_core=info,dbreak_config=info,\
dbreak_driver=info,dbreak_erd=info,dbreak_term=info,dbreak_ai=info,dbreak_mcp=info,dbreak_ui=info";

/// The current run's log file name.
pub const LOG_FILE: &str = "dbreak.log";
/// Log files kept: this run's and the ones before (`dbreak.1.log` …).
pub const KEEP: usize = 5;
/// A log file stops growing here (a note marks the cut).
pub const MAX_BYTES: u64 = 2_000_000;

/// The folder this run logs to, when it has a file.
static LOG_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Installs the global subscriber (stderr only). Safe to call once at start.
pub fn init() {
    init_with(DEFAULT_FILTER.to_owned(), None);
}

/// [`init`] plus the log file in `dir` (rotated first). A folder that
/// cannot be written leaves stderr only, with a warning there.
pub fn init_with_file(dir: &Path) {
    init_with(DEFAULT_FILTER.to_owned(), Some(dir));
}

/// `dbreak --mcp`: like [`init`], but the default also shows `info` from
/// `dbreak_mcp` (the start line and one line per tool call, on stderr).
pub fn init_headless_mcp() {
    init_with(format!("{DEFAULT_FILTER},dbreak_mcp=info"), None);
}

/// The folder of this run's log file (`None`: stderr only).
pub fn log_dir() -> Option<&'static Path> {
    LOG_DIR.get().map(PathBuf::as_path)
}

fn init_with(default_filter: String, dir: Option<&Path>) {
    let filter = std::env::var("DBREAK_LOG")
        .or_else(|_| std::env::var("RUST_LOG"))
        .ok()
        .and_then(|s| EnvFilter::try_new(s).ok())
        .unwrap_or_else(|| EnvFilter::new(default_filter));
    let stderr = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_target(true)
        .with_filter(filter);
    let mut file_error = None;
    let file = dir.and_then(|d| match CappedFile::start(d) {
        Ok(w) => {
            let _ignored = LOG_DIR.set(d.to_owned());
            Some(
                tracing_subscriber::fmt::layer()
                    .with_writer(w)
                    .with_ansi(false)
                    .with_target(true)
                    .with_filter(EnvFilter::new(FILE_FILTER)),
            )
        }
        Err(e) => {
            file_error = Some(format!("log file in {}: {e}", d.display()));
            None
        }
    });
    // `try_init` so a second call (or a test harness) is not fatal.
    let _ignored = tracing_subscriber::registry()
        .with(stderr)
        .with(file)
        .try_init();
    if let Some(e) = file_error {
        tracing::warn!("{e}");
    }
}

/// Moves `dbreak.log` to `dbreak.1.log` (and so on), dropping the oldest,
/// so this run starts a fresh file. Missing files are fine.
pub fn rotate(dir: &Path) -> std::io::Result<()> {
    let name = |n: usize| {
        if n == 0 {
            dir.join(LOG_FILE)
        } else {
            dir.join(format!("dbreak.{n}.log"))
        }
    };
    for n in (0..KEEP - 1).rev() {
        let from = name(n);
        if from.exists() {
            std::fs::rename(&from, name(n + 1))?;
        }
    }
    Ok(())
}

/// The last `n` lines of this run's log file (empty without one).
pub fn tail(n: usize) -> Vec<String> {
    let Some(dir) = log_dir() else {
        return Vec::new();
    };
    tail_of(&dir.join(LOG_FILE), n)
}

fn tail_of(path: &Path, n: usize) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..]
        .iter()
        .map(|l| (*l).to_owned())
        .collect()
}

/// The log file writer: appends until [`MAX_BYTES`], then writes one note
/// and drops the rest of the run's lines.
#[derive(Clone)]
struct CappedFile(Arc<Mutex<Capped>>);

struct Capped {
    file: std::fs::File,
    written: u64,
    full: bool,
}

/// Create `dir` for this user only; one that exists is tightened.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if std::fs::metadata(dir)?.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(())
}

impl CappedFile {
    fn start(dir: &Path) -> std::io::Result<CappedFile> {
        private_dir(dir)?;
        rotate(dir)?;
        let mut o = std::fs::OpenOptions::new();
        o.create(true).write(true).truncate(true);
        // Errors in the log name hosts and files: this user only.
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            o.mode(0o600);
        }
        let file = o.open(dir.join(LOG_FILE))?;
        Ok(CappedFile(Arc::new(Mutex::new(Capped {
            file,
            written: 0,
            full: false,
        }))))
    }
}

impl Write for CappedFile {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let Ok(mut c) = self.0.lock() else {
            return Ok(buf.len());
        };
        if c.full {
            return Ok(buf.len());
        }
        if c.written + buf.len() as u64 > MAX_BYTES {
            c.full = true;
            c.file
                .write_all(b"-- log file full (2 MB); the rest of this run is on stderr only\n")?;
            return Ok(buf.len());
        }
        c.file.write_all(buf)?;
        c.written += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self.0.lock() {
            Ok(mut c) => c.file.flush(),
            Err(_) => Ok(()),
        }
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for CappedFile {
    type Writer = CappedFile;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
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

    #[cfg(unix)]
    #[test]
    fn the_log_is_readable_by_this_user_only() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = std::env::temp_dir().join(format!("dbreak-log-mode-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        super::CappedFile::start(&dir).unwrap();
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join(super::LOG_FILE)), 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn rotate_keeps_the_last_runs_and_drops_the_oldest() {
        let dir = std::env::temp_dir().join(format!("dbreak-logrot-{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir_all(&dir).unwrap();
        for run in 0..7 {
            super::rotate(&dir).unwrap();
            std::fs::write(dir.join(super::LOG_FILE), format!("run {run}\n")).unwrap();
        }
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "dbreak.1.log",
                "dbreak.2.log",
                "dbreak.3.log",
                "dbreak.4.log",
                "dbreak.log"
            ]
        );
        assert_eq!(super::tail_of(&dir.join("dbreak.log"), 5), ["run 6"]);
        assert_eq!(super::tail_of(&dir.join("dbreak.4.log"), 5), ["run 2"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_log_file_stops_at_its_cap_with_one_note() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("dbreak-logcap-{}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        let mut w = super::CappedFile::start(&dir).unwrap();
        let line = vec![b'x'; 999];
        for _ in 0..(super::MAX_BYTES / 1000 + 50) {
            w.write_all(&line).unwrap();
            w.write_all(b"\n").unwrap();
        }
        w.flush().unwrap();
        let text = std::fs::read_to_string(dir.join(super::LOG_FILE)).unwrap();
        assert!(
            text.len() as u64 <= super::MAX_BYTES + 100,
            "{}",
            text.len()
        );
        assert_eq!(text.matches("log file full").count(), 1);
        let tail = super::tail_of(&dir.join(super::LOG_FILE), 2);
        assert!(tail[1].starts_with("-- log file full"), "{tail:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
