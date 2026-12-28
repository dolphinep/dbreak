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
//!
//! X8: when there is no usable keychain (`DBREAK_NO_KEYCHAIN=1`, a keyring
//! error, a headless Linux box) or the user asks for it (Settings →
//! Security, `security.toml`), "Save in keychain" goes to the master-password
//! file [`file`] (`~/.config/dbreak/secrets.enc`) instead. It is unlocked
//! once per session; writes made while it is locked wait in memory
//! ([`Secrets::pending`]) until it is. [`command`] runs password commands.

pub mod command;
pub mod file;

use crate::logging::LogErr;
use crate::workspace::PasswordMode;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// X6b: where a connecting source's password comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    /// Known (memory, or no password needed).
    Use(String),
    /// Read the keychain (once per session; empty when it has none).
    Keychain,
    /// Ask the user (the password prompt).
    Prompt,
    /// X8: the session runs the source's password command when it connects
    /// (nothing is kept in memory).
    Command,
}

/// X6b: the password rule for one connect. Pure.
pub fn lookup(mode: &PasswordMode, networked: bool, in_memory: Option<&str>) -> Lookup {
    if !networked {
        return Lookup::Use(String::new());
    }
    if let PasswordMode::Command { .. } = mode {
        return Lookup::Command;
    }
    if let Some(p) = in_memory {
        return Lookup::Use(p.to_owned());
    }
    match mode {
        PasswordMode::Keychain => Lookup::Keychain,
        PasswordMode::Ask | PasswordMode::Session => Lookup::Prompt,
        PasswordMode::Command { .. } => Lookup::Command,
    }
}

/// X8: where "Save in keychain" passwords actually go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// Nowhere: session memory only (demo runs, MCP with no keychain).
    Memory,
    /// The OS keychain.
    Keychain,
    /// The master-password file.
    File,
}

/// X8: `~/.config/dbreak/security.toml` (global, not per workspace).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SecurityPrefs {
    /// Use the master-password file even when a keychain works.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force_master_file: bool,
}

pub const SECURITY_FILE: &str = "security.toml";
pub const SECRETS_FILE: &str = "secrets.enc";

impl SecurityPrefs {
    pub fn load(root: &Path) -> Self {
        let path = root.join(SECURITY_FILE);
        let Some(text) = crate::files::read_text(&path) else {
            return Self::default();
        };
        toml::from_str(&text).unwrap_or_else(|e| {
            tracing::warn!("{SECURITY_FILE}: {e}");
            crate::files::keep_bad(&path);
            Self::default()
        })
    }

    pub fn save(&self, root: &Path) -> std::io::Result<()> {
        let body = toml::to_string(self).map_err(std::io::Error::other)?;
        crate::files::write_atomic(&root.join(SECURITY_FILE), body)
    }
}

/// X8: the backend a run starts with. Pure.
pub fn choose_backend(keychain_allowed: bool, have_file: bool, force_file: bool) -> Backend {
    match (keychain_allowed, have_file) {
        (_, true) if force_file || !keychain_allowed => Backend::File,
        (true, _) => Backend::Keychain,
        (false, _) => Backend::Memory,
    }
}

const SERVICE: &str = "dbreak";
/// Keychain service before the DBreak rename; entries move over lazily (a
/// missing password is looked up here once and re-saved under `SERVICE`).
const OLD_SERVICE: &str = "datafastz";

pub struct Secrets {
    /// X8: where saved passwords go (keychain, master-password file, or
    /// nowhere).
    backend: Backend,
    /// X8: the master-password file, when this run may use one (never in
    /// demo runs or tests unless they pass a temp path).
    file_path: Option<PathBuf>,
    /// X8: the unlocked master-password file.
    vault: Option<file::Vault>,
    /// X8: writes to the master-password file while it is locked
    /// (`None` = delete), applied on unlock.
    pending: Vec<(String, Option<zeroize::Zeroizing<String>>)>,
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
    /// `true`: the OS keychain (no file fallback); `false`: memory only.
    pub fn new(keychain: bool) -> Self {
        let mut s = Self::with_backend(
            if keychain {
                Backend::Keychain
            } else {
                Backend::Memory
            },
            None,
        );
        if !keychain {
            s.note = Some("demo run: passwords are kept for this session only".into());
        }
        s
    }

