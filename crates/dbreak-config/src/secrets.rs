//! Data source passwords: the OS keychain (`keyring`, service `dbreak`,
//! formerly `datafastz`, migrated lazily on read;
//! account = data source id), with a session-only memory fallback.
//!
//! Nothing here ever logs a password. Demo / screenshot runs and tests use
//! memory only, so they never trigger a keychain prompt.
//!
//! X6b: nothing reads the keychain at start. A source's password is looked
//! up when it connects ([`lookup`] by its [`PasswordMode`]); the keychain is
//! asked at most once per id per session ([`Secrets::get`]) and written only
//! by [`Secrets::set`] (Save with "Save in keychain").

use crate::logging::LogErr;
use crate::workspace::PasswordMode;
use std::collections::{HashMap, HashSet};

/// X6b: where a connecting source's password comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    /// Known (memory, or no password needed).
    Use(String),
    /// Read the keychain (once per session; empty when it has none).
    Keychain,
    /// Ask the user (the password prompt).
    Prompt,
}

/// X6b: the password rule for one connect. Pure.
pub fn lookup(mode: PasswordMode, networked: bool, in_memory: Option<&str>) -> Lookup {
    if !networked {
        return Lookup::Use(String::new());
    }
    if let Some(p) = in_memory {
        return Lookup::Use(p.to_owned());
    }
    match mode {
        PasswordMode::Keychain => Lookup::Keychain,
        PasswordMode::Ask | PasswordMode::Session => Lookup::Prompt,
    }
}

const SERVICE: &str = "dbreak";
/// Keychain service before the DBreak rename; entries move over lazily (a
/// missing password is looked up here once and re-saved under `SERVICE`).
const OLD_SERVICE: &str = "datafastz";

pub struct Secrets {
    /// Use the OS keychain at all (off in demo runs).
    keychain: bool,
    /// Session-only passwords: env / demo sources, and anything the keychain
    /// refused. Checked before the keychain.
    memory: HashMap<String, String>,
    /// X6b: ids the keychain was already asked for this session.
    tried: HashSet<String>,
    /// X6b: passwords typed in the prompt without "remember for this
    /// session": dropped when the source disconnects.
    transient: HashSet<String>,
    /// Why the keychain is not used, shown in the UI.
    pub note: Option<String>,
}

impl Secrets {
    pub fn new(keychain: bool) -> Self {
        Self {
            keychain,
            memory: HashMap::new(),
            tried: HashSet::new(),
            transient: HashSet::new(),
            note: (!keychain).then(|| "demo run: passwords are kept for this session only".into()),
        }
    }

    pub fn keychain_enabled(&self) -> bool {
        self.keychain && self.note.is_none()
    }

    /// Keep a password for this session only (never written anywhere).
    pub fn remember(&mut self, id: &str, password: String) {
        self.transient.remove(id);
        self.memory.insert(id.to_owned(), password);
    }

    /// X6b: keep a password only until [`Secrets::forget_transient`] (the
    /// source disconnects).
    pub fn remember_transient(&mut self, id: &str, password: String) {
        self.memory.insert(id.to_owned(), password);
        self.transient.insert(id.to_owned());
    }

    /// X6b: drop a transient password (on disconnect).
    pub fn forget_transient(&mut self, id: &str) {
        if self.transient.remove(id) {
            self.memory.remove(id);
        }
    }

    /// X6b: the password held in memory, never the keychain.
    pub fn peek(&self, id: &str) -> Option<String> {
        self.memory.get(id).cloned()
    }

    /// X6b: forget a password in memory only (the keychain is not touched).
    pub fn forget(&mut self, id: &str) {
        self.memory.remove(id);
        self.transient.remove(id);
    }

    /// Memory, else the keychain — asked at most once per id per session
    /// (a miss is not asked again: each read may show an OS prompt).
    pub fn get(&mut self, id: &str) -> Option<String> {
        if let Some(p) = self.memory.get(id) {
            return Some(p.clone());
        }
        if !self.keychain_enabled() || !self.tried.insert(id.to_owned()) {
            return None;
        }
        match keyring::Entry::new(SERVICE, id).and_then(|e| e.get_password()) {
            Ok(p) => {
                // Read once per session: a later read may prompt again.
                self.memory.insert(id.to_owned(), p.clone());
                Some(p)
            }
            Err(keyring::Error::NoEntry) => self.migrate_old(id),
            Err(e) => {
                self.unavailable(&e);
                None
            }
        }
    }

