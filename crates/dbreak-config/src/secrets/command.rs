//! X8: password commands. A data source in `PasswordMode::Command` runs a
//! shell command on every connect and uses the first line of its standard
//! output as the password (an AWS RDS IAM token, `op read …`, `vault kv
//! get …`). The result is never stored or logged.
//!
//! Placeholders `%HOSTNAME%` `%PORT%` `%USERNAME%` `%DATABASE%` are not
//! pasted into the command text. On Unix they become `"$DBREAK_HOSTNAME"`
//! etc. and the values travel as environment variables, so a host name from
//! an imported file cannot inject shell syntax. Windows (`cmd /C`) gets the
//! literal value, and values with `cmd` metacharacters are refused.
//!
//! A placeholder inside single quotes would stay literal (`'%HOSTNAME%'`
//! is the text `"$DBREAK_HOSTNAME"`), so it is refused with a hint to use
//! double quotes.
//!
//! The child gets a minimal environment: `PATH` (on macOS plus the usual
//! Homebrew folders, which a Finder-launched app does not have), `HOME`,
//! `USER`, `LANG`, `TMPDIR`, the agent sockets `SSH_AUTH_SOCK`,
//! `GNUPGHOME`, `XDG_RUNTIME_DIR`, `PASSWORD_STORE_DIR` (`pass`, `gpg`;
//! Windows: the variables `cmd` needs), and the four `DBREAK_*` values.
//! Anything else (`AWS_PROFILE`, …) goes into the command itself:
//! `env AWS_PROFILE=prod aws rds generate-db-auth-token …`.
//!
//! The command runs in a process group of its own (Windows: killed as a
//! tree), so a timeout also ends what it started (`aws sso login`, `op`)
//! instead of leaving it holding the output pipes.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How long a password command may run.
pub const TIMEOUT: Duration = Duration::from_secs(30);
/// More output than this is cut (a password is one line).
const MAX_OUT: usize = 64 * 1024;

/// The connection facts a command may use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Vars {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub database: String,
}

impl Vars {
    fn pairs(&self) -> [(&'static str, String); 4] {
        [
            ("HOSTNAME", self.host.clone()),
            ("PORT", self.port.to_string()),
            ("USERNAME", self.user.clone()),
            ("DATABASE", self.database.clone()),
        ]
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CommandError {
    #[error("password command is empty")]
    Empty,
    #[error("password command could not start: {0}")]
    Spawn(String),
    #[error("password command timed out after {0} s")]
    Timeout(u64),
    #[error("password command failed ({status}){}", stderr_note(.stderr))]
    Failed { status: String, stderr: String },
    #[error("password command printed nothing{}", stderr_note(.stderr))]
    NoOutput { stderr: String },
    #[error("password command: {0}")]
    Unsafe(String),
}

fn stderr_note(s: &str) -> String {
    if s.is_empty() {
        String::new()
    } else {
        format!(": {s}")
    }
}

/// Review #26: the placeholder that first appears inside single quotes
/// (where `sh` expands nothing), if any. Pure.
fn placeholder_in_single_quotes(template: &str) -> Option<&'static str> {
    const NAMES: [&str; 4] = ["HOSTNAME", "PORT", "USERNAME", "DATABASE"];
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (i, ch) in template.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, ch) {
            (None | Some('"'), '\\') => escaped = true,
            (None, '\'' | '"') => quote = Some(ch),
            (Some(q), c) if c == q => quote = None,
            (Some('\''), '%') => {
                let rest = &template[i + 1..];
                if let Some(n) = NAMES
                    .iter()
                    .find(|n| rest.starts_with(*n) && rest[n.len()..].starts_with('%'))
                {
                    return Some(n);
                }
            }
            _ => {}
        }
    }
    None
}

/// A value `cmd /C` could read as more than one literal word: its
/// metacharacters, `!` (delayed expansion), parentheses, blanks (a new
/// argument) and control characters. Such values are refused, not escaped.
fn cmd_unsafe(value: &str) -> bool {
    value.chars().any(|c| {
        c.is_whitespace()
            || c.is_control()
            || matches!(
                c,
                '&' | '|' | '<' | '>' | '^' | '%' | '"' | '!' | '(' | ')' | ',' | ';' | '='
            )
    })
}

