//! Query history on disk (`history.jsonl` in the config folder; X7: moved
//! out of the app). One JSON object per line, oldest first; the format is
//! unchanged from W4a.
//!
//! Writing is append-only: every statement run adds one line ([`append`]),
//! so a long history no longer costs a whole-file rewrite per statement.
//! The file is compacted to the last [`LIMIT`] entries (with the latest
//! ok / error marks) by [`rewrite`], which the app calls once at exit when
//! something changed in place, and when the history is cleared.

use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::logging::LogErr;

/// Most recent statements kept (older ones fall off the file).
pub const LIMIT: usize = 500;

/// One statement run from a console, kept in the history panel and on disk.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub when: String,
    pub console: String,
    /// Data source name (V3; empty in older files).
    #[serde(default)]
    pub source: String,
    pub sql: String,
    /// W4a: order number in this run (not saved; set on load).
    #[serde(skip)]
    pub seq: u64,
    /// W4a: did it run without an error? None = older entry / still running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
}

/// The last [`LIMIT`] entries of the file, numbered from 1; empty when the
/// file is missing or unreadable. Lines that do not parse are skipped.
pub fn load(path: &Path) -> Vec<HistoryEntry> {
    make_private(path);
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    parse(&text)
}

fn parse(text: &str) -> Vec<HistoryEntry> {
    // X9 (2): the file is append-only between compactions and can hold far
    // more than LIMIT lines; only the newest LIMIT that parse are decoded.
    let mut h: Vec<HistoryEntry> = text
        .lines()
        .rev()
        .filter_map(|l| serde_json::from_str(l).ok())
        .take(LIMIT)
        .collect();
    h.reverse();
    for (i, e) in h.iter_mut().enumerate() {
        e.seq = i as u64 + 1;
    }
    h
}

/// One file line. Secrets in the statement (`PASSWORD '…'`, connection
/// strings …) are hidden first: the file is never a place for a password
/// (`dbreak_core::sql::redact_secrets`); the panel keeps the text as typed.
fn line(e: &HistoryEntry) -> Option<String> {
    let e = HistoryEntry {
        sql: dbreak_core::sql::redact_secrets(&e.sql),
        ..e.clone()
    };
    serde_json::to_string(&e)
        .log_warn("serialise a history entry")
        .map(|l| l + "\n")
}

/// Add one entry at the end of the file (creating the folder and file).
pub fn append(path: &Path, e: &HistoryEntry) {
    let Some(l) = line(e) else {
        return;
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).log_warn("create the history dir");
    }
    let written = private_options()
        .append(true)
        .open(path)
        .and_then(|mut f| f.write_all(l.as_bytes()));
    if let Err(e) = written {
        tracing::warn!("history not saved: {e}");
    }
}

/// Replace the whole file with `h` (compaction; an empty slice clears it).
pub fn rewrite(path: &Path, h: &[HistoryEntry]) {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).log_warn("create the history dir");
    }
    let body: String = h.iter().filter_map(line).collect();
    let written = private_options()
        .truncate(true)
        .write(true)
        .open(path)
        .and_then(|mut f| f.write_all(body.as_bytes()));
    if let Err(e) = written {
        tracing::warn!("history not saved: {e}");
    }
}

/// Create-or-open with owner-only permissions (0600 on Unix), also for a
/// file an older build created with the default mode.
fn private_options() -> std::fs::OpenOptions {
    let mut o = std::fs::OpenOptions::new();
    o.create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o
}

/// Tighten an existing history file to 0600 (files from older builds).
pub fn make_private(path: &Path) {
    #[cfg(unix)]
    if path.exists() {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .log_warn("make the history file private");
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(n: usize, ok: Option<bool>) -> HistoryEntry {
        HistoryEntry {
            when: "2026-12-06 10:00:00".into(),
            console: "console".into(),
            source: "demo".into(),
            sql: format!("select {n}"),
            seq: 0,
            ok,
        }
    }

    fn temp_file(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dbreak-history-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("history.jsonl")
    }

    #[test]
    fn append_adds_lines_and_load_numbers_them() {
        let p = temp_file("append");
        append(&p, &entry(1, None));
        append(&p, &entry(2, Some(true)));
        let h = load(&p);
        assert_eq!(h.len(), 2);
        assert_eq!((h[0].seq, h[1].seq), (1, 2));
        assert_eq!(h[1].sql, "select 2");
        assert_eq!(h[1].ok, Some(true));
        // Same line format as before X7: `ok` only when known, no `seq`.
        let text = std::fs::read_to_string(&p).expect("file");
        assert!(!text.lines().next().expect("line").contains("\"ok\""));
        assert!(!text.contains("seq"));
        std::fs::remove_dir_all(p.parent().expect("dir")).expect("cleanup");
    }

    #[test]
    fn load_keeps_the_last_limit_entries_and_rewrite_compacts() {
        let p = temp_file("limit");
        let all: Vec<_> = (0..LIMIT + 20).map(|n| entry(n, None)).collect();
        for e in &all {
            append(&p, e);
        }
        let h = load(&p);
        assert_eq!(h.len(), LIMIT);
        assert_eq!(h[0].sql, "select 20");
        assert_eq!(h[LIMIT - 1].seq, LIMIT as u64);
        rewrite(&p, &h[LIMIT - 3..]);
        let h = load(&p);
        assert_eq!(h.len(), 3);
        rewrite(&p, &[]);
        assert!(load(&p).is_empty());
        std::fs::remove_dir_all(p.parent().expect("dir")).expect("cleanup");
    }

    #[test]
    fn unparsable_lines_are_skipped() {
        let h = parse("{\"when\":\"w\",\"console\":\"c\",\"sql\":\"x\"}\nnot json\n");
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].source, "");
    }

    /// Passwords never reach the file, and the file is owner-only.
    #[test]
    fn the_file_hides_secrets_and_is_private() {
        let p = temp_file("secret");
        let mut e = entry(1, Some(true));
        e.sql = "alter user bob with password 'hunter2'".into();
        append(&p, &e);
        rewrite(&p, &[e.clone(), e.clone()]);
        append(&p, &e);
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(!text.contains("hunter2"), "{text}");
        assert_eq!(text.matches("password '***'").count(), 3);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(p.parent().unwrap());
    }
}
