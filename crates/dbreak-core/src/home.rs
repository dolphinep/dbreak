//! The user's home folder: one place that knows where it is on each system
//! and how a path under it is shown.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// `$HOME`; on Windows, where it is usually not set, `%USERPROFILE%`.
pub fn dir() -> Option<PathBuf> {
    pick(&|k| std::env::var_os(k), cfg!(windows))
}

fn pick(get: &dyn Fn(&str) -> Option<OsString>, windows: bool) -> Option<PathBuf> {
    let var = |k: &str| get(k).filter(|v| !v.is_empty());
    var("HOME")
        .or_else(|| windows.then(|| var("USERPROFILE")).flatten())
        .map(PathBuf::from)
}

/// `path` for display, with the home folder as `~`.
pub fn label(path: &Path) -> String {
    label_in(path, dir().as_deref())
}

fn label_in(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        None => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_falls_back_to_the_windows_profile_only_there() {
        let only = |k: &str| (k == "USERPROFILE").then(|| OsString::from("/u/cook"));
        assert_eq!(pick(&only, true), Some(PathBuf::from("/u/cook")));
        assert_eq!(pick(&only, false), None);
        let empty = |k: &str| Some(OsString::from(if k == "HOME" { "" } else { "/u/cook" }));
        assert_eq!(pick(&empty, true), Some(PathBuf::from("/u/cook")));
    }

    #[test]
    fn label_shortens_the_home_folder_but_not_a_name_that_starts_like_it() {
        let home = Some(Path::new("/home/ann"));
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(
            label_in(Path::new("/home/ann/x.sql"), home),
            format!("~{sep}x.sql")
        );
        assert_eq!(
            label_in(Path::new("/home/anna/x.sql"), home),
            "/home/anna/x.sql"
        );
        assert_eq!(label_in(Path::new("/home/ann"), home), "~");
    }
}