/// The command text with the placeholders replaced (Unix: by quoted
/// environment references). Pure.
pub fn expand(template: &str, vars: &Vars) -> Result<String, CommandError> {
    if !cfg!(windows)
        && let Some(name) = placeholder_in_single_quotes(template)
    {
        return Err(CommandError::Unsafe(format!(
            "%{name}% inside single quotes stays literal: use double quotes (\"%{name}%\") or none"
        )));
    }
    let mut out = String::with_capacity(template.len());
    // Review G-8: inside `"…"` the reference goes in bare (`"$X"` there
    // would close the user's quotes and leave the value unquoted). `$(…)`
    // starts afresh; one entry per level, true = inside double quotes.
    let mut quotes = vec![false];
    let mut single = false;
    let mut rest = template;
    'next: while let Some(c) = rest.chars().next() {
        if c == '%' {
            for (name, value) in vars.pairs() {
                let Some(after) = rest[1..]
                    .strip_prefix(name)
                    .and_then(|r| r.strip_prefix('%'))
                else {
                    continue;
                };
                if cfg!(windows) {
                    if cmd_unsafe(&value) {
                        return Err(CommandError::Unsafe(format!(
                            "{name} contains characters cmd would interpret"
                        )));
                    }
                    out.push_str(&value);
                } else if quotes.last() == Some(&true) {
                    out.push_str(&format!("${{DBREAK_{name}}}"));
                } else {
                    out.push_str(&format!("\"$DBREAK_{name}\""));
                }
                rest = after;
                continue 'next;
            }
        }
        let mut take = c.len_utf8();
        let dq = quotes.last() == Some(&true);
        match c {
            '\'' if !dq => single = !single,
            _ if single => {}
            '\\' => take += rest[1..].chars().next().map_or(0, char::len_utf8),
            '"' => {
                if let Some(q) = quotes.last_mut() {
                    *q = !*q;
                }
            }
            '$' if rest[1..].starts_with('(') => {
                quotes.push(false);
                take += 1;
            }
            ')' if !dq && quotes.len() > 1 => {
                quotes.pop();
            }
            _ => {}
        }
        out.push_str(&rest[..take]);
        rest = &rest[take..];
    }
    Ok(out)
}

/// The password from the command's output: the first line, without the
/// line ending (and without surrounding blanks). Pure.
pub fn first_line(stdout: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stdout);
    let line = text.lines().next()?.trim();
    (!line.is_empty()).then(|| line.to_owned())
}

/// The tail of stderr worth showing (last lines, at most ~1000 chars). Pure.
pub fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    // Review #17: some tools print the secret on stderr (`security
    // find-generic-password -g` prints `password: "…"`); a line that names
    // one is replaced, since this text is shown, logged and can reach an
    // MCP client.
    let lines: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            let low = l.to_ascii_lowercase();
            let named = ["pass", "secret", "credential"]
                .iter()
                .any(|w| low.contains(w));
            let valued = ["token", "key"].iter().any(|w| low.contains(w))
                && (low.contains('=') || low.contains(':'));
            if named || valued {
                "[a line mentioning a secret was hidden]"
            } else {
                l
            }
        })
        .collect();
    let tail = lines[lines.len().saturating_sub(8)..].join(" | ");
    if tail.chars().count() > 1000 {
        let cut: String = tail.chars().rev().take(1000).collect();
        format!("…{}", cut.chars().rev().collect::<String>())
    } else {
        tail
    }
}

