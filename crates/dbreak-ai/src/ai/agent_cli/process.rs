//! X10: running an agent CLI as a child process. The child gets a minimal
//! environment (never DBreak's own or the user's API keys / tokens), its
//! own process group so Stop and the timeout end everything it started,
//! stdin for the prompt, and stdout read line by line. Stderr is kept
//! (capped) but only ever shown through [`stderr_tail`], which hides lines
//! that look like a secret, like the password-command runner does.

use crate::ai::AiResult;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// More stderr than this is cut.
const MAX_STDERR: usize = 64 * 1024;
/// One stdout line longer than this is cut (a broken or hostile CLI).
const MAX_LINE: usize = 4 * 1024 * 1024;

/// Variables passed through to the CLI. Paths, locale and the user's
/// name only: no `*_API_KEY`, no `*_TOKEN`, nothing of DBreak's own.
/// `CLAUDE_CONFIG_DIR` / `CODEX_HOME` / `COPILOT_HOME` / `GEMINI_CLI_HOME`
/// are folder names, kept so a CLI installed with a custom config folder
/// still finds its own login (DBreak never looks inside them).
const KEEP_UNIX: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TMPDIR",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
    "XDG_RUNTIME_DIR",
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "COPILOT_HOME",
    "GEMINI_CLI_HOME",
];

const KEEP_WINDOWS: &[&str] = &[
    "PATH",
    "PATHEXT",
    "SystemRoot",
    "SystemDrive",
    "ComSpec",
    "USERPROFILE",
    "USERNAME",
    "APPDATA",
    "LOCALAPPDATA",
    "TEMP",
    "TMP",
    "HOME",
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "COPILOT_HOME",
    "GEMINI_CLI_HOME",
];

/// Folders where the CLIs usually live; a Finder-launched app has only
/// `/usr/bin:/bin:/usr/sbin:/sbin` on PATH. Never anything under
/// `~/.claude*`: DBreak does not look into the CLIs' own folders.
pub fn common_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    if let Some(h) = home {
        for d in [".local/bin", ".npm-global/bin", ".bun/bin", ".volta/bin"] {
            out.push(h.join(d));
        }
    }
    if !cfg!(windows) {
        for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
            out.push(PathBuf::from(d));
        }
    }
    out
}

/// The child's environment from the parent's `vars` (pure): the allowlist,
/// PATH extended with `extra_path` (the program's folder first, so an npm
/// CLI finds its `node`), `NO_COLOR=1`, then `extra` (the per-run MCP
/// bearer for Codex; never a CLI credential).
pub fn child_env(
    vars: impl IntoIterator<Item = (OsString, OsString)>,
    extra_path: &[PathBuf],
    extra: &[(String, String)],
) -> Vec<(String, String)> {
    let keep = if cfg!(windows) {
        KEEP_WINDOWS
    } else {
        KEEP_UNIX
    };
    let mut env: Vec<(String, String)> = vars
        .into_iter()
        .filter_map(|(k, v)| {
            let k = k.to_string_lossy().into_owned();
            keep.iter()
                .any(|w| w.eq_ignore_ascii_case(&k))
                .then(|| (k, v.to_string_lossy().into_owned()))
        })
        .collect();
    let sep = if cfg!(windows) { ';' } else { ':' };
    let path = env
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        .map(|(_, v)| v.clone())
        .unwrap_or_else(|| "/usr/bin:/bin:/usr/sbin:/sbin".into());
    let mut parts: Vec<String> = Vec::new();
    for p in extra_path {
        let p = p.to_string_lossy().into_owned();
        if !p.is_empty() && !parts.contains(&p) {
            parts.push(p);
        }
    }
    for p in path.split(sep) {
        if !p.is_empty() && !parts.iter().any(|q| q == p) {
            parts.push(p.to_owned());
        }
    }
    env.retain(|(k, _)| !k.eq_ignore_ascii_case("PATH"));
    env.push(("PATH".into(), parts.join(&sep.to_string())));
    env.push(("NO_COLOR".into(), "1".into()));
    for (k, v) in extra {
        env.retain(|(e, _)| e != k);
        env.push((k.clone(), v.clone()));
    }
    env
}