    /// X8: a store with an explicit backend; `file` is the master-password
    /// file the keychain falls back to (and the `File` backend uses).
    pub fn with_backend(backend: Backend, file: Option<PathBuf>) -> Self {
        let backend = match (backend, &file) {
            (Backend::File, None) => Backend::Memory,
            (b, _) => b,
        };
        Self {
            backend,
            file_path: file,
            vault: None,
            pending: Vec::new(),
            memory: HashMap::new(),
            tried: HashSet::new(),
            transient: HashSet::new(),
            note: None,
        }
    }

    pub fn backend(&self) -> Backend {
        self.backend
    }

    /// X8: the master-password file path, if this run has one.
    pub fn file_path(&self) -> Option<&Path> {
        self.file_path.as_deref()
    }

    /// X8: the master-password file exists (unlock) or not yet (set one).
    pub fn file_exists(&self) -> bool {
        self.file_path.as_deref().is_some_and(Path::exists)
    }

    /// X8: saved passwords live in the master-password file and it is not
    /// unlocked yet: the caller asks for the master password first.
    pub fn locked(&self) -> bool {
        self.backend == Backend::File && self.vault.is_none()
    }

    /// X8: writes waiting for the master password.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// X8: entries in the unlocked master-password file.
    pub fn file_entries(&self) -> Option<usize> {
        self.vault.as_ref().map(file::Vault::len)
    }

    /// X8: one line for Settings → Security and the source editor.
    pub fn backend_label(&self) -> String {
        match self.backend {
            Backend::Keychain => "OS keychain".into(),
            Backend::Memory => "none (session memory only)".into(),
            Backend::File if self.vault.is_some() => "master password file (unlocked)".into(),
            Backend::File if self.file_exists() => "master password file (locked)".into(),
            Backend::File => "master password file (not set up yet)".into(),
        }
    }

    /// X8: unlock the master-password file with `master`, or create it when
    /// it does not exist yet; then apply the waiting writes.
    pub fn unlock(&mut self, master: &str) -> Result<(), file::VaultError> {
        self.unlock_with(master, file::DEFAULT_KDF)
    }

    fn unlock_with(&mut self, master: &str, kdf: file::KdfParams) -> Result<(), file::VaultError> {
        let Some(path) = self.file_path.clone() else {
            return Err(file::VaultError::Format(
                "no secrets file in this run".into(),
            ));
        };
        let mut v = if path.exists() {
            file::Vault::open(&path, master)?
        } else {
            file::Vault::create(&path, master, kdf)?
        };
        // Review #33: a write that fails keeps itself and the ones after it
        // waiting (the vault is not kept, so the next unlock tries again).
        let mut queue = std::mem::take(&mut self.pending).into_iter();
        while let Some((id, pw)) = queue.next() {
            let done = match &pw {
                Some(pw) => v.set(&id, pw),
                None => v.remove(&id),
            };
            if let Err(e) = done {
                self.pending.push((id, pw));
                self.pending.extend(queue);
                return Err(e);
            }
        }
        self.vault = Some(v);
        Ok(())
    }

    /// X8: forget the unlocked file's key (the next saved password asks for
    /// the master password again).
    pub fn lock(&mut self) {
        self.vault = None;
        // Passwords already read stay in memory for this session.
    }

    /// X8: Settings → Security "use a master password file even when a
    /// keychain exists". Saved keychain entries are not moved.
    pub fn set_force_file(&mut self, on: bool) {
        self.backend = match (on, self.backend) {
            (true, _) if self.file_path.is_some() => Backend::File,
            (false, Backend::File) if self.note.is_none() => Backend::Keychain,
            (_, b) => b,
        };
        self.tried.clear();
    }

    pub fn keychain_enabled(&self) -> bool {
        self.backend == Backend::Keychain && self.note.is_none()
    }