/// The environment the child sees.
fn child_env(vars: &Vars) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = Vec::new();
    let keep: &[&str] = if cfg!(windows) {
        &[
            "PATH",
            "PATHEXT",
            "SystemRoot",
            "SystemDrive",
            "ComSpec",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "TEMP",
            "TMP",
            "HOME",
        ]
    } else {
        // Review #33: the agent sockets `ssh`, `gpg` and `pass` look for.
        &[
            "PATH",
            "HOME",
            "USER",
            "LOGNAME",
            "LANG",
            "TMPDIR",
            "SSH_AUTH_SOCK",
            "GNUPGHOME",
            "XDG_RUNTIME_DIR",
            "PASSWORD_STORE_DIR",
        ]
    };
    for k in keep {
        if let Some(v) = std::env::var_os(k) {
            env.push(((*k).to_owned(), v.to_string_lossy().into_owned()));
        }
    }
    if cfg!(target_os = "macos") {
        // A Finder-launched app gets PATH=/usr/bin:/bin:/usr/sbin:/sbin.
        let path = env
            .iter()
            .find(|(k, _)| k == "PATH")
            .map(|(_, v)| v.clone())
            .unwrap_or_else(|| "/usr/bin:/bin:/usr/sbin:/sbin".into());
        let mut parts: Vec<&str> = path.split(':').collect();
        for extra in ["/opt/homebrew/bin", "/usr/local/bin"] {
            if !parts.contains(&extra) {
                parts.push(extra);
            }
        }
        let joined = parts.join(":");
        env.retain(|(k, _)| k != "PATH");
        env.push(("PATH".into(), joined));
    }
    for (name, value) in vars.pairs() {
        env.push((format!("DBREAK_{name}"), value));
    }
    env
}

/// Read a pipe to the end (capped) on its own thread.
fn reader<R: Read + Send + 'static>(name: &str, mut r: R) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    dbreak_core::logging::spawn(name, move || {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            match r.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if buf.len() < MAX_OUT {
                        buf.extend_from_slice(&chunk[..n]);
                    }
                }
            }
        }
        buf.truncate(MAX_OUT);
        tx.send(buf).ok();
    });
    rx
}

/// The shell that runs `line`: `sh -c` in a new process group (Unix), or
/// `cmd /C` with the line passed verbatim (Windows).
fn shell(line: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        // Review #25: std quotes an argument for the C runtime (`"` becomes
        // `\"`), which cmd does not undo; cmd reads its line as is.
        c.arg("/C").raw_arg(line);
        dbreak_core::process::no_window(&mut c);
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", line]);
        // Review #24: its own process group, so a timeout can end
        // everything the command started, not just the shell.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            c.process_group(0);
        }
        c
    }
}

/// End a timed-out command and whatever it started: the process group
/// (Unix: `kill -KILL -- -<pgid>`), the process tree (Windows:
/// `taskkill /T /F`), then the child itself. Without this a grandchild
/// (`aws sso login`, `op`) kept the pipes open and the reader threads alive.
fn kill_tree(child: &mut std::process::Child) {
    let pid = child.id().to_string();
    let mut k = if cfg!(windows) {
        let mut k = Command::new("taskkill");
        k.args(["/T", "/F", "/PID", &pid]);
        dbreak_core::process::no_window(&mut k);
        k
    } else {
        let mut k = Command::new(if std::path::Path::new("/bin/kill").exists() {
            "/bin/kill"
        } else {
            "kill"
        });
        k.args(["-KILL", "--", &format!("-{pid}")]);
        k
    };
    let done = k
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if let Err(e) = done {
        tracing::warn!("password command: could not kill its process group: {e}");
    }
    child.kill().ok();
    child.wait().ok();
}

