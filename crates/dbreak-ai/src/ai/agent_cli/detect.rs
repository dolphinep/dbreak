//! X10: finding an agent CLI and asking whether it is logged in, without
//! ever triggering a login and without reading the CLI's own files.
//!
//! - Claude Code: `claude auth status --json`; only `loggedIn` and
//!   `authMethod` are read (the reply also names the account: never kept,
//!   shown or logged).
//! - Codex: `codex login status`; only the exit status is used (its text
//!   may show a masked API key).
//! - Copilot CLI, Gemini CLI: no status command; the first run's auth
//!   error says "not logged in".

use crate::ai::AiResult;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use super::process::{self, Exit, Spawn};
use super::{CliKind, LoginCheck};

/// Login state as far as DBreak can tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Login {
    /// Logged in; how ("claude.ai", …) when the CLI says so.
    LoggedIn(Option<String>),
    NotLoggedIn,
    /// No status command, or it failed: the first question will tell.
    Unknown(String),
}

/// What Settings → AI shows for one CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub program: Option<PathBuf>,
    /// First line of `--version`.
    pub version: Option<String>,
    pub login: Login,
}

impl Status {
    /// "claude 2.1.337 found, logged in (claude.ai)".
    pub fn line(&self, kind: CliKind) -> String {
        let Some(p) = &self.program else {
            return format!("not found — install it: {}", kind.install_hint());
        };
        let name = p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| kind.programs()[0].to_owned());
        let ver = self
            .version
            .as_deref()
            .map(|v| format!("{name} {v}"))
            .unwrap_or(name);
        match &self.login {
            Login::LoggedIn(Some(how)) => format!("{ver} found, logged in ({how})"),
            Login::LoggedIn(None) => format!("{ver} found, logged in"),
            Login::NotLoggedIn => format!("{ver} found, not logged in — Log in in Terminal"),
            Login::Unknown(why) => format!("{ver} found; login: {why}"),
        }
    }
}

