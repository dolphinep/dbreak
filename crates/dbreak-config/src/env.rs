//! `DBREAK_*` environment switches, with the pre-rename `DATAFASTZ_*` names
//! still read as a fallback for one release (each fallback leaves a one-line
//! deprecation note that the app prints to Output at start).
//!
//! Also the one-time move of the config directory from `~/.config/datafastz`
//! to `~/.config/dbreak`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Prefix of every switch since the DBreak rename.
pub const PREFIX: &str = "DBREAK_";
/// Prefix before the rename (read as a fallback, deprecated).
pub const OLD_PREFIX: &str = "DATAFASTZ_";

static NOTES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Queue a line for Output (shown once the window is up; stderr for `--mcp`).
pub fn note(line: impl Into<String>) {
    let line = line.into();
    if let Ok(mut n) = NOTES.lock()
        && !n.contains(&line)
    {
        n.push(line);
    }
}

/// Lines queued by `note`, oldest first; empties the queue.
pub fn take_notes() -> Vec<String> {
    NOTES
        .lock()
        .map(|mut n| std::mem::take(&mut *n))
        .unwrap_or_default()
}

/// `DBREAK_<name>`, else the deprecated `DATAFASTZ_<name>` (noted).
pub fn var_os(name: &str) -> Option<OsString> {
    lookup(name, |k| std::env::var_os(k))
}

/// Like `var_os`, as UTF-8 (non-UTF-8 values are ignored).
pub fn var(name: &str) -> Option<String> {
    var_os(name).and_then(|v| v.into_string().ok())
}

/// For `#[ignore]`d live tests (review #38): `DBREAK_<name>` (for example
/// `TEST_PG`). When it is missing the test is about to return early, which
/// the harness reports as "ok", so this prints a visible `SKIPPED` line;
/// with `DBREAK_LIVE=1` (set by `cargo xtask live`) a missing variable is a
/// failure instead.
pub fn live_var(name: &str) -> Option<String> {
    live_var_with(name, var)
}

fn live_var_with(name: &str, get: impl Fn(&str) -> Option<String>) -> Option<String> {
    if let Some(v) = get(name) {
        return Some(v);
    }
    let required = get("LIVE").is_some_and(|v| v == "1");
    assert!(
        !required,
        "DBREAK_LIVE=1 but {PREFIX}{name} is not set: this live test cannot run"
    );
    eprintln!("SKIPPED: {PREFIX}{name} not set; this live test did not run");
    None
}

/// The lookup rule, with the reader injected so tests need no process env.
fn lookup(name: &str, get: impl Fn(&str) -> Option<OsString>) -> Option<OsString> {
    if let Some(v) = get(&format!("{PREFIX}{name}")) {
        return Some(v);
    }
    let old = format!("{OLD_PREFIX}{name}");
    let v = get(&old)?;
    note(format!(
        "{old} is deprecated; use {PREFIX}{name} (the old name stops working in the next release)"
    ));
    Some(v)
}

/// What `migrate_config_dir` did.
#[derive(Debug, PartialEq, Eq)]
pub enum Migration {
    /// No old directory: nothing to do.
    Nothing,
    /// Both exist: the new one wins, the old one is left alone.
    BothExist,
    Moved,
    Failed(String),
}

/// Move `old` to `new` when the old exists and the new does not.
pub fn migrate_dir(old: &Path, new: &Path) -> Migration {
    if !old.is_dir() {
        return Migration::Nothing;
    }
    if new.exists() {
        return Migration::BothExist;
    }
    if let Some(parent) = new.parent()
        && let Err(e) = std::fs::create_dir_all(parent)
    {
        return Migration::Failed(e.to_string());
    }
    match std::fs::rename(old, new) {
        Ok(()) => Migration::Moved,
        Err(e) => Migration::Failed(e.to_string()),
    }
}

/// `~/.config/datafastz` → `~/.config/dbreak`, once; the outcome goes to Output.
pub fn migrate_config_dir() {
    let Some(new) = crate::workspace::config_root() else {
        return;
    };
    let Some(old) = new.parent().map(|p| p.join("datafastz")) else {
        return;
    };
    match migrate_dir(&old, &new) {
        Migration::Nothing => {}
        Migration::Moved => note(
            "settings moved from ~/.config/datafastz to ~/.config/dbreak (DataFastz is now DBreak)",
        ),
        Migration::BothExist => note(
            "both ~/.config/datafastz and ~/.config/dbreak exist; using dbreak, the old folder is left as it is",
        ),
        Migration::Failed(e) => note(format!(
            "could not move ~/.config/datafastz to ~/.config/dbreak ({e}); starting with empty settings"
        )),
    }
}

