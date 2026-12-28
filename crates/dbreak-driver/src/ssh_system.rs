//! X9 (3): the SSH tunnel through the system `ssh` program
//! (`SshMode::System`).
//!
//! DBreak runs
//! `ssh -N -L 127.0.0.1:<free port>:<db host>:<db port> -o ExitOnForwardFailure=yes
//! -o BatchMode=yes -v … [-p port] [-i key] -- <user@host | alias>`, waits until
//! ssh itself reports its listener (`Local forwarding listening on 127.0.0.1
//! port N`, a `-v` line) and the local port accepts a connection, and hands
//! that port to the engine. A listener another local program put on the port
//! first is never taken for the tunnel (review #7). The
//! child lives as long as the session's [`SystemTunnel`]: dropping it (the
//! session disconnects, its worker ends or unwinds from a panic) kills the
//! child, and [`shutdown`] kills every child that is still running when the
//! app exits.
//!
//! What the system client brings for free: `~/.ssh/config` (aliases,
//! `ProxyJump`, `User`, `Port`, `IdentityFile`), the ssh-agent, hardware keys
//! (FIDO / smart cards through the agent) and the user's `known_hosts`.
//! `BatchMode=yes` means ssh never prompts: a key with a passphrase must be
//! in the agent. Passphrases never pass through DBreak; ssh's stderr is kept
//! (a few KB) only to explain a failure.
//!
//! ControlMaster (review #23): DBreak always passes `-o ControlMaster=no`, so
//! it never starts a master of its own (one with `ControlPersist` would keep
//! the forward alive after the session). A master the user already runs
//! (`ControlPath` from `~/.ssh/config`) is still used: the forward then lives
//! in that master, so on disconnect DBreak first runs
//! `ssh -O cancel -L <same spec> … <same destination>` (5 s at most) and then
//! kills its child. The setting `ssh.use_control_master = false`
//! ([`set_use_control_master`]) adds `-o ControlPath=none`: no master at all.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::time::{Duration, Instant};

use crate::{DbResult, DriverError};

use crate::workspace::SshTunnel;

/// The `-v` line ssh writes once its own `-L` listener is bound.
fn listening_line(line: &str, local_port: u16) -> bool {
    line.contains(&format!(
        "Local forwarding listening on 127.0.0.1 port {local_port}."
    ))
}

/// How long ssh gets to log in and open the forward.
pub const OPEN_TIMEOUT: Duration = Duration::from_secs(20);

/// How many local ports `open` tries when ssh cannot bind the forward
/// (review #22: another program took the free port between the probe and
/// ssh's bind).
pub const BIND_ATTEMPTS: usize = 3;

/// How long `ssh -O cancel` may take when a tunnel closes.
pub const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);

/// Most of ssh's stderr kept for an error message.
const STDERR_CAP: usize = 8 * 1024;

/// One running tunnel: the `ssh -N -L` child and, once the forward is up
/// and a ControlMaster may hold it, the `ssh -O cancel` to run first.
struct Live {
    child: Child,
    cancel: Option<(PathBuf, Vec<String>)>,
}

/// Every ssh child still running, by tunnel id (so [`shutdown`] can kill
/// them without unsafe code or PIDs).
static LIVE: LazyLock<Mutex<HashMap<u64, Live>>> = LazyLock::new(Default::default);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Tunnels being stopped on threads of their own: [`shutdown`] waits for
/// them, or the app would exit before their ssh is killed.
static STOPPING: (Mutex<usize>, Condvar) = (Mutex::new(0), Condvar::new());

/// The `ssh.use_control_master` setting (default on): whether a tunnel may
/// ride on a ControlMaster the user already runs.
static USE_CONTROL_MASTER: AtomicBool = AtomicBool::new(true);

/// Apply the `ssh.use_control_master` setting to tunnels opened from now on.
pub fn set_use_control_master(on: bool) {
    USE_CONTROL_MASTER.store(on, Ordering::Relaxed);
}

pub fn use_control_master() -> bool {
    USE_CONTROL_MASTER.load(Ordering::Relaxed)
}

/// The `ssh` program DBreak would run: `DBREAK_SSH_PROGRAM`, else `ssh` on PATH.
pub fn ssh_program() -> Option<PathBuf> {
    if let Some(p) = crate::env::var_os("SSH_PROGRAM") {
        let p = PathBuf::from(p);
        return p.is_file().then_some(p);
    }
    let exe = if cfg!(windows) { "ssh.exe" } else { "ssh" };
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(exe))
        .find(|p| p.is_file())
}

