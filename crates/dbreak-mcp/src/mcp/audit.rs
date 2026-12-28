//! X17 (P1): the MCP audit log, `<workspace>/mcp-audit.jsonl`.
//!
//! One JSON line per tool call that reaches [`super::tools::call_by`], from
//! every way in: `dbreak --mcp` (stdio), the in-app HTTP server, the
//! Assistant's own agent and an agent CLI's per-run server. A line says
//! when, through what, which client (when the client said its name), the
//! tool, the source, the statement, and what happened: ok (with the row
//! count), refused (with the reason) or an error. **Never a row value**:
//! the row count is a number, and errors are the ones the caller got (under
//! `schema_only` their quoted values are already hidden). Statements pass
//! through `sql::redact_secrets` first (decision D6: passwords in
//! `ALTER USER … PASSWORD '…'`, `IDENTIFIED BY '…'` and connection strings
//! are written as `'***'`).
//!
//! The file is 0600 on Unix, rotated at [`MAX_BYTES`] keeping [`KEEP`]
//! files (`mcp-audit.1.jsonl` is the one before), and can be switched off
//! (Settings → MCP). Two processes (the app and `dbreak --mcp`) may append
//! to the same file; each line is one `write` in append mode.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

/// The current audit file's name.
pub const FILE: &str = "mcp-audit.jsonl";
/// Rotate when the file grows past this.
pub const MAX_BYTES: u64 = 10_000_000;
/// Files kept: the current one and the ones before.
pub const KEEP: usize = 5;
/// The longest reason / statement kept in a line (characters).
const MAX_TEXT: usize = 4000;

/// Who made a call: the way in (`stdio`, `http`, `assistant`, `agent-cli`,
/// `preview`) and the client's own name when it gave one.
#[derive(Clone, Debug, Default)]
pub struct Caller {
    pub via: &'static str,
    pub client: Option<String>,
}

impl Caller {
    pub fn via(via: &'static str) -> Self {
        Self { via, client: None }
    }
}

/// What a call ended with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Ok,
    /// A safety rule said no (read-only check, privacy, access mode).
    Refused,
    /// Anything else that failed (bad table name, database error).
    Error,
}

impl Outcome {
    pub fn label(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Refused => "refused",
            Outcome::Error => "error",
        }
    }

    /// The outcome of an error message: DBreak's refusals start with
    /// `refused`.
    pub fn of_error(msg: &str) -> Self {
        if msg.trim_start().starts_with("refused") {
            Outcome::Refused
        } else {
            Outcome::Error
        }
    }
}

/// One line of the audit file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// Local time, RFC 3339 with the offset.
    pub ts: String,
    pub via: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The statement(s), secrets redacted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sql: Option<String>,
    pub outcome: Outcome,
    /// Why it was refused or failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// `run_query`: rows read from the database (a count, never values).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rows: Option<u64>,
    /// The rows were kept from the caller (privacy / share rows off).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub withheld: bool,
    /// `propose_change`: the proposal it queued.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<String>,
    pub ms: u64,
}

impl Entry {
    /// An entry stamped now, with the statement redacted and clipped.
    pub fn now(caller: &Caller, tool: &str) -> Self {
        Self {
            ts: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
            via: caller.via.to_owned(),
            client: caller.client.clone(),
            tool: tool.to_owned(),
            source: None,
            sql: None,
            outcome: Outcome::Ok,
            reason: None,
            rows: None,
            withheld: false,
            proposal: None,
            ms: 0,
        }
    }

    pub fn with_sql(mut self, sql: Option<&str>) -> Self {
        self.sql = sql.map(|s| clip(&crate::sql::redact_secrets(s)));
        self
    }

    pub fn with_reason(mut self, reason: &str) -> Self {
        self.outcome = Outcome::of_error(reason);
        // Review W10: an error can quote the statement, password included.
        self.reason = Some(clip(&crate::sql::redact_secrets(reason)));
        self
    }
}

fn clip(s: &str) -> String {
    dbreak_core::text::clip_chars(s, MAX_TEXT).to_owned()
}

/// The audit file of one workspace.
pub struct AuditLog {
    dir: PathBuf,
    on: AtomicBool,
    write: Mutex<()>,
}

impl AuditLog {
    /// The log in folder `dir` (the workspace folder), switched on.
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
            on: AtomicBool::new(true),
            write: Mutex::new(()),
        }
    }

    pub fn set_enabled(&self, on: bool) {
        self.on.store(on, Ordering::Relaxed);
    }

    pub fn enabled(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    /// The current file.
    pub fn path(&self) -> PathBuf {
        self.dir.join(FILE)
    }

    fn rotated(&self, n: usize) -> PathBuf {
        if n == 0 {
            self.path()
        } else {
            self.dir.join(format!("mcp-audit.{n}.jsonl"))
        }
    }

    /// Append `e` (nothing when switched off). Failures are logged, never
    /// returned: a full disk must not turn into a tool error.
    pub fn record(&self, e: &Entry) {
        if !self.enabled() {
            return;
        }
        let Ok(mut line) = serde_json::to_string(e) else {
            return;
        };
        line.push('\n');
        let _guard = self
            .write
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Err(err) = self.append(line.as_bytes()) {
            tracing::warn!("MCP audit log {}: {err}", self.path().display());
        }
    }

    fn append(&self, line: &[u8]) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.path();
        if std::fs::metadata(&path).is_ok_and(|m| m.len() + line.len() as u64 > MAX_BYTES) {
            for n in (0..KEEP - 1).rev() {
                let from = self.rotated(n);
                if from.exists() {
                    std::fs::rename(&from, self.rotated(n + 1))?;
                }
            }
        }
        let mut o = std::fs::OpenOptions::new();
        o.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let mut f = o.open(&path)?;
        f.write_all(line)
    }

    /// The last `n` entries of the current file, newest last (lines that do
    /// not parse are skipped).
    pub fn recent(&self, n: usize) -> Vec<Entry> {
        let Ok(text) = std::fs::read_to_string(self.path()) else {
            return Vec::new();
        };
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(n)..]
            .iter()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dbreak-audit-{tag}-{}", std::process::id()));
        if d.exists() {
            std::fs::remove_dir_all(&d).unwrap();
        }
        d
    }

    #[test]
    fn entries_round_trip_and_hide_passwords() {
        let dir = temp("rt");
        let log = AuditLog::new(&dir);
        let e = Entry::now(&Caller::via("http"), "run_query")
            .with_sql(Some("alter user bob password 'hunter22'"))
            .with_reason("refused: `alter` may write or change the session");
        log.record(&e);
        let text = std::fs::read_to_string(log.path()).unwrap();
        assert!(!text.contains("hunter22"), "{text}");
        let back = log.recent(10);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].outcome, Outcome::Refused);
        assert_eq!(back[0].via, "http");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(log.path()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        log.set_enabled(false);
        log.record(&e);
        assert_eq!(log.recent(10).len(), 1, "off: nothing written");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_file_rotates_and_keeps_five() {
        let dir = temp("rot");
        let log = AuditLog::new(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for n in 0..7 {
            // A full file, then one more line rotates it.
            std::fs::write(log.path(), vec![b'x'; MAX_BYTES as usize]).unwrap();
            log.record(&Entry::now(&Caller::via("stdio"), &format!("t{n}")));
        }
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names.len(), KEEP, "{names:?}");
        assert_eq!(log.recent(5).len(), 1);
        assert_eq!(log.recent(5)[0].tool, "t6");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