/// The tail of stderr worth showing: the last lines, at most ~600
/// characters, with every line that may hold a secret (a key, a token, an
/// OAuth value, an e-mail address) replaced. Pure.
pub fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            if may_hold_secret(l) {
                "[a line that may hold a secret was hidden]".to_owned()
            } else {
                l.to_owned()
            }
        })
        .collect();
    let tail = lines[lines.len().saturating_sub(6)..].join(" | ");
    if tail.chars().count() > 600 {
        let cut: String = tail.chars().rev().take(600).collect();
        format!("…{}", cut.chars().rev().collect::<String>())
    } else {
        tail
    }
}

/// Whether a line should never be shown or logged. Pure.
pub fn may_hold_secret(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    let named = [
        "sk-",
        "oauth",
        "bearer",
        "secret",
        "password",
        "credential",
        "cookie",
        "authorization",
        "gho_",
        "ghp_",
        "github_pat_",
        "ya29.",
    ]
    .iter()
    .any(|w| low.contains(w));
    let valued = ["token", "key"].iter().any(|w| low.contains(w))
        && (low.contains('=') || low.contains(':'));
    let email = line.split_whitespace().any(|w| {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric() && c != '@' && c != '.');
        w.find('@')
            .is_some_and(|at| at > 0 && w[at + 1..].contains('.'))
    });
    named || valued || email
}

/// What to start.
#[derive(Debug, Clone)]
pub struct Spawn {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cwd: PathBuf,
    /// Written to stdin, then stdin is closed.
    pub stdin: Option<String>,
}

/// How the child ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exit {
    Done {
        success: bool,
        code: Option<i32>,
        stderr: Vec<u8>,
    },
    Cancelled,
    TimedOut,
}

fn command(s: &Spawn) -> Command {
    let mut c = Command::new(&s.program);
    dbreak_core::process::no_window(&mut c);
    c.args(&s.args)
        .env_clear()
        .envs(s.env.iter().map(|(k, v)| (k, v)))
        .current_dir(&s.cwd)
        .stdin(if s.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own process group: Stop / timeout end the CLI and whatever
        // it started (its MCP clients, node helpers).
        c.process_group(0);
    }
    c
}

/// End the child and its process group (Unix), or its tree (Windows).
fn kill_tree(child: &mut Child) {
    let pid = child.id().to_string();
    let mut k = if cfg!(windows) {
        let mut k = Command::new("taskkill");
        k.args(["/T", "/F", "/PID", &pid]);
        dbreak_core::process::no_window(&mut k);
        k
    } else {
        let mut k = Command::new(if Path::new("/bin/kill").exists() {
            "/bin/kill"
        } else {
            "kill"
        });
        k.args(["-KILL", "--", &format!("-{pid}")]);
        k
    };
    if let Err(e) = k
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        tracing::warn!("agent CLI: could not kill its process group: {e}");
    }
    child.kill().ok();
    child.wait().ok();
}

/// Kills the child if the run ends early (an error, a panic).
struct Guard(Option<Child>);

impl Drop for Guard {
    fn drop(&mut self) {
        if let Some(c) = self.0.as_mut() {
            kill_tree(c);
        }
    }
}

