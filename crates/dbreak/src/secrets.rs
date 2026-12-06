//! Data source passwords: the OS keychain (`keyring`, service `dbreak`,
//! formerly `datafastz`, migrated lazily on read;
//! account = data source id), with a session-only memory fallback.
//!
//! Nothing here ever logs a password. Demo / screenshot runs and tests use
//! memory only, so they never trigger a keychain prompt.

use crate::logging::LogErr;
use std::collections::HashMap;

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
    /// Why the keychain is not used, shown in the UI.
    pub note: Option<String>,
}

impl Secrets {
    pub fn new(keychain: bool) -> Self {
        Self {
            keychain,
            memory: HashMap::new(),
            note: (!keychain).then(|| "demo run: passwords are kept for this session only".into()),
        }
    }

    pub fn keychain_enabled(&self) -> bool {
        self.keychain && self.note.is_none()
    }

    /// Keep a password for this session only (never written anywhere).
    pub fn remember(&mut self, id: &str, password: String) {
        self.memory.insert(id.to_owned(), password);
    }

    pub fn get(&mut self, id: &str) -> Option<String> {
        if let Some(p) = self.memory.get(id) {
            return Some(p.clone());
        }
        if !self.keychain_enabled() {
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
}