/// A value that ssh would read as an option or that splits into two
/// arguments: refused instead of passed on.
fn unsafe_arg(s: &str) -> bool {
    s.starts_with('-') || s.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// `user@host`, or the bare host / `~/.ssh/config` alias when the user is
/// empty (ssh then takes `User` from the config or the local name).
pub fn destination(ssh: &SshTunnel) -> DbResult<String> {
    let host = ssh.host.trim();
    let user = ssh.user.trim();
    if host.is_empty() {
        bail!("system ssh: the tunnel needs an SSH host or a ~/.ssh/config alias");
    }
    if unsafe_arg(host) || unsafe_arg(user) || user.contains('@') {
        bail!("system ssh: the SSH host / user may not start with '-' or contain spaces or '@'");
    }
    Ok(if user.is_empty() {
        host.to_owned()
    } else {
        format!("{user}@{host}")
    })
}

/// The `-L` spec: `127.0.0.1:<local>:<db host>:<db port>` (an IPv6 DB
/// host in brackets).
fn forward_spec(local_port: u16, db_host: &str, db_port: u16) -> String {
    let host = if db_host.contains(':') && !db_host.starts_with('[') {
        format!("[{db_host}]")
    } else {
        db_host.to_owned()
    };
    format!("127.0.0.1:{local_port}:{host}:{db_port}")
}

/// The checked `-L` spec for a tunnel.
fn checked_spec(local_port: u16, db_host: &str, db_port: u16) -> DbResult<String> {
    let db_host = db_host.trim();
    if db_host.is_empty() || unsafe_arg(db_host) {
        bail!("system ssh: the database host {db_host:?} cannot be forwarded");
    }
    Ok(forward_spec(local_port, db_host, db_port))
}

/// The arguments after the program name. Port 22 is left out, so a `Port`
/// in `~/.ssh/config` still applies to an alias. `use_master` is the
/// `ssh.use_control_master` setting: `ControlMaster=no` always (never start
/// a master), plus `ControlPath=none` when off (never use one either).
pub fn args(
    ssh: &SshTunnel,
    local_port: u16,
    db_host: &str,
    db_port: u16,
    use_master: bool,
) -> DbResult<Vec<String>> {
    let spec = checked_spec(local_port, db_host, db_port)?;
    let mut a: Vec<String> = vec![
        "-N".into(),
        // Review #7: the `debug1` line naming ssh's own listener.
        "-v".into(),
        "-L".into(),
        spec,
        "-o".into(),
        "ExitOnForwardFailure=yes".into(),
        "-o".into(),
        "BatchMode=yes".into(),
        "-o".into(),
        "ConnectTimeout=10".into(),
        "-o".into(),
        "ServerAliveInterval=30".into(),
        "-o".into(),
        "ControlMaster=no".into(),
    ];
    if !use_master {
        a.push("-o".into());
        a.push("ControlPath=none".into());
    }
    a.extend(target_args(ssh)?);
    Ok(a)
}

/// `ssh -O cancel -L <spec> … <destination>`: removes the forward from a
/// ControlMaster that holds it (review #23). Same destination, `-p` and
/// `-i` as [`args`], so ssh finds the same `ControlPath`; a `-F` comes from
/// the same program (`DBREAK_SSH_PROGRAM` wrapper). Without a master ssh
/// fails at once and nothing is cancelled.
pub fn cancel_args(
    ssh: &SshTunnel,
    local_port: u16,
    db_host: &str,
    db_port: u16,
) -> DbResult<Vec<String>> {
    let spec = checked_spec(local_port, db_host, db_port)?;
    let mut a: Vec<String> = vec![
        "-O".into(),
        "cancel".into(),
        "-L".into(),
        spec,
        "-o".into(),
        "BatchMode=yes".into(),
    ];
    a.extend(target_args(ssh)?);
    Ok(a)
}

/// `[-p port] [-i key] -- <destination>`, shared by [`args`] and
/// [`cancel_args`].
fn target_args(ssh: &SshTunnel) -> DbResult<Vec<String>> {
    let dest = destination(ssh)?;
    let mut a = Vec::new();
    // The same file the built-in client checks host keys against.
    if let Some(p) = crate::env::var_os("KNOWN_HOSTS") {
        a.push("-o".into());
        a.push(format!("UserKnownHostsFile=\"{}\"", p.to_string_lossy()));
    }
    if ssh.port != 22 && ssh.port != 0 {
        a.push("-p".into());
        a.push(ssh.port.to_string());
    }
    let key = ssh.key_path.trim();
    if !key.is_empty() {
        a.push("-i".into());
        a.push(crate::env::expand_home(key).to_string_lossy().into_owned());
    }
    a.push("--".into());
    a.push(dest);
    Ok(a)
}

/// One line for the user from ssh's stderr: what went wrong and the fix.
pub fn explain(stderr: &str, dest: &str) -> String {
    let has = |s: &str| stderr.contains(s);
    let hint = if bind_failed(stderr) {
        "the local forward port could not be bound (another program took it)".to_owned()
    } else if has("passphrase") || has("Permission denied (publickey") || has("Permission denied") {
        format!(
            "login refused. DBreak runs ssh with BatchMode=yes, so it cannot ask for a key \
             passphrase or a password: add the key to the agent (`ssh-add <key file>`; macOS: \
             `ssh-add --apple-use-keychain <key file>`) and check that `ssh {dest}` logs in \
             without a prompt"
        )
    } else if has("REMOTE HOST IDENTIFICATION HAS CHANGED") {
        format!(
            "the host key of {dest} changed since it was trusted. Check with the server's owner \
             before removing the old key (`ssh-keygen -R <host>`)"
        )
    } else if has("Host key verification failed") || has("No ED25519 host key is known") {
        format!(
            "the host key is not trusted yet: run `ssh {dest}` once in a terminal and accept it"
        )
    } else if has("Could not resolve hostname") {
        format!("cannot resolve {dest}: check the host name or the ~/.ssh/config alias")
    } else if has("Connection refused") {
        format!("{dest} refused the SSH connection (wrong port, or sshd not running)")
    } else if has("timed out") {
        format!("{dest} did not answer in time (network, firewall or VPN)")
    } else if has("administratively prohibited") || has("forwarding") {
        "the SSH server does not allow port forwarding (AllowTcpForwarding)".to_owned()
    } else if stderr.trim().is_empty() {
        "ssh exited without a message".to_owned()
    } else {
        "ssh failed".to_owned()
    };
    let tail: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let tail = tail[tail.len().saturating_sub(3)..].join(" · ");
    if tail.is_empty() {
        format!("system ssh: {hint}")
    } else {
        format!("system ssh: {hint} (ssh said: {tail})")
    }
}

/// A running `ssh -N -L …` child. Dropping it cancels the forward in a
/// ControlMaster (when one may hold it) and kills the child.
pub struct SystemTunnel {
    pub local_port: u16,
    id: u64,
}

impl Drop for SystemTunnel {
    fn drop(&mut self) {
        let live = LIVE.lock().ok().and_then(|mut m| m.remove(&self.id));
        if let Some(l) = live {
            stop_aside(l);
        }
    }
}

/// [`stop`] on a thread of its own: a tunnel may drop on a worker of the
/// async runtime, and `ssh -O cancel` can take seconds.
fn stop_aside(l: Live) {
    let (count, changed) = &STOPPING;
    *count.lock().unwrap_or_else(|e| e.into_inner()) += 1;
    crate::logging::spawn("ssh-stop", move || {
        stop(l);
        *count.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        changed.notify_all();
    });
}

/// Wait until every closed tunnel is really gone, `limit` at most.
pub fn wait_stopped(limit: Duration) -> bool {
    let (count, changed) = &STOPPING;
    let guard = count.lock().unwrap_or_else(|e| e.into_inner());
    changed
        .wait_timeout_while(guard, limit, |n| *n > 0)
        .is_ok_and(|(_, t)| !t.timed_out())
}

fn stop(mut l: Live) {
    if let Some((program, argv)) = &l.cancel {
        cancel_forward(program, argv);
    }
    kill(&mut l.child);
}

/// Run `ssh -O cancel …` for at most [`CANCEL_TIMEOUT`]; its failure (no
/// master, nothing to cancel) is only logged.
fn cancel_forward(program: &std::path::Path, argv: &[String]) {
    let child = dbreak_core::process::no_window(&mut Command::new(program))
        .args(argv)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    let mut c = match child {
        Ok(c) => c,
        Err(e) => {
            tracing::debug!("system ssh: cannot run the cancel: {e}");
            return;
        }
    };
    let until = Instant::now() + CANCEL_TIMEOUT;
    loop {
        match c.try_wait() {
            Ok(Some(status)) => {
                tracing::debug!("system ssh: -O cancel exited ({status})");
                return;
            }
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                tracing::warn!("system ssh: -O cancel did not finish in time");
                kill(&mut c);
                return;
            }
            Err(e) => {
                tracing::debug!("system ssh: -O cancel: {e}");
                return;
            }
        }
    }
}