/// Run `s`, calling `on_line` for every stdout line as it arrives, until
/// the child exits, `cancel` is set, or `timeout` passes. Blocking.
pub fn run(
    s: &Spawn,
    timeout: Duration,
    cancel: &AtomicBool,
    mut on_line: impl FnMut(&str),
) -> AiResult<Exit> {
    let mut child = command(s)
        .spawn()
        .map_err(|e| format!("could not start {}: {e}", s.program.display()))?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let mut guard = Guard(Some(child));
    if let (Some(mut w), Some(text)) = (stdin, s.stdin.clone()) {
        // On its own thread: a CLI that reads stdin late must not block us.
        dbreak_core::logging::spawn("agent-cli-stdin", move || {
            if let Err(e) = w.write_all(text.as_bytes()) {
                tracing::debug!("agent CLI stdin: {e}");
            }
        });
    }
    let (line_tx, line_rx) = mpsc::channel::<String>();
    if let Some(mut out) = stdout {
        dbreak_core::logging::spawn("agent-cli-stdout", move || {
            let mut buf: Vec<u8> = Vec::new();
            let mut chunk = [0u8; 8192];
            loop {
                match out.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        buf.extend_from_slice(&chunk[..n]);
                        while let Some(i) = buf.iter().position(|&b| b == b'\n') {
                            let line: Vec<u8> = buf.drain(..=i).collect();
                            let text = String::from_utf8_lossy(&line[..line.len() - 1]);
                            if line_tx
                                .send(text.trim_end_matches('\r').to_owned())
                                .is_err()
                            {
                                return;
                            }
                        }
                        if buf.len() > MAX_LINE {
                            buf.clear();
                        }
                    }
                }
            }
            let rest = String::from_utf8_lossy(&buf).trim().to_owned();
            if !rest.is_empty() {
                line_tx.send(rest).ok();
            }
        });
    }
    let (err_tx, err_rx) = mpsc::channel::<Vec<u8>>();
    if let Some(mut e) = stderr {
        dbreak_core::logging::spawn("agent-cli-stderr", move || {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                match e.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if buf.len() < MAX_STDERR {
                            buf.extend_from_slice(&chunk[..n]);
                        }
                    }
                }
            }
            buf.truncate(MAX_STDERR);
            err_tx.send(buf).ok();
        });
    }
    let deadline = Instant::now() + timeout;
    let stop = |guard: &mut Guard| {
        if let Some(mut c) = guard.0.take() {
            kill_tree(&mut c);
        }
    };
    // Read stdout until it closes.
    loop {
        if cancel.load(Ordering::Relaxed) {
            stop(&mut guard);
            return Ok(Exit::Cancelled);
        }
        if Instant::now() >= deadline {
            stop(&mut guard);
            return Ok(Exit::TimedOut);
        }
        match line_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(line) => on_line(&line),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    // Then wait for the exit (a grandchild may hold stdout; it is killed
    // with the group below once the CLI itself is gone).
    let status = loop {
        let Some(c) = guard.0.as_mut() else {
            return Ok(Exit::Cancelled);
        };
        match c.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if cancel.load(Ordering::Relaxed) {
                    stop(&mut guard);
                    return Ok(Exit::Cancelled);
                }
                if Instant::now() >= deadline {
                    stop(&mut guard);
                    return Ok(Exit::TimedOut);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(format!("agent CLI: {e}").into()),
        }
    };
    // Whatever the CLI left running in its group goes too.
    stop(&mut guard);
    let stderr = err_rx
        .recv_timeout(Duration::from_millis(500))
        .unwrap_or_default();
    Ok(Exit::Done {
        success: status.success(),
        code: status.code(),
        stderr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(k: &str, v: &str) -> (OsString, OsString) {
        (k.into(), v.into())
    }

    #[test]
    fn child_env_drops_keys_tokens_and_our_own_variables() {
        let parent = vec![
            os("PATH", "/usr/bin:/bin"),
            os("HOME", "/home/u"),
            os("LANG", "en_US.UTF-8"),
            os("ANTHROPIC_API_KEY", "sk-ant-xxx"),
            os("CLAUDE_CODE_OAUTH_TOKEN", "oat"),
            os("OPENAI_API_KEY", "sk-proj"),
            os("GH_TOKEN", "gho_x"),
            os("GITHUB_TOKEN", "ghp_x"),
            os("GEMINI_API_KEY", "g"),
            os("GOOGLE_APPLICATION_CREDENTIALS", "/k.json"),
            os("DBREAK_MCP_BEARER", "old"),
            os("PGPASSWORD", "breakfast"),
            os("AWS_SECRET_ACCESS_KEY", "a"),
            os("CODEX_HOME", "/home/u/.codex-alt"),
        ];
        let env = child_env(
            parent,
            &[PathBuf::from("/opt/cli/bin")],
            &[("DBREAK_MCP_BEARER".into(), "run".into())],
        );
        let keys: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
        for bad in [
            "ANTHROPIC_API_KEY",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "OPENAI_API_KEY",
            "GH_TOKEN",
            "GITHUB_TOKEN",
            "GEMINI_API_KEY",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "PGPASSWORD",
            "AWS_SECRET_ACCESS_KEY",
        ] {
            assert!(!keys.contains(&bad), "{bad} passed through");
        }
        let get = |k: &str| env.iter().find(|(e, _)| e == k).map(|(_, v)| v.as_str());
        assert_eq!(get("HOME"), Some("/home/u"));
        assert_eq!(get("CODEX_HOME"), Some("/home/u/.codex-alt"));
        assert_eq!(get("NO_COLOR"), Some("1"));
        // Only the per-run value, once.
        assert_eq!(get("DBREAK_MCP_BEARER"), Some("run"));
        assert_eq!(
            keys.iter().filter(|k| **k == "DBREAK_MCP_BEARER").count(),
            1
        );
        if !cfg!(windows) {
            assert_eq!(get("PATH"), Some("/opt/cli/bin:/usr/bin:/bin"));
        }
    }

    #[test]
    fn stderr_tail_hides_secret_looking_lines() {
        let t = stderr_tail(
            b"starting\nAuthorization: Bearer abc\nusing key=sk-ant-123\nlogged in as someone@example.com\nOAuth refresh failed\nexit 1\n",
        );
        for bad in ["abc", "sk-ant", "someone@example.com", "OAuth"] {
            assert!(!t.contains(bad), "{bad} in {t}");
        }
        assert!(t.starts_with("starting"), "{t}");
        assert!(t.ends_with("exit 1"), "{t}");
    }

    #[test]
    fn common_dirs_never_look_into_the_cli_folders() {
        let dirs = common_dirs(Some(Path::new("/home/u")));
        assert!(dirs.iter().any(|d| d.ends_with(".local/bin")));
        for d in &dirs {
            let s = d.to_string_lossy();
            assert!(!s.contains(".claude") && !s.contains(".codex"), "{s}");
        }
    }

    #[cfg(unix)]
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
        p
    }

    #[cfg(unix)]
    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("dbreak-cli-proc-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[cfg(unix)]
    #[test]
    fn lines_stdin_and_exit_status_come_through() {
        let d = tmp("lines");
        let p = script(
            &d,
            "cli",
            "read q; echo \"got $q\"; echo two; echo oops >&2; exit 3",
        );
        let s = Spawn {
            program: p,
            args: Vec::new(),
            env: child_env(std::env::vars_os(), &[], &[]),
            cwd: d.clone(),
            stdin: Some("hello\n".into()),
        };
        let mut lines = Vec::new();
        let exit = run(&s, Duration::from_secs(10), &AtomicBool::new(false), |l| {
            lines.push(l.to_owned())
        })
        .unwrap();
        assert_eq!(lines, ["got hello", "two"]);
        match exit {
            Exit::Done {
                success,
                code,
                stderr,
            } => {
                assert!(!success);
                assert_eq!(code, Some(3));
                assert_eq!(String::from_utf8_lossy(&stderr).trim(), "oops");
            }
            o => panic!("{o:?}"),
        }
        std::fs::remove_dir_all(d).ok();
    }

    #[cfg(unix)]
    #[test]
    fn stop_and_timeout_kill_the_whole_group() {
        let d = tmp("kill");
        // The CLI starts a grandchild that would outlive it.
        let p = script(&d, "cli", "echo started; sleep 30 & sleep 30");
        let s = Spawn {
            program: p,
            args: Vec::new(),
            env: child_env(std::env::vars_os(), &[], &[]),
            cwd: d.clone(),
            stdin: None,
        };
        let cancel = AtomicBool::new(false);
        let t0 = Instant::now();
        let exit = run(&s, Duration::from_secs(30), &cancel, |_| {
            cancel.store(true, Ordering::Relaxed)
        })
        .unwrap();
        assert_eq!(exit, Exit::Cancelled);
        assert!(t0.elapsed() < Duration::from_secs(5));
        let t0 = Instant::now();
        let exit = run(
            &s,
            Duration::from_millis(300),
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();
        assert_eq!(exit, Exit::TimedOut);
        assert!(t0.elapsed() < Duration::from_secs(5));
        std::fs::remove_dir_all(d).ok();
    }
}
