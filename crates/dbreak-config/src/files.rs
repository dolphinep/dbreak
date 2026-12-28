//! The one way to read and write the user's files (review S5): a write is
//! whole or not at all, and a file that exists but cannot be read is never
//! mistaken for an empty one.

use std::io::Write as _;
use std::path::{Path, PathBuf};

/// Write `path` whole or not at all: a temp file of this process in the
/// same folder, synced, then renamed over the old file, so neither a crash,
/// a full disk nor another window ever leaves or sees half a file. Creates
/// the folder. The old file's permissions stay, and a symbolic link (config
/// kept in a dotfiles folder) is followed, not replaced.
pub fn write_atomic(path: &Path, body: impl AsRef<[u8]>) -> std::io::Result<()> {
    write(path, body.as_ref(), false)
}

/// [`write_atomic`], readable by the owner only (0600 on Unix).
pub fn write_private(path: &Path, body: impl AsRef<[u8]>) -> std::io::Result<()> {
    write(path, body.as_ref(), true)
}

fn write(path: &Path, body: &[u8], private: bool) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let name = file_name(&target);
    let tmp = target.with_file_name(format!(".{name}.{}.{nanos}.tmp", std::process::id()));
    let mut o = std::fs::OpenOptions::new();
    // `create_new`: never through a file or link planted at that name.
    o.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let written = o
        .open(&tmp)
        .and_then(|mut f| {
            if !private && let Ok(old) = std::fs::metadata(&target) {
                f.set_permissions(old.permissions())?;
            }
            f.write_all(body)?;
            f.sync_all()
        })
        .and_then(|()| std::fs::rename(&tmp, &target));
    if written.is_err() {
        // Best effort: the error that matters is `written`.
        std::fs::remove_file(&tmp).ok();
    }
    written
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(|| "file".into(), |n| n.to_string_lossy().into_owned())
}

/// What [`read`] found.
#[derive(Debug, PartialEq, Eq)]
pub enum Found {
    /// No such file: the caller's defaults are right.
    Missing,
    Text(String),
    /// The file is there but is not text we can read (permissions, not
    /// UTF-8 …). `copy` is where its bytes were kept; `None` = they could
    /// not be copied, so the file must not be written over.
    Unreadable {
        error: String,
        copy: Option<PathBuf>,
    },
}

/// Read a text file, telling "missing" from "unreadable" (review H15).
pub fn read(path: &Path) -> Found {
    match std::fs::read_to_string(path) {
        Ok(t) => Found::Text(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Found::Missing,
        Err(e) => Found::Unreadable {
            copy: keep_bad(path),
            error: e.to_string(),
        },
    }
}

/// The text of `path`, or `None` when it is missing or unreadable; an
/// unreadable file is logged and kept aside first ([`keep_bad`]).
pub fn read_text(path: &Path) -> Option<String> {
    match read(path) {
        Found::Text(t) => Some(t),
        Found::Missing => None,
        Found::Unreadable { error, .. } => {
            tracing::warn!("{}: {error}", file_name(path));
            None
        }
    }
}

/// Copy a file that does not read as what it should be to `<name>.bad`
/// (`.bad-2`, … when an earlier, different one is there) before anything
/// writes over it. Returns the copy; `None` when it could not be made.
pub fn keep_bad(path: &Path) -> Option<PathBuf> {
    let body = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            tracing::warn!("{} cannot be read at all: {e}", file_name(path));
            return None;
        }
    };
    let name = file_name(path);
    for n in 1..100 {
        let bad = path.with_file_name(if n == 1 {
            format!("{name}.bad")
        } else {
            format!("{name}.bad-{n}")
        });
        match std::fs::read(&bad) {
            Ok(old) if old == body => return Some(bad),
            Ok(_) => {}
            Err(_) => {
                return match write_private(&bad, &body) {
                    Ok(()) => {
                        tracing::warn!("{name} is kept as {}", file_name(&bad));
                        Some(bad)
                    }
                    Err(e) => {
                        tracing::warn!("{name} could not be kept aside: {e}");
                        None
                    }
                };
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dbreak-files-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_write_replaces_the_file_and_leaves_no_temp_file() {
        let d = dir("write");
        let p = d.join("sub/a.toml");
        write_atomic(&p, "one").unwrap();
        write_atomic(&p, "two").unwrap();
        assert_eq!(read(&p), Found::Text("two".into()));
        assert_eq!(std::fs::read_dir(d.join("sub")).unwrap().count(), 1);
        std::fs::remove_dir_all(&d).ok();
    }

    #[cfg(unix)]
    #[test]
    fn permissions_and_links_survive_a_write() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("perm");
        let real = d.join("real.toml");
        std::fs::write(&real, "old").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o640)).unwrap();
        let link = d.join("link.toml");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        write_atomic(&link, "new").unwrap();
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "new");
        let mode = |p: &Path| p.metadata().unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&real), 0o640);
        let secret = d.join("secret");
        write_private(&secret, "x").unwrap();
        assert_eq!(mode(&secret), 0o600);
        std::fs::remove_dir_all(&d).ok();
    }

    /// Review H15: TIS-620 text is not UTF-8; it is unreadable, not empty.
    #[test]
    fn an_unreadable_file_is_kept_and_never_called_empty() {
        let d = dir("bad");
        let p = d.join("q.sql");
        assert_eq!(read(&p), Found::Missing);
        std::fs::write(&p, [0xA1, 0xD2, 0xE1]).unwrap();
        let Found::Unreadable { copy, .. } = read(&p) else {
            panic!("unreadable");
        };
        assert_eq!(copy, Some(d.join("q.sql.bad")));
        assert_eq!(read_text(&p), None);
        // The same bytes are kept once, other bytes beside them.
        std::fs::write(&p, [0xFF, 0xFE]).unwrap();
        assert_eq!(keep_bad(&p), Some(d.join("q.sql.bad-2")));
        assert_eq!(
            std::fs::read(d.join("q.sql.bad")).unwrap(),
            [0xA1, 0xD2, 0xE1]
        );
        std::fs::remove_dir_all(&d).ok();
    }
}