fn kill(c: &mut Child) {
    if matches!(c.try_wait(), Ok(None))
        && let Err(e) = c.kill()
    {
        tracing::warn!("system ssh: kill failed: {e}");
    }
    if let Err(e) = c.wait() {
        tracing::warn!("system ssh: wait failed: {e}");
    }
}

/// Kill every ssh child DBreak started that is still running (app exit).
/// Returns how many were stopped.
pub fn shutdown() -> usize {
    let tunnels: Vec<Live> = match LIVE.lock() {
        Ok(mut m) => m.drain().map(|(_, l)| l).collect(),
        Err(_) => return 0,
    };
    let n = tunnels.len();
    for l in tunnels {
        stop_aside(l);
    }
    // Side by side, and each has its own limit for the cancel.
    if !wait_stopped(CANCEL_TIMEOUT + Duration::from_secs(1)) {
        tracing::warn!("system ssh: a tunnel did not stop in time");
    }
    n
}

/// How many ssh children are running (tests, the status bar).
pub fn running() -> usize {
    LIVE.lock().map(|m| m.len()).unwrap_or(0)
}

/// `accepts` until it answers or `limit` passes (50 ms apart).
async fn accepts_within(port: u16, limit: Duration) -> bool {
    let until = Instant::now() + limit;
    loop {
        if accepts(port).await {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// ssh's stderr after it exited: the local `-L` bind failed (its own
/// listener, or a ControlMaster's that refused the forward).
pub fn bind_failed(stderr: &str) -> bool {
    let has = |s: &str| stderr.contains(s);
    has("Address already in use")
        || has("cannot listen to port")
        || has("bind [")
        || has("master forward request failed")
}

/// Why one ssh start failed.
enum OpenFail {
    /// ssh exited because the local port could not be bound: worth a
    /// retry on another port. Carries the explained message.
    Bind(String),
    Other(DriverError),
}

impl From<DriverError> for OpenFail {
    fn from(e: DriverError) -> Self {
        Self::Other(e)
    }
}

fn free_port() -> DbResult<u16> {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0))?;
    Ok(l.local_addr()?.port())
}

/// Start ssh and wait until the forward accepts (or ssh exits).
pub async fn open(ssh: &SshTunnel, db_host: &str, db_port: u16) -> DbResult<SystemTunnel> {
    let Some(program) = ssh_program() else {
        bail!(
            "system ssh: no `ssh` program on PATH. Install OpenSSH, or switch this source's \
             SSH client to built-in"
        );
    };
    open_with(&program, ssh, db_host, db_port, use_control_master()).await
}

/// [`open`] with a given program (tests run a fake `ssh` script). A bind
/// failure (review #22) is retried on a new free port, [`BIND_ATTEMPTS`]
/// times in all; any other failure is returned at once.
async fn open_with(
    program: &std::path::Path,
    ssh: &SshTunnel,
    db_host: &str,
    db_port: u16,
    use_master: bool,
) -> DbResult<SystemTunnel> {
    let dest = destination(ssh)?;
    let mut last = String::new();
    for attempt in 1..=BIND_ATTEMPTS {
        let local_port = free_port()?;
        match open_once(
            program, ssh, &dest, local_port, db_host, db_port, use_master,
        )
        .await
        {
            Ok(t) => return Ok(t),
            Err(OpenFail::Other(e)) => return Err(e),
            Err(OpenFail::Bind(msg)) => {
                tracing::warn!(
                    "system ssh: local port {local_port} could not be bound \
                     (attempt {attempt} of {BIND_ATTEMPTS})"
                );
                last = msg;
            }
        }
    }
    bail!(
        "system ssh: could not bind a local port for the forward after {BIND_ATTEMPTS} \
         attempts (another program took each free port). Last error: {last}"
    )
}

/// Whether the local end of the forward accepts a connection (300 ms).
async fn accepts(local_port: u16) -> bool {
    matches!(
        tokio::time::timeout(
            Duration::from_millis(300),
            tokio::net::TcpStream::connect(("127.0.0.1", local_port)),
        )
        .await,
        Ok(Ok(_))
    )
}

/// The forward is up: from now on a ControlMaster may hold it, so closing
/// the tunnel cancels it there first (`cancel` is `None` when
/// `use_control_master` is off).
fn arm_cancel(id: u64, program: &std::path::Path, cancel: Option<Vec<String>>) {
    if let (Some(argv), Ok(mut m)) = (cancel, LIVE.lock())
        && let Some(l) = m.get_mut(&id)
    {
        l.cancel = Some((program.to_path_buf(), argv));
    }
}

async fn open_once(
    program: &std::path::Path,
    ssh: &SshTunnel,
    dest: &str,
    local_port: u16,
    db_host: &str,
    db_port: u16,
    use_master: bool,
) -> Result<SystemTunnel, OpenFail> {
    let argv = args(ssh, local_port, db_host, db_port, use_master)?;
    let mut cancel = if use_master {
        Some(cancel_args(ssh, local_port, db_host, db_port)?)
    } else {
        None
    };
    tracing::info!("system ssh: {} {}", program.display(), argv.join(" "));
    let mut child = dbreak_core::process::no_window(&mut Command::new(program))
        .args(&argv)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| err!("system ssh: cannot start {}: {e}", program.display()))?;
    let stderr_buf = Arc::new(Mutex::new(String::new()));
    // Set when ssh's stderr is closed (all of it is in the buffer).
    let done = Arc::new(AtomicBool::new(child.stderr.is_none()));
    // Set when ssh says its own listener is up (review #7).
    let listening = Arc::new(AtomicBool::new(false));
    if let Some(err) = child.stderr.take() {
        let buf = stderr_buf.clone();
        let done = done.clone();
        let listening = listening.clone();
        crate::logging::spawn("ssh-stderr", move || {
            for line in BufReader::new(err).lines() {
                let Ok(line) = line else { break };
                tracing::debug!("ssh: {line}");
                if listening_line(&line, local_port) {
                    listening.store(true, Ordering::Release);
                }
                // `-v` chatter stays out of the text that explains a failure.
                if line.starts_with("debug") {
                    continue;
                }
                if let Ok(mut b) = buf.lock()
                    && b.len() < STDERR_CAP
                {
                    b.push_str(&line);
                    b.push('\n');
                }
            }
            done.store(true, Ordering::Release);
        });
    }
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut m) = LIVE.lock() {
        m.insert(
            id,
            Live {
                child,
                cancel: None,
            },
        );
    }
    // From here on the guard owns the child: an error return kills it.
    let tunnel = SystemTunnel { local_port, id };
    let started = Instant::now();
    loop {
        let exited = LIVE
            .lock()
            .ok()
            .and_then(|mut m| m.get_mut(&id).map(|l| l.child.try_wait()));
        match exited {
            Some(Ok(Some(status))) => {
                for _ in 0..20 {
                    if done.load(Ordering::Acquire) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                // With a ControlMaster already running (and stdin closed)
                // ssh hands the forward to the master and exits 0: the
                // tunnel is up, held by the master. (Exit 0 with
                // ExitOnForwardFailure means the master bound the port
                // itself: a foreign listener would have failed that bind.) The master may open the
                // listener a moment after the client exits: probe for up to
                // a second (one probe lost that race under load).
                if status.success() && accepts_within(local_port, Duration::from_secs(1)).await {
                    tracing::info!(
                        "system ssh: the forward on {local_port} is held by a running ControlMaster"
                    );
                    arm_cancel(id, program, cancel.take());
                    return Ok(tunnel);
                }
                let text = stderr_buf.lock().map(|b| b.clone()).unwrap_or_default();
                tracing::warn!("system ssh exited ({status}) before the forward was up");
                let msg = explain(&text, dest);
                if !status.success() && bind_failed(&text) {
                    return Err(OpenFail::Bind(msg));
                }
                return Err(err!("{msg}").into());
            }
            Some(Err(e)) => return Err(err!("system ssh: {e}").into()),
            None => {
                return Err(err!("system ssh: stopped while connecting (app exit)").into());
            }
            Some(Ok(None)) => {}
        }
        if listening.load(Ordering::Acquire) && accepts(local_port).await {
            arm_cancel(id, program, cancel.take());
            return Ok(tunnel);
        }
        if started.elapsed() > OPEN_TIMEOUT {
            let text = stderr_buf.lock().map(|b| b.clone()).unwrap_or_default();
            drop(tunnel);
            return Err(err!(
                "system ssh: the forward to {db_host}:{db_port} through {dest} was not up after \
                 {} s{}",
                OPEN_TIMEOUT.as_secs(),
                if text.trim().is_empty() {
                    String::new()
                } else {
                    format!(" (ssh said: {})", text.trim().replace('\n', " · "))
                }
            )
            .into());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::SshMode;

    /// Tests that start children and count [`running`] take turns
    /// (those tests are unix-only, like the helpers).
    #[cfg(unix)]
    static SERIAL: Mutex<()> = Mutex::new(());

    #[cfg(unix)]
    fn serial() -> std::sync::MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn t(host: &str, port: u16, user: &str, key: &str) -> SshTunnel {
        SshTunnel {
            host: host.into(),
            port,
            user: user.into(),
            key_path: key.into(),
            mode: SshMode::System,
        }
    }

    #[test]
    fn args_for_an_alias_leave_port_user_and_key_to_ssh_config() {
        let a = args(
            &t("prod-bastion", 22, "", ""),
            40001,
            "db.internal",
            5432,
            true,
        )
        .unwrap();
        assert_eq!(
            a,
            [
                "-N",
                "-v",
                "-L",
                "127.0.0.1:40001:db.internal:5432",
                "-o",
                "ExitOnForwardFailure=yes",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "-o",
                "ServerAliveInterval=30",
                "-o",
                "ControlMaster=no",
                "--",
                "prod-bastion",
            ]
        );
    }

    /// Review #23, `ssh.use_control_master = false`: no master is used
    /// either, the tunnel always has its own connection.
    #[test]
    fn args_without_control_master_also_drop_the_control_path() {
        let on = args(&t("b", 2222, "ops", "/k/id"), 40003, "db", 5432, true).unwrap();
        let off = args(&t("b", 2222, "ops", "/k/id"), 40003, "db", 5432, false).unwrap();
        assert_eq!(
            on.join(" "),
            "-N -v -L 127.0.0.1:40003:db:5432 -o ExitOnForwardFailure=yes -o BatchMode=yes \
             -o ConnectTimeout=10 -o ServerAliveInterval=30 -o ControlMaster=no \
             -p 2222 -i /k/id -- ops@b"
        );
        assert_eq!(
            off.join(" "),
            "-N -v -L 127.0.0.1:40003:db:5432 -o ExitOnForwardFailure=yes -o BatchMode=yes \
             -o ConnectTimeout=10 -o ServerAliveInterval=30 -o ControlMaster=no \
             -o ControlPath=none -p 2222 -i /k/id -- ops@b"
        );
    }

    #[test]
    fn cancel_args_name_the_same_forward_and_destination() {
        let c = cancel_args(&t("b", 2222, "ops", "/k/id"), 40003, "db", 5432).unwrap();
        assert_eq!(
            c.join(" "),
            "-O cancel -L 127.0.0.1:40003:db:5432 -o BatchMode=yes -p 2222 -i /k/id -- ops@b"
        );
        let alias = cancel_args(&t("prod-bastion", 22, "", ""), 1, "::1", 5432).unwrap();
        assert_eq!(
            alias.join(" "),
            "-O cancel -L 127.0.0.1:1:[::1]:5432 -o BatchMode=yes -- prod-bastion"
        );
        assert!(cancel_args(&t("b", 22, "", ""), 1, "-db", 1).is_err());
    }

    #[test]
    fn args_carry_port_key_and_user_when_set() {
        let a = args(
            &t("bastion.example.com", 2222, "ops", "/k/id"),
            40002,
            "10.0.0.5",
            3306,
            true,
        )
        .unwrap();
        let s = a.join(" ");
        assert!(s.contains("-p 2222"), "{s}");
        assert!(s.contains("-i /k/id"), "{s}");
        assert!(s.ends_with("-- ops@bastion.example.com"), "{s}");
        assert!(s.contains("-L 127.0.0.1:40002:10.0.0.5:3306"), "{s}");
    }

    #[test]
    fn ipv6_db_host_is_bracketed() {
        let a = args(&t("b", 22, "", ""), 1, "::1", 5432, true).unwrap();
        assert_eq!(a[3], "127.0.0.1:1:[::1]:5432");
    }

    #[test]
    fn option_like_values_are_refused() {
        assert!(args(&t("-oProxyCommand=x", 22, "", ""), 1, "db", 1, true).is_err());
        assert!(args(&t("b", 22, "-l", ""), 1, "db", 1, true).is_err());
        assert!(args(&t("b c", 22, "", ""), 1, "db", 1, true).is_err());
        assert!(args(&t("b", 22, "a@b", ""), 1, "db", 1, true).is_err());
        assert!(args(&t("b", 22, "", ""), 1, "-db", 1, true).is_err());
        assert!(args(&t("", 22, "", ""), 1, "db", 1, true).is_err());
    }

    #[test]
    fn explain_names_the_fix_for_a_passphrase_key() {
        let m = explain(
            "ops@bastion: Permission denied (publickey).\n",
            "ops@bastion",
        );
        assert!(m.starts_with("system ssh: login refused"), "{m}");
        assert!(m.contains("ssh-add"), "{m}");
        assert!(m.contains("BatchMode=yes"), "{m}");
        assert!(
            m.contains("ssh said: ops@bastion: Permission denied"),
            "{m}"
        );
    }

    #[test]
    fn explain_other_failures() {
        assert!(explain("Host key verification failed.", "b").contains("run `ssh b` once"));
        assert!(
            explain(
                "ssh: Could not resolve hostname nope: nodename nor servname",
                "nope"
            )
            .contains("cannot resolve nope")
        );
        assert!(
            explain("ssh: connect to host b port 22: Connection refused", "b").contains("refused")
        );
        assert!(explain("", "b").contains("without a message"));
        assert!(explain("bind [127.0.0.1]:5: Address already in use", "b").contains("bound"));
        // Through an existing ControlMaster ssh only says the master refused.
        let mux = "mux_client_forward: forwarding request failed: Port forwarding failed\n\
                   muxclient: master forward request failed\n";
        assert!(bind_failed(mux));
        assert!(
            explain(mux, "b").contains("could not be bound"),
            "{}",
            explain(mux, "b")
        );
        assert!(!bind_failed("Permission denied (publickey)."));
    }

    /// A child that is not ssh at all exits at once: the error carries its
    /// stderr and nothing stays registered.
    #[cfg(unix)]
    #[test]
    fn a_child_that_exits_early_is_reported_and_reaped() {
        let _serial = serial();
        let before = running();
        let r = crate::runtime().block_on(open_once(
            std::path::Path::new("/bin/sh"),
            &t("b", 22, "", ""),
            "b",
            free_port().unwrap(),
            "db",
            5432,
            false,
        ));
        let e = match r {
            Err(OpenFail::Other(e)) => e.to_string(),
            Err(OpenFail::Bind(m)) => panic!("not a bind failure: {m}"),
            Ok(_) => panic!("/bin/sh is not ssh"),
        };
        assert!(e.starts_with("system ssh:"), "{e}");
        assert_eq!(running(), before);
    }

    /// A fake `ssh` (a shell script in a temp dir) that counts its starts,
    /// logs the local port it was given and then behaves as `mode` says:
    /// `bind-once` fails the first bind and listens on the second start,
    /// `bind-always` fails every bind, `denied` fails the login, `ok`
    /// listens at once, `handoff` exits 0 like a client whose forward a
    /// ControlMaster took over. `-O …` (the cancel) is logged and exits 0.
    #[cfg(unix)]
    struct FakeSsh {
        dir: PathBuf,
        program: PathBuf,
    }

    #[cfg(unix)]
    impl FakeSsh {
        fn new(mode: &str) -> Self {
            use std::os::unix::fs::PermissionsExt;
            static N: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "dbreak-fake-ssh-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let program = dir.join("ssh");
            let script = format!(
                r#"#!/bin/sh
d='{dir}'
if [ "$1" = "-O" ]; then echo "$*" > "$d/cancel"; exit 0; fi
n=$(cat "$d/count" 2>/dev/null || echo 0); n=$((n+1)); echo $n > "$d/count"
for a in "$@"; do case "$a" in 127.0.0.1:*) spec=$a;; esac; done
port=$(echo "$spec" | cut -d: -f2)
case '{mode}' in
  denied) echo "tester@b: Permission denied (publickey)." >&2; exit 255;;
  ok) fail=0;;
  handoff) echo "$port" > "$d/listen.tmp" && mv "$d/listen.tmp" "$d/listen"; exit 0;;
  bind-always) fail=1;;
  bind-once) if [ $n -eq 1 ]; then fail=1; else fail=0; fi;;
  squat-once) if [ $n -eq 1 ]; then
      echo "$port" > "$d/squat.tmp" && mv "$d/squat.tmp" "$d/squat"; sleep 1
      echo "bind [127.0.0.1]:$port: Address already in use" >&2
      echo "Could not request local forwarding." >&2
      exit 255
    fi; fail=0;;
