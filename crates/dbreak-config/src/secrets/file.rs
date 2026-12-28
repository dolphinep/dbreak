//! X8: the master-password file `~/.config/dbreak/secrets.enc`, used when
//! there is no usable OS keychain (or the user asks for it).
//!
//! The file never holds a key or a password in the clear. Layout (all
//! integers little-endian), version 1:
//!
//! ```text
//! offset size  field
//!      0    8  magic  "DBRKSEC\0"
//!      8    1  format version (1)
//!      9    1  KDF id (1 = argon2id, version 0x13)
//!     10    4  argon2 memory cost in KiB
//!     14    4  argon2 iterations
//!     18    4  argon2 parallelism
//!     22   16  salt (random, per file)
//!     38   24  nonce (random, new on every write)
//!     62    …  XChaCha20-Poly1305 ciphertext + 16-byte tag
//! ```
//!
//! The 62 header bytes are the AEAD associated data, so a changed header
//! (cost, salt, version) fails to decrypt just like a changed body. The
//! plaintext is JSON `{"entries": {"<id>": "<password>"}}`. The key is
//! argon2id(master password, salt) and lives in memory only while the file
//! is unlocked. There is no recovery: a forgotten master password means the
//! saved passwords are gone.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::logging::LogErr;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use zeroize::{Zeroize, Zeroizing};

pub const MAGIC: &[u8; 8] = b"DBRKSEC\0";
pub const VERSION: u8 = 1;
const KDF_ARGON2ID: u8 = 1;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
pub const HEADER_LEN: usize = 8 + 1 + 1 + 4 + 4 + 4 + SALT_LEN + NONCE_LEN;
/// Shortest master password the UI accepts when one is set.
pub const MIN_MASTER_LEN: usize = 8;

/// argon2id cost. Stored in each file, so it can be raised later without
/// breaking old files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KdfParams {
    /// Memory in KiB.
    pub m_kib: u32,
    pub t: u32,
    pub p: u32,
}

/// OWASP's argon2id recommendation (19 MiB, 2 iterations, 1 lane).
pub const DEFAULT_KDF: KdfParams = KdfParams {
    m_kib: 19 * 1024,
    t: 2,
    p: 1,
};

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("not a DBreak secrets file: {0}")]
    Format(String),
    #[error("wrong master password (or the file was changed)")]
    WrongPassword,
    #[error("key derivation failed: {0}")]
    Kdf(String),
    #[error("could not encrypt the secrets file")]
    Encrypt,
    #[error("could not read random bytes: {0}")]
    Random(String),
}

/// An unlocked secrets file: the derived key and the entries, in memory.
pub struct Vault {
    path: PathBuf,
    params: KdfParams,
    salt: [u8; SALT_LEN],
    key: Zeroizing<[u8; 32]>,
    entries: BTreeMap<String, Zeroizing<String>>,
}

impl std::fmt::Debug for Vault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vault")
            .field("path", &self.path)
            .field("entries", &self.entries.len())
            .finish_non_exhaustive()
    }
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Body {
    entries: BTreeMap<String, String>,
}

fn random<const N: usize>() -> Result<[u8; N], VaultError> {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).map_err(|e| VaultError::Random(e.to_string()))?;
    Ok(b)
}

fn derive(master: &str, salt: &[u8], k: KdfParams) -> Result<Zeroizing<[u8; 32]>, VaultError> {
    let params = argon2::Params::new(k.m_kib, k.t, k.p, Some(32))
        .map_err(|e| VaultError::Kdf(e.to_string()))?;
    let argon = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut out = Zeroizing::new([0u8; 32]);
    argon
        .hash_password_into(master.as_bytes(), salt, out.as_mut())
        .map_err(|e| VaultError::Kdf(e.to_string()))?;
    Ok(out)
}