    /// Passwords can be kept beyond this session (keychain or file).
    pub fn persistent(&self) -> bool {
        self.keychain_enabled() || self.backend == Backend::File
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
    /// (a miss is not asked again: each read may show an OS prompt) — or the
    /// unlocked master-password file. `None` while the file is locked
    /// (check [`Secrets::locked`]).
    pub fn get(&mut self, id: &str) -> Option<String> {
        if let Some(p) = self.memory.get(id) {
            return Some(p.clone());
        }
        if self.backend == Backend::File {
            return self
                .vault
                .as_ref()
                .and_then(|v| v.get(id))
                .map(str::to_owned);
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

    /// Store a password: keychain (or the master-password file) when
    /// possible, memory otherwise. An empty password removes the entry.
    /// Returns where it went.
    pub fn set(&mut self, id: &str, password: &str) -> Stored {
        if password.is_empty() {
            self.delete(id);
            return Stored::Nothing;
        }
        self.memory.insert(id.to_owned(), password.to_owned());
        self.transient.remove(id);
        self.tried.insert(id.to_owned());
        if self.backend == Backend::File {
            return match self.vault.as_mut() {
                Some(v) => match v.set(id, password) {
                    Ok(()) => Stored::File,
                    Err(e) => {
                        tracing::warn!("secrets file write failed: {e}");
                        Stored::Session
                    }
                },
                None => {
                    self.pending.retain(|(k, _)| k != id);
                    self.pending.push((
                        id.to_owned(),
                        Some(zeroize::Zeroizing::new(password.to_owned())),
                    ));
                    Stored::Pending
                }
            };
        }
        if !self.keychain_enabled() {
            return Stored::Session;
        }
        match keyring::Entry::new(SERVICE, id).and_then(|e| e.set_password(password)) {
            Ok(()) => Stored::Keychain,
            Err(e) => {
                self.unavailable(&e);
                if self.backend == Backend::File {
                    // Fell back to the file: try again there.
                    return self.set(id, password);
                }
                Stored::Session
            }
        }
    }

    pub fn delete(&mut self, id: &str) {
        self.memory.remove(id);
        self.transient.remove(id);
        if self.backend == Backend::File {
            let exists = self.file_exists();
            match self.vault.as_mut() {
                Some(v) => {
                    v.remove(id).log_warn("remove from the secrets file");
                }
                None if exists => {
                    self.pending.retain(|(k, _)| k != id);
                    self.pending.push((id.to_owned(), None));
                }
                None => self.pending.retain(|(k, _)| k != id),
            }
            return;
        }
        if self.keychain_enabled()
            && let Ok(e) = keyring::Entry::new(SERVICE, id)
        {
            match e.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => {}
                Err(err) => tracing::warn!("keychain delete failed: {err}"),
            }
        }
    }

    /// The keychain failed: fall back to the master-password file when this
    /// run has one, else to session memory.
    fn unavailable(&mut self, e: &keyring::Error) {
        tracing::warn!("keychain unavailable: {e}");
        if self.file_path.is_some() {
            self.backend = Backend::File;
            self.note = Some(format!(
                "keychain unavailable ({e}); saved passwords go to the master password file"
            ));
        } else {
            self.note = Some(format!(
                "keychain unavailable ({e}); passwords are kept for this session only"
            ));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stored {
    Keychain,
    /// X8: written to the master-password file.
    File,
    /// X8: waiting for the master password (the file is locked).
    Pending,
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
        assert_eq!(lookup(&Ask, false, None), Lookup::Use(String::new()));
        assert_eq!(
            lookup(&Keychain, true, Some("pw")),
            Lookup::Use("pw".into())
        );
        assert_eq!(lookup(&Ask, true, Some("pw")), Lookup::Use("pw".into()));
        assert_eq!(lookup(&Keychain, true, None), Lookup::Keychain);
        assert_eq!(lookup(&Ask, true, None), Lookup::Prompt);
        assert_eq!(lookup(&Session, true, None), Lookup::Prompt);
        // X8: a command source never uses a remembered password.
        let cmd = Command {
            cmd: "op read op://x".into(),
        };
        assert_eq!(lookup(&cmd, true, Some("old")), Lookup::Command);
        assert_eq!(lookup(&cmd, false, None), Lookup::Use(String::new()));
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
        s.backend = Backend::Keychain;
        s.note = None;
        s.tried.insert("a".into());
        assert_eq!(s.get("a"), None);
    }

    fn temp_root(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dbreak-secrets-test-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    const CHEAP: file::KdfParams = file::KdfParams {
        m_kib: 64,
        t: 1,
        p: 1,
    };

    #[test]
    fn backend_choice() {
        assert_eq!(choose_backend(true, true, false), Backend::Keychain);
        assert_eq!(choose_backend(true, true, true), Backend::File);
        assert_eq!(choose_backend(false, true, false), Backend::File);
        assert_eq!(choose_backend(false, false, false), Backend::Memory);
        assert_eq!(choose_backend(true, false, true), Backend::Keychain);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_write_on_unlock_keeps_the_queue() {
        use std::os::unix::fs::PermissionsExt;
        // Review #33: before, the queue was taken first and lost on error.
        let root = temp_root("queue");
        let path = root.join(SECRETS_FILE);
        let mut s = Secrets::with_backend(Backend::File, Some(path.clone()));
        s.unlock_with("the master pw", CHEAP).expect("create");
        s.lock();
        assert_eq!(s.set("ds-1", "one-pw"), Stored::Pending);
        assert_eq!(s.set("ds-2", "two-pw"), Stored::Pending);
        // The folder refuses writes: the first queued write fails.
        let lock = path.with_extension("enc.lock");
        std::fs::remove_file(&lock).ok();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o500)).expect("chmod");
        let failed = s.unlock("the master pw");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).expect("chmod");
        assert!(failed.is_err());
        assert!(s.locked());
        assert_eq!(s.pending(), 2, "both writes still wait");
        s.unlock("the master pw").expect("unlock");
        assert_eq!(s.pending(), 0);
        let mut again = Secrets::with_backend(Backend::File, Some(path));
        again.unlock("the master pw").expect("open");
        assert_eq!(again.get("ds-1").as_deref(), Some("one-pw"));
        assert_eq!(again.get("ds-2").as_deref(), Some("two-pw"));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn file_backend_waits_for_the_master_password_then_writes_nothing_readable() {
        let root = temp_root("file");
        let path = root.join(SECRETS_FILE);
        let mut s = Secrets::with_backend(Backend::File, Some(path.clone()));
        assert!(s.locked());
        assert!(!s.file_exists());
        assert_eq!(s.set("ds-1", "pg-prod-pw-123"), Stored::Pending);
        assert_eq!(s.set("ds-2", "mysql-pw-456"), Stored::Pending);
        assert_eq!(s.pending(), 2);
        assert!(!path.exists(), "nothing written while locked");
        s.unlock_with("the master pw", CHEAP).expect("create");
        assert!(!s.locked());
        assert_eq!(s.pending(), 0);
        assert_eq!(s.set("ds-3", "third-pw-789"), Stored::File);
        s.delete("ds-2");
        let bytes = std::fs::read(&path).expect("read");
        for pw in [
            "pg-prod-pw-123",
            "mysql-pw-456",
            "third-pw-789",
            "the master pw",
        ] {
            assert!(
                !bytes.windows(pw.len()).any(|w| w == pw.as_bytes()),
                "{pw:?} is readable in secrets.enc"
            );
        }
        // A new session: locked until the master password is given.
        let mut again = Secrets::with_backend(Backend::File, Some(path.clone()));
        assert!(again.locked() && again.file_exists());
        assert_eq!(again.get("ds-1"), None);
        assert!(again.unlock("wrong master").is_err());
        again.unlock("the master pw").expect("open");
        assert_eq!(again.get("ds-1").as_deref(), Some("pg-prod-pw-123"));
        assert_eq!(again.get("ds-2"), None);
        assert_eq!(again.get("ds-3").as_deref(), Some("third-pw-789"));
        // No other file in the folder holds a password either.
        for e in std::fs::read_dir(&root).expect("dir").flatten() {
            let b = std::fs::read(e.path()).expect("read");
            assert!(!b.windows(14).any(|w| w == b"pg-prod-pw-123"));
        }
    }

    #[test]
    fn security_prefs_round_trip() {
        let root = temp_root("prefs");
        assert_eq!(SecurityPrefs::load(&root), SecurityPrefs::default());
        let p = SecurityPrefs {
            force_master_file: true,
        };
        p.save(&root).expect("save");
        assert_eq!(SecurityPrefs::load(&root), p);
    }

    #[test]
    fn forcing_the_file_switches_the_backend_and_back() {
        let mut s = Secrets::with_backend(
            Backend::Keychain,
            Some(temp_root("force").join(SECRETS_FILE)),
        );
        s.set_force_file(true);
        assert_eq!(s.backend(), Backend::File);
        assert!(s.locked());
        s.set_force_file(false);
        assert_eq!(s.backend(), Backend::Keychain);
        // Without a file path there is nothing to force.
        let mut m = Secrets::new(false);
        m.set_force_file(true);
        assert_eq!(m.backend(), Backend::Memory);
    }
}