/// Folder for saved exports: `$DBREAK_EXPORT_DIR`, else `~/Downloads`
/// (X7: moved here from `export.rs`, which stays free of environment reads).
pub fn export_dir() -> PathBuf {
    if let Some(d) = var_os("EXPORT_DIR") {
        return d.into();
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default()
        .join("Downloads")
}

/// The export folder for display, with the home folder as `~`.
pub fn export_dir_label() -> String {
    crate::export::home_label(&export_dir())
}

/// `~/rest` → `$HOME/rest` (review S18: one copy for ssh keys and database
/// files). Only a leading `~/` is expanded; no `~user`, no `$VAR`. Without
/// `HOME` the path is returned as it is.
pub fn expand_home(path: &str) -> PathBuf {
    expand_home_in(path, std::env::var_os("HOME"))
}

fn expand_home_in(path: &str, home: Option<OsString>) -> PathBuf {
    match (path.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => PathBuf::from(path),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_home_only_expands_a_leading_tilde_slash() {
        let home = Some(OsString::from("/home/cook"));
        assert_eq!(
            expand_home_in("~/.ssh/id_ed25519", home.clone()),
            PathBuf::from("/home/cook/.ssh/id_ed25519")
        );
        assert_eq!(expand_home_in("~", home.clone()), PathBuf::from("~"));
        assert_eq!(
            expand_home_in("~other/x", home.clone()),
            PathBuf::from("~other/x")
        );
        assert_eq!(
            expand_home_in("$HOME/x", home.clone()),
            PathBuf::from("$HOME/x")
        );
        assert_eq!(
            expand_home_in("/abs/db.sqlite", home),
            PathBuf::from("/abs/db.sqlite")
        );
        assert_eq!(expand_home_in("~/x", None), PathBuf::from("~/x"));
    }

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        move |k| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.into())
    }

    #[test]
    fn new_name_wins_over_old() {
        let get = env_of(&[("DBREAK_THEME", "light"), ("DATAFASTZ_THEME", "dark")]);
        assert_eq!(lookup("THEME", get), Some("light".into()));
    }

    #[test]
    fn old_name_is_a_noted_fallback() {
        let get = env_of(&[("DATAFASTZ_TEST_ONLY_X", "1")]);
        assert_eq!(lookup("TEST_ONLY_X", get), Some("1".into()));
        let notes = take_notes();
        assert!(
            notes
                .iter()
                .any(|n| n.contains("DATAFASTZ_TEST_ONLY_X is deprecated"))
        );
    }

    #[test]
    fn missing_is_none() {
        assert_eq!(lookup("NOPE", env_of(&[])), None);
    }

    #[test]
    fn dir_migration_moves_once() {
        let base = std::env::temp_dir().join(format!("dbreak-mig-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let old = base.join("datafastz");
        let new = base.join("dbreak");
        assert_eq!(migrate_dir(&old, &new), Migration::Nothing);
        std::fs::create_dir_all(old.join("workspaces")).unwrap();
        std::fs::write(old.join("settings.json"), "{}").unwrap();
        assert_eq!(migrate_dir(&old, &new), Migration::Moved);
        assert!(!old.exists());
        assert!(new.join("settings.json").exists());
        std::fs::create_dir_all(&old).unwrap();
        assert_eq!(migrate_dir(&old, &new), Migration::BothExist);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn live_var_skips_or_fails_when_missing() {
        let set = |k: &str| (k == "TEST_X").then(|| "url".to_owned());
        assert_eq!(live_var_with("TEST_X", set).as_deref(), Some("url"));
        assert_eq!(live_var_with("TEST_Y", |_| None), None);
        let strict = |k: &str| (k == "LIVE").then(|| "1".to_owned());
        let r = std::panic::catch_unwind(|| live_var_with("TEST_Y", strict));
        assert!(r.is_err());
    }
}