    /// A password saved under the pre-rename service: re-save it under the
    /// new one, drop the old entry, and return it.
    fn migrate_old(&mut self, id: &str) -> Option<String> {
        let old = keyring::Entry::new(OLD_SERVICE, id).ok()?;
        let p = old.get_password().ok()?;
        if let Ok(e) = keyring::Entry::new(SERVICE, id)
            && e.set_password(&p).is_ok()
        {
            old.delete_credential()
                .log_warn("delete the old keychain entry");
            crate::env::note(format!(
                "moved the password of source {id} to the keychain service \"{SERVICE}\""
            ));
        }
        self.memory.insert(id.to_owned(), p.clone());
        Some(p)
    }

    /// Store a password: keychain when possible, memory otherwise. An empty
    /// password removes the entry. Returns where it went.
    pub fn set(&mut self, id: &str, password: &str) -> Stored {
        if password.is_empty() {
            self.delete(id);
            return Stored::Nothing;
        }
        self.memory.insert(id.to_owned(), password.to_owned());
        self.transient.remove(id);
        self.tried.insert(id.to_owned());
        if !self.keychain_enabled() {
            return Stored::Session;
        }
        match keyring::Entry::new(SERVICE, id).and_then(|e| e.set_password(password)) {
            Ok(()) => Stored::Keychain,
            Err(e) => {
                self.unavailable(&e);
                Stored::Session
            }
        }
    }

    pub fn delete(&mut self, id: &str) {
        self.memory.remove(id);
        self.transient.remove(id);
        if self.keychain_enabled()
            && let Ok(e) = keyring::Entry::new(SERVICE, id)
        {
            match e.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(err) => tracing::warn!("keychain delete failed: {err}"),
            }
        }
    }

    fn unavailable(&mut self, e: &keyring::Error) {
        tracing::warn!("keychain unavailable: {e}");
        self.note = Some(format!(
            "keychain unavailable ({e}); passwords are kept for this session only"
        ));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stored {
    Keychain,
    Session,
    Nothing,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_only_store() {
        let mut s = Secrets::new(false);
        assert!(s.note.is_some());
        assert_eq!(s.get("a"), None);
        assert_eq!(s.set("a", "pw"), Stored::Session);
        assert_eq!(s.get("a").as_deref(), Some("pw"));
        assert_eq!(s.set("a", ""), Stored::Nothing);
        assert_eq!(s.get("a"), None);
    }

    #[test]
    fn lookup_never_asks_the_keychain_for_files_memory_or_prompted_modes() {
        use PasswordMode::*;
        assert_eq!(lookup(Ask, false, None), Lookup::Use(String::new()));
        assert_eq!(lookup(Keychain, true, Some("pw")), Lookup::Use("pw".into()));
        assert_eq!(lookup(Ask, true, Some("pw")), Lookup::Use("pw".into()));
        assert_eq!(lookup(Keychain, true, None), Lookup::Keychain);
        assert_eq!(lookup(Ask, true, None), Lookup::Prompt);
        assert_eq!(lookup(Session, true, None), Lookup::Prompt);
    }

    #[test]
    fn transient_passwords_go_on_disconnect_remembered_ones_stay() {
        let mut s = Secrets::new(false);
        s.remember_transient("a", "once".into());
        s.remember("b", "kept".into());
        assert_eq!(s.peek("a").as_deref(), Some("once"));
        s.forget_transient("a");
        s.forget_transient("b");
        assert_eq!(s.peek("a"), None);
        assert_eq!(s.peek("b").as_deref(), Some("kept"));
    }

    #[test]
    fn the_keychain_is_asked_once_per_id() {
        // With the keychain on but nothing in memory, a second get of the
        // same id must not reach the keychain again: `tried` short-cuts it.
        let mut s = Secrets::new(false);
        s.keychain = true;
        s.note = None;
        s.tried.insert("a".into());
        assert_eq!(s.get("a"), None);
    }
}