esac
if [ $fail -eq 1 ]; then
  echo "bind [127.0.0.1]:$port: Address already in use" >&2
  echo "channel_setup_fwd_listener_tcpip: cannot listen to port: $port" >&2
  echo "Could not request local forwarding." >&2
  exit 255
fi
echo "$port" > "$d/listen.tmp" && mv "$d/listen.tmp" "$d/listen"
echo "debug1: Local forwarding listening on 127.0.0.1 port $port." >&2
exec sleep 30
"#,
                dir = dir.display()
            );
            std::fs::write(&program, script).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            Self { dir, program }
        }

        fn attempts(&self) -> u32 {
            std::fs::read_to_string(self.dir.join("count"))
                .map(|s| s.trim().parse().unwrap_or(0))
                .unwrap_or(0)
        }

        /// Stand in for ssh's listener: once the script logs its port,
        /// listen there so the probe in `open_once` connects.
        fn listen_when_asked(&self) -> std::sync::mpsc::Receiver<Option<u16>> {
            let file = self.dir.join("listen");
            let (tx, rx) = std::sync::mpsc::channel();
            crate::logging::spawn("fake-ssh-listener", move || {
                let until = Instant::now() + Duration::from_secs(10);
                let mut got = None;
                while got.is_none() && Instant::now() < until {
                    if let Ok(s) = std::fs::read_to_string(&file)
                        && let Ok(port) = s.trim().parse::<u16>()
                        && let Ok(l) = std::net::TcpListener::bind(("127.0.0.1", port))
                    {
                        // Accept the probe, then let the listener go.
                        let _ = l.accept();
                        got = Some(port);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                let _ = tx.send(got);
            });
            rx
        }
    }

    #[cfg(unix)]
    impl Drop for FakeSsh {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_local_bind_is_retried_on_a_new_port() {
        let _serial = serial();
        let fake = FakeSsh::new("bind-once");
        let listener = fake.listen_when_asked();
        let before = running();
        let t = crate::runtime()
            .block_on(open_with(
                &fake.program,
                &t("b", 22, "", ""),
                "db",
                5432,
                false,
            ))
            .expect("second attempt connects");
        assert_eq!(fake.attempts(), 2);
        let port = listener
            .recv_timeout(Duration::from_secs(10))
            .ok()
            .flatten()
            .expect("the fake listened");
        assert_eq!(t.local_port, port);
        drop(t);
        assert_eq!(running(), before);
    }

    /// Review #23: with `use_control_master` on, closing the tunnel runs
    /// `ssh -O cancel` for the same forward before the child is killed; off,
    /// it runs nothing.
    #[cfg(unix)]
    #[test]
    fn closing_a_tunnel_cancels_its_forward_in_a_master() {
        let _serial = serial();
        for use_master in [true, false] {
            let fake = FakeSsh::new("ok");
            let listener = fake.listen_when_asked();
            let t = crate::runtime()
                .block_on(open_with(
                    &fake.program,
                    &t("b", 2222, "ops", ""),
                    "db",
                    5432,
                    use_master,
                ))
                .expect("connects");
            let port = t.local_port;
            let _ = listener.recv_timeout(Duration::from_secs(10));
            assert!(!fake.dir.join("cancel").exists());
            drop(t);
            assert!(wait_stopped(CANCEL_TIMEOUT));
            let cancel = std::fs::read_to_string(fake.dir.join("cancel")).ok();
            if use_master {
                assert_eq!(
                    cancel.as_deref().map(str::trim),
                    Some(
                        format!(
                            "-O cancel -L 127.0.0.1:{port}:db:5432 -o BatchMode=yes -p 2222 -- ops@b"
                        )
                        .as_str()
                    )
                );
            } else {
                assert_eq!(cancel, None);
            }
        }
    }

    /// ssh with stdin closed exits 0 once a running ControlMaster holds
    /// the forward: the tunnel is up, and closing it cancels the forward.
    #[cfg(unix)]
    #[test]
    fn a_forward_handed_to_a_master_is_up_and_cancelled_on_close() {
        let _serial = serial();
        let fake = FakeSsh::new("handoff");
        let listener = fake.listen_when_asked();
        let t = crate::runtime()
            .block_on(open_with(
                &fake.program,
                &t("b", 22, "", ""),
                "db",
                5432,
                true,
            ))
            .expect("held by the master");
        let port = t.local_port;
        assert_eq!(
            listener
                .recv_timeout(Duration::from_secs(10))
                .ok()
                .flatten(),
            Some(port)
        );
        drop(t);
        assert!(wait_stopped(CANCEL_TIMEOUT));
        let cancel = std::fs::read_to_string(fake.dir.join("cancel")).unwrap_or_default();
        assert!(
            cancel.starts_with(&format!("-O cancel -L 127.0.0.1:{port}:db:5432")),
            "{cancel}"
        );
    }

    /// Review #7: another program listening on the probed port before ssh
    /// binds it is never taken for the tunnel; ssh's bind then fails and
    /// the next port is used.
    #[cfg(unix)]
    #[test]
    fn a_foreign_listener_on_the_port_is_not_the_tunnel() {
        let _serial = serial();
        let fake = FakeSsh::new("squat-once");
        // A foreign program binds the port ssh was given and holds it (the
        // kernel completes the probe's handshake from its backlog).
        let squat_file = fake.dir.join("squat");
        let (tx, squatter) = std::sync::mpsc::channel();
        crate::logging::spawn("fake-squatter", move || {
            let until = Instant::now() + Duration::from_secs(10);
            while Instant::now() < until {
                if let Ok(s) = std::fs::read_to_string(&squat_file)
                    && let Ok(port) = s.trim().parse::<u16>()
                    && let Ok(l) = std::net::TcpListener::bind(("127.0.0.1", port))
                {
                    let _ = tx.send(Some(port));
                    std::thread::sleep(Duration::from_secs(3));
                    drop(l);
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = tx.send(None);
        });
        let listener = fake.listen_when_asked();
        let t = crate::runtime()
            .block_on(open_with(
                &fake.program,
                &t("b", 22, "", ""),
                "db",
                5432,
                false,
            ))
            .expect("the second port is ssh's own");
        let squatted = squatter
            .recv_timeout(Duration::from_secs(10))
            .ok()
            .flatten()
            .expect("the squatter answered");
        assert_eq!(fake.attempts(), 2);
        assert_ne!(t.local_port, squatted);
        let port = listener
            .recv_timeout(Duration::from_secs(10))
            .ok()
            .flatten();
        assert_eq!(port, Some(t.local_port));
    }

    #[test]
    fn only_ssh_s_own_listening_line_counts() {
        assert!(listening_line(
            "debug1: Local forwarding listening on 127.0.0.1 port 41234.",
            41234
        ));
        assert!(!listening_line(
            "debug1: Local forwarding listening on 127.0.0.1 port 412345.",
            41234
        ));
        assert!(!listening_line("debug1: Connecting to b port 22.", 41234));
    }

    #[cfg(unix)]
    #[test]
    fn bind_failures_stop_after_three_attempts() {
        let _serial = serial();
        let fake = FakeSsh::new("bind-always");
        let before = running();
        let e = crate::runtime()
            .block_on(open_with(
                &fake.program,
                &t("b", 22, "", ""),
                "db",
                5432,
                false,
            ))
            .err()
            .expect("every bind fails")
            .to_string();
        assert_eq!(fake.attempts(), BIND_ATTEMPTS as u32);
        assert!(e.contains("could not bind a local port"), "{e}");
        assert_eq!(running(), before);
    }

    #[cfg(unix)]
    #[test]
    fn other_ssh_failures_are_not_retried() {
        let _serial = serial();
        let fake = FakeSsh::new("denied");
        let e = crate::runtime()
            .block_on(open_with(
                &fake.program,
                &t("b", 22, "", ""),
                "db",
                5432,
                false,
            ))
            .err()
            .expect("login fails")
            .to_string();
        assert_eq!(fake.attempts(), 1);
        assert!(e.contains("login refused"), "{e}");
    }
}