fn header(k: KdfParams, salt: &[u8; SALT_LEN], nonce: &[u8; NONCE_LEN]) -> Vec<u8> {
    let mut h = Vec::with_capacity(HEADER_LEN);
    h.extend_from_slice(MAGIC);
    h.push(VERSION);
    h.push(KDF_ARGON2ID);
    h.extend_from_slice(&k.m_kib.to_le_bytes());
    h.extend_from_slice(&k.t.to_le_bytes());
    h.extend_from_slice(&k.p.to_le_bytes());
    h.extend_from_slice(salt);
    h.extend_from_slice(nonce);
    h
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    let mut a = [0u8; 4];
    a.copy_from_slice(&b[at..at + 4]);
    u32::from_le_bytes(a)
}

/// The parsed header: (params, salt, nonce). Pure.
fn parse_header(b: &[u8]) -> Result<(KdfParams, [u8; SALT_LEN], [u8; NONCE_LEN]), VaultError> {
    if b.len() < HEADER_LEN + 16 {
        return Err(VaultError::Format("file too short".into()));
    }
    if &b[..8] != MAGIC {
        return Err(VaultError::Format("bad magic".into()));
    }
    if b[8] != VERSION {
        return Err(VaultError::Format(format!(
            "format version {} (this DBreak reads {VERSION})",
            b[8]
        )));
    }
    if b[9] != KDF_ARGON2ID {
        return Err(VaultError::Format(format!(
            "unknown key derivation {}",
            b[9]
        )));
    }
    let k = KdfParams {
        m_kib: u32_at(b, 10),
        t: u32_at(b, 14),
        p: u32_at(b, 18),
    };
    // Review #18: the KDF cost comes from the file and is used before the
    // AEAD can tell a damaged header; refuse costs that would exhaust memory
    // or hang the unlock (DBreak writes 19 MiB / 2 / 1).
    if k.m_kib > 1 << 20 || !(1..=64).contains(&k.t) || !(1..=16).contains(&k.p) {
        return Err(VaultError::Format(format!(
            "key derivation cost out of range (m = {} KiB, t = {}, p = {})",
            k.m_kib, k.t, k.p
        )));
    }
    let mut salt = [0u8; SALT_LEN];
    salt.copy_from_slice(&b[22..22 + SALT_LEN]);
    let mut nonce = [0u8; NONCE_LEN];
    nonce.copy_from_slice(&b[38..38 + NONCE_LEN]);
    Ok((k, salt, nonce))
}

fn release(lock: &std::fs::File) {
    if let Err(e) = lock.unlock() {
        tracing::warn!("secrets file: unlock failed: {e}");
    }
}

impl Vault {
    /// A new, empty file protected by `master` (written at once). A file
    /// that is there is never replaced: another DBreak window may have made
    /// it a moment ago.
    pub fn create(path: &Path, master: &str, params: KdfParams) -> Result<Self, VaultError> {
        let salt = random::<SALT_LEN>()?;
        let key = derive(master, &salt, params)?;
        let v = Self {
            path: path.to_owned(),
            params,
            salt,
            key,
            entries: BTreeMap::new(),
        };
        v.locked(|| {
            if !matches!(path.try_exists(), Ok(false)) {
                return Err(VaultError::Format(
                    "a secrets file is there already: unlock it with its master password".into(),
                ));
            }
            v.save()
        })?;
        Ok(v)
    }