/// Run a password command and return the password. Blocking (up to
/// `timeout`); call it off the UI thread.
pub fn run(template: &str, vars: &Vars, timeout: Duration) -> Result<String, CommandError> {
    if template.trim().is_empty() {
        return Err(CommandError::Empty);
    }
    let line = expand(template, vars)?;
    let mut c = shell(&line);
    c.env_clear()
        .envs(child_env(vars))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(home) = dbreak_core::home::dir() {
        c.current_dir(home);
    }
    let mut child = c.spawn().map_err(|e| CommandError::Spawn(e.to_string()))?;
    let out_rx = child.stdout.take().map(|o| reader("pwcmd-stdout", o));
    let err_rx = child.stderr.take().map(|e| reader("pwcmd-stderr", e));
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() >= deadline => {
                kill_tree(&mut child);
                return Err(CommandError::Timeout(timeout.as_secs().max(1)));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(e) => return Err(CommandError::Spawn(e.to_string())),
        }
    };
    // A grandchild may keep a pipe open: wait for the readers until the
    // deadline at most.
    let collect = |rx: Option<mpsc::Receiver<Vec<u8>>>| {
        rx.and_then(|rx| {
            rx.recv_timeout(
                deadline
                    .saturating_duration_since(Instant::now())
                    .max(Duration::from_millis(200)),
            )
            .ok()
        })
        .unwrap_or_default()
    };
    let stdout = zeroize::Zeroizing::new(collect(out_rx));
    let stderr = stderr_tail(&collect(err_rx));
    if !status.success() {
        return Err(CommandError::Failed {
            status: status.to_string(),
            stderr,
        });
    }
    first_line(&stdout).ok_or(CommandError::NoOutput { stderr })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmd_refuses_values_that_split_or_expand() {
        for ok in [
            "db.example.com",
            "app_user",
            "shop-1",
            "10.0.0.5",
            "user@corp",
        ] {
            assert!(!cmd_unsafe(ok), "{ok}");
        }
        for bad in [
            "a b", "a\tb", "x&y", "x|y", "%PATH%", "!x!", "(x)", "a\"b", "a^b", "a\r\nb", "a,b",
            "a;b", "a=b", "a\u{1}b",
        ] {
            assert!(cmd_unsafe(bad), "{bad:?}");
        }
    }

    // Every caller runs a shell command and is unix-only.
    #[cfg(unix)]
    fn vars() -> Vars {
        Vars {
            host: "db.example.com".into(),
            port: 5432,
            user: "app".into(),
            database: "shop".into(),
        }
    }

    #[test]
    fn first_line_trims_and_skips_nothing_else() {
        assert_eq!(first_line(b"tok\nsecond\n").as_deref(), Some("tok"));
        assert_eq!(first_line(b"  tok \r\n").as_deref(), Some("tok"));
        assert_eq!(first_line(b""), None);
        assert_eq!(first_line(b"\nlater"), None);
    }

    #[test]
    fn stderr_tail_keeps_the_last_lines() {
        let s: String = (0..20).map(|i| format!("line {i}\n")).collect();
        let t = stderr_tail(s.as_bytes());
        assert!(t.starts_with("line 12"), "{t}");
        assert!(t.ends_with("line 19"));
    }

    #[test]
    fn stderr_lines_naming_a_secret_are_hidden() {
        let t =
            stderr_tail(b"keychain: \"login\"\npassword: \"hunter22\"\nAPI_TOKEN=abc\nexit 1\n");
        assert!(!t.contains("hunter22"), "{t}");
        assert!(!t.contains("abc"), "{t}");
        assert!(t.ends_with("exit 1"), "{t}");
    }

    #[cfg(unix)]
    #[test]
    fn placeholders_become_quoted_environment_references() {
        let e = expand(
            "aws rds generate-db-auth-token --hostname %HOSTNAME% --port %PORT% --username %USERNAME%",
            &vars(),
        )
        .expect("expand");
        assert_eq!(
            e,
            "aws rds generate-db-auth-token --hostname \"$DBREAK_HOSTNAME\" --port \"$DBREAK_PORT\" --username \"$DBREAK_USERNAME\""
        );
    }

    #[cfg(unix)]
    #[test]
    fn runs_through_sh_with_the_values_and_a_minimal_env() {
        let out = run(
            "printf '%s:%s:%s:%s\\nnot this line\\n' %HOSTNAME% %PORT% %USERNAME% %DATABASE%",
            &vars(),
            TIMEOUT,
        )
        .expect("run");
        assert_eq!(out, "db.example.com:5432:app:shop");
        // cargo sets CARGO_MANIFEST_DIR for this test process; the child
        // must not see it.
        let out = run("echo \"${CARGO_MANIFEST_DIR:-none}\"", &vars(), TIMEOUT).expect("run");
        assert_eq!(out, "none");
    }

    #[cfg(unix)]
    #[test]
    fn a_host_name_cannot_inject_shell_syntax() {
        let mut v = vars();
        v.host = "x; echo injected".into();
        let out = run("echo %HOSTNAME%", &v, TIMEOUT).expect("run");
        assert_eq!(out, "x; echo injected");
    }

    #[cfg(unix)]
    #[test]
    fn failures_report_status_and_stderr() {
        let e = run("echo 'token expired' >&2; exit 3", &vars(), TIMEOUT).unwrap_err();
        match e {
            CommandError::Failed { status, stderr } => {
                assert!(status.contains('3'), "{status}");
                assert_eq!(stderr, "token expired");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            run("true", &vars(), TIMEOUT),
            Err(CommandError::NoOutput {
                stderr: String::new()
            })
        );
        assert_eq!(run("  ", &vars(), TIMEOUT), Err(CommandError::Empty));
        let msg = run("echo nope >&2; exit 1", &vars(), TIMEOUT)
            .unwrap_err()
            .to_string();
        assert!(msg.starts_with("password command failed"), "{msg}");
        assert!(msg.ends_with(": nope"), "{msg}");
    }

    #[cfg(unix)]
    #[test]
    fn a_timeout_also_ends_what_the_command_started() {
        // Review #24: `sleep` is a grandchild that holds the pipes.
        let dir = std::env::temp_dir().join(format!("dbreak-pwcmd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let pidfile = dir.join("pid");
        let cmd = format!(
            "sleep 30 & echo $! > '{}'; wait",
            pidfile.display().to_string().replace('\'', "")
        );
        let e = run(&cmd, &vars(), Duration::from_millis(500)).unwrap_err();
        assert!(matches!(e, CommandError::Timeout(_)), "{e:?}");
        let pid = std::fs::read_to_string(&pidfile).expect("pid written");
        let alive = || {
            Command::new("/bin/sh")
                .args(["-c", &format!("kill -0 {} 2>/dev/null", pid.trim())])
                .status()
                .is_ok_and(|s| s.success())
        };
        let until = Instant::now() + Duration::from_secs(3);
        while alive() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!alive(), "the grandchild {pid} still runs");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn placeholders_in_single_quotes_are_refused_with_a_hint() {
        let e = expand("echo '%HOSTNAME%'", &vars()).unwrap_err();
        assert!(e.to_string().contains("use double quotes"), "{e}");
        let e = expand("op read 'op://x/%DATABASE%/password'", &vars()).unwrap_err();
        assert!(e.to_string().contains("%DATABASE%"), "{e}");
        // Double quotes, no quotes, a quote closed before it, an escaped
        // quote, and a lone `%` inside single quotes are fine.
        for ok in [
            "echo \"%HOSTNAME%\"",
            "echo %PORT%",
            "echo 'a' %USERNAME%",
            "echo \\'%PORT%",
            "printf '%s' %HOSTNAME%",
            "echo \"it's\" %PORT%",
        ] {
            assert!(expand(ok, &vars()).is_ok(), "{ok}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn agent_sockets_reach_the_command() {
        let env = child_env(&vars());
        let names: Vec<&str> = env.iter().map(|(k, _)| k.as_str()).collect();
        for k in ["SSH_AUTH_SOCK", "GNUPGHOME", "XDG_RUNTIME_DIR"] {
            assert_eq!(
                std::env::var_os(k).is_some(),
                names.contains(&k),
                "{k} is passed when set"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_slow_command_times_out() {
        let t = Instant::now();
        let e = run("sleep 5; echo late", &vars(), Duration::from_millis(300)).unwrap_err();
        assert!(matches!(e, CommandError::Timeout(_)), "{e:?}");
        assert!(t.elapsed() < Duration::from_secs(3));
    }

    /// Review G-8: the placeholder inside double quotes stays one word.
    #[cfg(unix)]
    #[test]
    fn placeholders_inside_double_quotes_stay_quoted() {
        let vars = Vars {
            host: "db host; echo pwned".into(),
            ..Default::default()
        };
        let x = |t: &str| expand(t, &vars).unwrap();
        assert_eq!(x("get \"%HOSTNAME%\""), "get \"${DBREAK_HOSTNAME}\"");
        assert_eq!(x("get %HOSTNAME%"), "get \"$DBREAK_HOSTNAME\"");
        assert_eq!(
            x("get \"a/%HOSTNAME%/$(id %HOSTNAME%)/%HOSTNAME%\""),
            "get \"a/${DBREAK_HOSTNAME}/$(id \"$DBREAK_HOSTNAME\")/${DBREAK_HOSTNAME}\""
        );
        assert_eq!(
            x("a \\\" %HOSTNAME% 100%"),
            "a \\\" \"$DBREAK_HOSTNAME\" 100%"
        );
    }
}