fn is_exec(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

/// The program for `kind`: the override when set (and executable), else
/// the first of its names on `path` or in [`process::common_dirs`]. Pure
/// apart from file checks.
pub fn find(
    kind: CliKind,
    over: Option<&str>,
    path: Option<&str>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(o) = over.map(str::trim).filter(|o| !o.is_empty()) {
        let p = PathBuf::from(o);
        return is_exec(&p).then_some(p);
    }
    let sep = if cfg!(windows) { ';' } else { ':' };
    let mut dirs: Vec<PathBuf> = path
        .unwrap_or_default()
        .split(sep)
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .collect();
    dirs.extend(process::common_dirs(home));
    for name in kind.programs() {
        for d in &dirs {
            for file in exe_names(name) {
                let p = d.join(&file);
                if is_exec(&p) {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn exe_names(name: &str) -> Vec<String> {
    if cfg!(windows) {
        vec![
            format!("{name}.exe"),
            format!("{name}.cmd"),
            name.to_owned(),
        ]
    } else {
        vec![name.to_owned()]
    }
}

/// `claude auth status --json` → login. Reads two fields only. Pure.
pub fn parse_claude_auth(json: &str) -> Login {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return Login::Unknown("could not read `claude auth status`".into());
    };
    match v.get("loggedIn").and_then(serde_json::Value::as_bool) {
        Some(true) => Login::LoggedIn(
            v.get("authMethod")
                .and_then(serde_json::Value::as_str)
                // A short known word only, never free text from the reply.
                .filter(|m| {
                    m.len() <= 24
                        && m.chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
                })
                .map(str::to_owned),
        ),
        Some(false) => Login::NotLoggedIn,
        None => Login::Unknown("`claude auth status` did not say".into()),
    }
}

/// Run `program args…` briefly in a scratch folder with the minimal
/// environment; stdout (capped) and the exit status.
fn quick(
    program: &Path,
    args: &[&str],
    secs: u64,
    env: &[(String, String)],
) -> AiResult<(bool, String)> {
    // v0.2 review: the per-user scratch base, not the shared temp folder
    // (a CLI reads project instruction files from its working folder and
    // its parents); the temp folder only when that cannot be made.
    let cwd = {
        let base = super::default_scratch();
        if super::private_base(&base).is_ok() {
            base
        } else {
            std::env::temp_dir()
        }
    };
    let extra: Vec<PathBuf> = program
        .parent()
        .map(Path::to_path_buf)
        .into_iter()
        .collect();
    let s = Spawn {
        program: program.to_path_buf(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        env: process::child_env(std::env::vars_os(), &extra, env),
        cwd,
        stdin: None,
    };
    let mut out = String::new();
    let exit = process::run(
        &s,
        Duration::from_secs(secs),
        &AtomicBool::new(false),
        |l| {
            if out.len() < 16 * 1024 {
                out.push_str(l);
                out.push('\n');
            }
        },
    )?;
    match exit {
        Exit::Done { success, .. } => Ok((success, out)),
        Exit::TimedOut => Err(format!("timed out after {secs} s").into()),
        Exit::Cancelled => Err("stopped".into()),
    }
}

/// The first line of `--version`, cleaned ("2.1.337 (Claude Code)" →
/// "2.1.337"). Pure.
pub fn parse_version(out: &str) -> Option<String> {
    let line = out.lines().map(str::trim).find(|l| !l.is_empty())?;
    let ver = line
        .split_whitespace()
        .find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .unwrap_or(line);
    let ver: String = ver.chars().take(40).collect();
    Some(ver)
}

/// Detect `kind` (blocking, a few seconds at most; call it off the UI
/// thread). Never starts a login.
pub fn check(kind: CliKind, over: Option<&str>) -> Status {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let path = std::env::var("PATH").ok();
    let Some(program) = find(kind, over, path.as_deref(), home.as_deref()) else {
        return Status {
            program: None,
            version: None,
            login: Login::Unknown("not installed".into()),
        };
    };
    check_program(kind, program, None)
}

/// [`check`] for a known program path.
/// `config_dir` = Settings → AI's config folder for `kind`, when set.
pub fn check_program(kind: CliKind, program: PathBuf, config_dir: Option<&Path>) -> Status {
    let env = super::config_env_pair(kind, config_dir);
    let version = quick(&program, &["--version"], 10, &env)
        .ok()
        .and_then(|(_, out)| parse_version(&out));
    let login = match kind.spec().login {
        LoginCheck::ClaudeJson(args) => match quick(&program, args, 15, &env) {
            // `claude auth status` exits 1 when logged out; the JSON says so.
            Ok((_, out)) => parse_claude_auth(&out),
            Err(e) => Login::Unknown(e.to_string()),
        },
        LoginCheck::ExitStatus(args) => match quick(&program, args, 15, &env) {
            Ok((true, _)) => Login::LoggedIn(None),
            Ok((false, _)) => Login::NotLoggedIn,
            Err(e) => Login::Unknown(e.to_string()),
        },
        LoginCheck::None => Login::Unknown("no status command; the first question tells".into()),
    };
    Status {
        program: Some(program),
        version,
        login,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_auth_reads_two_fields_only() {
        let j = r#"{"loggedIn": true, "authMethod": "claude.ai", "email": "someone@example.com", "orgName": "Acme"}"#;
        let l = parse_claude_auth(j);
        assert_eq!(l, Login::LoggedIn(Some("claude.ai".into())));
        assert!(!format!("{l:?}").contains("example.com"));
        assert_eq!(
            parse_claude_auth(r#"{"loggedIn": false}"#),
            Login::NotLoggedIn
        );
        // Free text in authMethod is not shown.
        assert_eq!(
            parse_claude_auth(r#"{"loggedIn": true, "authMethod": "someone@example.com"}"#),
            Login::LoggedIn(None)
        );
        assert!(matches!(parse_claude_auth("nope"), Login::Unknown(_)));
    }

    #[test]
    fn version_lines_are_cleaned() {
        assert_eq!(
            parse_version("2.1.337 (Claude Code)\n").as_deref(),
            Some("2.1.337")
        );
        assert_eq!(
            parse_version("codex-cli 0.174.0").as_deref(),
            Some("0.174.0")
        );
        assert_eq!(parse_version("\n"), None);
    }

    #[test]
    fn status_lines() {
        let s = Status {
            program: Some(PathBuf::from("/x/claude")),
            version: Some("2.1.0".into()),
            login: Login::LoggedIn(Some("claude.ai".into())),
        };
        assert_eq!(
            s.line(CliKind::ClaudeCode),
            "claude 2.1.0 found, logged in (claude.ai)"
        );
        let n = Status {
            program: None,
            version: None,
            login: Login::Unknown("not installed".into()),
        };
        assert!(n.line(CliKind::Codex).starts_with("not found — install it"));
    }

    #[cfg(unix)]
    #[test]
    fn find_prefers_the_override_then_path() {
        use std::os::unix::fs::PermissionsExt;
        let d = std::env::temp_dir().join(format!("dbreak-cli-find-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("codex");
        std::fs::write(&p, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
        let dir = d.to_string_lossy().into_owned();
        assert_eq!(
            find(CliKind::Codex, None, Some(&dir), None).as_deref(),
            Some(p.as_path())
        );
        // An override that is not a program is not used.
        assert_eq!(
            find(CliKind::Codex, Some("/nonexistent/codex"), Some(&dir), None),
            None
        );
        assert_eq!(
            find(CliKind::Codex, Some(&p.to_string_lossy()), None, None).as_deref(),
            Some(p.as_path())
        );
        std::fs::remove_dir_all(d).ok();
    }
}