    /// Unlock an existing file.
    pub fn open(path: &Path, master: &str) -> Result<Self, VaultError> {
        let bytes = std::fs::read(path)?;
        let (params, salt, nonce) = parse_header(&bytes)?;
        let key = derive(master, &salt, params)?;
        let cipher = XChaCha20Poly1305::new_from_slice(key.as_ref())
            .map_err(|_| VaultError::Kdf("key length".into()))?;
        let plain = Zeroizing::new(
            cipher
                .decrypt(
                    &XNonce::from(nonce),
                    Payload {
                        msg: &bytes[HEADER_LEN..],
                        aad: &bytes[..HEADER_LEN],
                    },
                )
                .map_err(|_| VaultError::WrongPassword)?,
        );
        let mut body: Body = serde_json::from_slice(&plain)
            .map_err(|e| VaultError::Format(format!("content: {e}")))?;
        let entries = std::mem::take(&mut body.entries)
            .into_iter()
            .map(|(k, v)| (k, Zeroizing::new(v)))
            .collect();
        Ok(Self {
            path: path.to_owned(),
            params,
            salt,
            key,
            entries,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get(&self, id: &str) -> Option<&str> {
        self.entries.get(id).map(|s| s.as_str())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Store (or, with an empty password, remove) one entry and rewrite
    /// the file.
    pub fn set(&mut self, id: &str, password: &str) -> Result<(), VaultError> {
        if password.is_empty() {
            return self.remove(id);
        }
        self.under_lock(|v| {
            v.entries
                .insert(id.to_owned(), Zeroizing::new(password.to_owned()));
            v.save()
        })
    }

    pub fn remove(&mut self, id: &str) -> Result<(), VaultError> {
        self.under_lock(|v| {
            if v.entries.remove(id).is_some() {
                v.save()?;
            }
            Ok(())
        })
    }

    /// Review #34: one change at a time across DBreak instances. Under an
    /// exclusive lock on `secrets.enc.lock` the file is read again and its
    /// entries replace ours, then `change` applies this write on top and
    /// saves: a second instance's passwords are merged, not overwritten.
    fn under_lock(
        &mut self,
        change: impl FnOnce(&mut Self) -> Result<(), VaultError>,
    ) -> Result<(), VaultError> {
        let lock = self.take_lock()?;
        let out = self.reload().and_then(|()| change(self));
        release(&lock);
        out
    }

    /// Run `work` under the same lock, without reading the file again.
    fn locked(&self, work: impl FnOnce() -> Result<(), VaultError>) -> Result<(), VaultError> {
        let lock = self.take_lock()?;
        let out = work();
        release(&lock);
        out
    }

    fn take_lock(&self) -> Result<std::fs::File, VaultError> {
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut o = std::fs::OpenOptions::new();
        o.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600);
        }
        let lock = o.open(self.lock_path())?;
        lock.lock()?;
        Ok(lock)
    }

    /// The lock file next to the secrets file.
    pub fn lock_path(&self) -> PathBuf {
        self.path.with_extension("enc.lock")
    }

    /// Take the entries on disk (written by this or another instance) with
    /// this vault's key. A file under another salt / cost (a new master
    /// password set elsewhere) cannot be merged and is not overwritten.
    fn reload(&mut self) -> Result<(), VaultError> {
        let bytes = match std::fs::read(&self.path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let (params, salt, nonce) = parse_header(&bytes)?;
        if params != self.params || salt != self.salt {
            return Err(VaultError::Format(
                "the file was replaced (another master password?): unlock it again".into(),
            ));
        }
        let cipher = XChaCha20Poly1305::new_from_slice(self.key.as_ref())
            .map_err(|_| VaultError::Kdf("key length".into()))?;
        let plain = Zeroizing::new(
            cipher
                .decrypt(
                    &XNonce::from(nonce),
                    Payload {
                        msg: &bytes[HEADER_LEN..],
                        aad: &bytes[..HEADER_LEN],
                    },
                )
                .map_err(|_| VaultError::WrongPassword)?,
        );
        let mut body: Body = serde_json::from_slice(&plain)
            .map_err(|e| VaultError::Format(format!("content: {e}")))?;
        self.entries = std::mem::take(&mut body.entries)
            .into_iter()
            .map(|(k, v)| (k, Zeroizing::new(v)))
            .collect();
        Ok(())
    }

    /// Encrypt everything under a fresh nonce and replace the file
    /// atomically (temp file + rename; owner-only on Unix).
    fn save(&self) -> Result<(), VaultError> {
        let nonce = random::<NONCE_LEN>()?;
        let head = header(self.params, &self.salt, &nonce);
        let body = Body {
            entries: self
                .entries
                .iter()
                .map(|(k, v)| (k.clone(), v.as_str().to_owned()))
                .collect(),
        };
        let mut plain = Zeroizing::new(
            serde_json::to_vec(&body).map_err(|e| VaultError::Format(e.to_string()))?,
        );
        let mut body = body;
        for v in body.entries.values_mut() {
            v.zeroize();
        }
        let cipher = XChaCha20Poly1305::new_from_slice(self.key.as_ref())
            .map_err(|_| VaultError::Encrypt)?;
        let ct = cipher
            .encrypt(
                &XNonce::from(nonce),
                Payload {
                    msg: &plain,
                    aad: &head,
                },
            )
            .map_err(|_| VaultError::Encrypt)?;
        plain.zeroize();
        if let Some(dir) = self.path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // Review #19: a temp file of our own (two writers never share one,
        // and a stale file with other permissions is never reused).
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let tmp = self
            .path
            .with_extension(format!("enc.{}.{nanos}.tmp", std::process::id()));
        {
            let mut o = std::fs::OpenOptions::new();
            o.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(0o600);
            }
            let mut f = o.open(&tmp)?;
            f.write_all(&head)?;
            f.write_all(&ct)?;
            f.sync_all()?;
        }
        if let Err(e) = std::fs::rename(&tmp, &self.path) {
            std::fs::remove_file(&tmp).log_warn("remove the temporary secrets file");
            return Err(e.into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cheap parameters so the tests stay fast; the format is the same.
    const TEST_KDF: KdfParams = KdfParams {
        m_kib: 64,
        t: 1,
        p: 1,
    };

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dbreak-vault-test-{}-{name}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir.join("secrets.enc")
    }

    fn contains(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn round_trip_and_no_password_in_the_file() {
        let path = temp("plain");
        let master = "correct horse battery";
        let pws = ["hunter2-pg-prod", "s3cr3t-mysql", "ünïcødé-ไทย-pw"];
        let mut v = Vault::create(&path, master, TEST_KDF).expect("create");
        for (i, pw) in pws.iter().enumerate() {
            v.set(&format!("ds-{i}"), pw).expect("set");
        }
        let bytes = std::fs::read(&path).expect("read");
        assert_eq!(&bytes[..8], MAGIC);
        assert_eq!(bytes[8], VERSION);
        for pw in pws.iter().chain([&master]) {
            assert!(!contains(&bytes, pw.as_bytes()), "{pw:?} found in the file");
        }
        // Neither the ids' passwords nor the key derived from the master.
        assert!(!contains(&bytes, v.key.as_ref()));
        let back = Vault::open(&path, master).expect("open");
        assert_eq!(back.get("ds-2"), Some(pws[2]));
        assert_eq!(back.len(), 3);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn wrong_master_and_tampering_fail() {
        let path = temp("tamper");
        let mut v = Vault::create(&path, "master-one", TEST_KDF).expect("create");
        v.set("a", "pw-a").expect("set");
        assert!(matches!(
            Vault::open(&path, "master-two"),
            Err(VaultError::WrongPassword)
        ));
        // A flipped bit in the body or in the header (here: the cost) fails.
        let good = std::fs::read(&path).expect("read");
        let mut bad = good.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        std::fs::write(&path, &bad).expect("write");
        assert!(Vault::open(&path, "master-one").is_err());
        let mut bad = good.clone();
        bad[14] ^= 1;
        std::fs::write(&path, &bad).expect("write");
        assert!(Vault::open(&path, "master-one").is_err());
        let mut bad = good.clone();
        bad[8] = 9;
        std::fs::write(&path, &bad).expect("write");
        assert!(matches!(
            Vault::open(&path, "master-one"),
            Err(VaultError::Format(_))
        ));
        std::fs::write(&path, &good).expect("write");
        assert_eq!(
            Vault::open(&path, "master-one").expect("open").get("a"),
            Some("pw-a")
        );
    }

    #[test]
    fn every_write_uses_a_new_nonce_and_remove_drops_the_entry() {
        let path = temp("nonce");
        let mut v = Vault::create(&path, "m-password", TEST_KDF).expect("create");
        v.set("a", "one").expect("set");
        let first = std::fs::read(&path).expect("read");
        v.set("a", "one").expect("set");
        let second = std::fs::read(&path).expect("read");
        assert_eq!(first[22..38], second[22..38], "same salt");
        assert_ne!(first[38..62], second[38..62], "new nonce");
        v.set("a", "").expect("remove");
        assert!(Vault::open(&path, "m-password").expect("open").is_empty());
    }

    #[test]
    fn an_absurd_cost_in_the_header_is_refused_before_deriving() {
        for k in [
            KdfParams {
                m_kib: u32::MAX,
                t: 2,
                p: 1,
            },
            KdfParams {
                m_kib: 19_456,
                t: u32::MAX,
                p: 1,
            },
            KdfParams {
                m_kib: 19_456,
                t: 2,
                p: 0,
            },
        ] {
            let mut full = header(k, &[1; SALT_LEN], &[2; NONCE_LEN]);
            full.extend_from_slice(&[0; 16]);
            assert!(
                matches!(parse_header(&full), Err(VaultError::Format(_))),
                "{k:?}"
            );
        }
        // Writes leave no temp file behind.
        let path = temp("tmpfiles");
        let mut v = Vault::create(&path, "m-password", TEST_KDF).expect("create");
        v.set("a", "one").expect("set");
        let mut left: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        // The lock file (review #34) stays; it never holds anything.
        assert_eq!(left, ["secrets.enc", "secrets.enc.lock"], "{left:?}");
        assert_eq!(
            std::fs::metadata(path.with_extension("enc.lock"))
                .map(|m| m.len())
                .ok(),
            Some(0)
        );
    }

    #[test]
    fn the_default_cost_is_stored_in_the_header() {
        let h = header(DEFAULT_KDF, &[1; SALT_LEN], &[2; NONCE_LEN]);
        assert_eq!(h.len(), HEADER_LEN);
        let mut full = h.clone();
        full.extend_from_slice(&[0; 16]);
        let (k, salt, nonce) = parse_header(&full).expect("header");
        assert_eq!(k, DEFAULT_KDF);
        assert_eq!(salt, [1; SALT_LEN]);
        assert_eq!(nonce, [2; NONCE_LEN]);
    }

    #[test]
    fn two_instances_merge_their_writes() {
        // Review #34: before, the last writer's entries replaced the file.
        let dir = std::env::temp_dir().join(format!(
            "dbreak-vault-merge-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let path = dir.join("secrets.enc");
        Vault::create(&path, "master pw 1", TEST_KDF).expect("create");
        let mut a = Vault::open(&path, "master pw 1").expect("a");
        let mut b = Vault::open(&path, "master pw 1").expect("b");
        a.set("ds-a", "from-a").expect("a writes");
        b.set("ds-b", "from-b").expect("b writes");
        a.set("ds-c", "from-a-again").expect("a writes again");
        let again = Vault::open(&path, "master pw 1").expect("reopen");
        assert_eq!(again.get("ds-a"), Some("from-a"));
        assert_eq!(again.get("ds-b"), Some("from-b"));
        assert_eq!(again.get("ds-c"), Some("from-a-again"));
        // A delete in one instance is not undone by the other's next write.
        b.remove("ds-a").expect("b removes");
        a.set("ds-d", "d").expect("a writes");
        let again = Vault::open(&path, "master pw 1").expect("reopen");
        assert_eq!(again.get("ds-a"), None);
        assert_eq!(again.len(), 3);
        // Two windows set the file up at once: the second does not win.
        assert!(Vault::create(&path, "another master", TEST_KDF).is_err());
        assert!(Vault::open(&path, "master pw 1").is_ok());
        // A file re-created under another master password is left alone.
        std::fs::remove_file(&path).expect("rm");
        Vault::create(&path, "another master", TEST_KDF).expect("create 2");
        assert!(a.set("ds-e", "e").is_err());
        let other = Vault::open(&path, "another master").expect("other");
        assert!(other.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }
}
