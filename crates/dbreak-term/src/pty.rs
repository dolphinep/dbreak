//! A live terminal session: the shell in a PTY, a reader thread feeding the
//! parser, and the calls the UI makes (write, resize, snapshot). Dropping a
//! [`Terminal`] kills the shell.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard};

use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};

use super::state::{self, Parser, TermState};

type BoxError = Box<dyn std::error::Error + Send + Sync + 'static>;

/// Starting a terminal failed: which step, and why.
#[derive(Debug, thiserror::Error)]
#[error("{what}: {source}")]
pub struct SpawnError {
    pub what: String,
    #[source]
    pub source: BoxError,
}

fn step<T, E: Into<BoxError>>(r: Result<T, E>, what: impl Into<String>) -> Result<T, SpawnError> {
    r.map_err(|e| SpawnError {
        what: what.into(),
        source: e.into(),
    })
}

/// How to start a terminal.
#[derive(Clone, Debug, Default)]
pub struct SpawnOptions {
    /// Program to run; `None` = the user's `$SHELL`, else `/bin/zsh`, else
    /// `/bin/sh`.
    pub shell: Option<String>,
    /// Arguments (e.g. `-l` for a login shell).
    pub args: Vec<String>,
    pub cwd: PathBuf,
    /// Added to (or overriding) the app's environment.
    pub env: Vec<(String, String)>,
    /// Removed from the inherited environment (secrets).
    pub env_remove: Vec<String>,
    pub rows: u16,
    pub cols: u16,
}

/// The shell to run when none is given.
pub fn default_shell() -> String {
    if cfg!(windows) {
        return std::env::var("COMSPEC").unwrap_or_else(|_| "cmd.exe".into());
    }
    if let Ok(s) = std::env::var("SHELL")
        && !s.is_empty()
        && std::path::Path::new(&s).exists()
    {
        return s;
    }
    if std::path::Path::new("/bin/zsh").exists() {
        "/bin/zsh".into()
    } else {
        "/bin/sh".into()
    }
}

/// The program's file name ("zsh"), for headers.
pub fn shell_name(shell: &str) -> String {
    std::path::Path::new(shell)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| shell.to_owned())
}

struct Shared {
    parser: Mutex<Parser>,
    /// Bumped on every change, so the UI re-snapshots only when needed.
    generation: AtomicU64,
    exited: AtomicBool,
}

/// Writes waiting for a program that does not read its input; more are
/// dropped (keys typed at a stuck program, not a paste: that is one write).
const INPUT_QUEUE: usize = 1024;

fn queue_input(to: &SyncSender<Vec<u8>>, bytes: Vec<u8>) {
    if let Err(e) = to.try_send(bytes) {
        tracing::debug!("terminal input dropped: {e}");
    }
}

pub struct Terminal {
    shared: Arc<Shared>,
    input: SyncSender<Vec<u8>>,
    master: Box<dyn MasterPty + Send>,
    /// `None` once [`Terminal::kill`] handed it to its reaper.
    child: Option<Box<dyn Child + Send + Sync>>,
    size: (u16, u16),
    /// Program file name ("zsh").
    pub shell: String,
    pub cwd: PathBuf,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Terminal {
    /// Start the shell. `wake` is called (from the reader thread) whenever
    /// new output arrived or the shell exited — the UI requests a repaint.
    pub fn spawn(opts: SpawnOptions, wake: impl Fn() + Send + 'static) -> Result<Self, SpawnError> {
        let rows = opts.rows.max(2);
        let cols = opts.cols.max(10);
        let pair = step(
            native_pty_system().openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            }),
            "open a PTY",
        )?;
        let program = opts.shell.clone().unwrap_or_else(default_shell);
        let mut cmd = CommandBuilder::new(&program);
        cmd.args(&opts.args);
        cmd.cwd(&opts.cwd);
        for k in &opts.env_remove {
            cmd.env_remove(k);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        cmd.env("TERM_PROGRAM", "DBreak");
        for (k, v) in &opts.env {
            cmd.env(k, v);
        }
        let child = step(pair.slave.spawn_command(cmd), format!("start {program}"))?;
        // The slave end belongs to the child now; holding it would keep the
        // PTY open after the shell exits (no EOF on the reader).
        drop(pair.slave);
        let mut reader = step(pair.master.try_clone_reader(), "PTY reader")?;
        let mut writer = step(pair.master.take_writer(), "PTY writer")?;
        let shared = Arc::new(Shared {
            parser: Mutex::new(state::new_parser(rows, cols)),
            generation: AtomicU64::new(1),
            exited: AtomicBool::new(false),
        });
        // Writes block while the program does not read its input, so they
        // get a thread of their own: neither the UI nor the reader (which
        // must keep draining the program's output) ever waits for one.
        let (input, queue) = sync_channel::<Vec<u8>>(INPUT_QUEUE);
        let writer_thread = std::thread::Builder::new()
            .name("dbreak-pty-writer".into())
            .spawn(move || {
                for bytes in queue {
                    if let Err(e) = writer.write_all(&bytes).and_then(|()| writer.flush()) {
                        tracing::debug!("terminal input not written: {e}");
                        break;
                    }
                }
            });
        step(writer_thread, "start the PTY writer thread")?;
        {
            // Weak: a background job that keeps the PTY open after the tab
            // closed must not keep the parser and its history too.
            let shared = Arc::downgrade(&shared);
            let input = input.clone();
            let reader_thread = std::thread::Builder::new()
                .name("dbreak-pty-reader".into())
                .spawn(move || {
                    let mut buf = vec![0u8; 16 * 1024];
                    loop {
                        let n = match reader.read(&mut buf) {
                            Ok(0) => break,
                            Ok(n) => n,
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                            Err(_) => break,
                        };
                        let Some(shared) = shared.upgrade() else {
                            return;
                        };
                        let replies = {
                            let mut p = lock(&shared.parser);
                            p.process(&buf[..n]);
                            std::mem::take(&mut p.callbacks_mut().replies)
                        };
                        if !replies.is_empty() {
                            queue_input(&input, replies);
                        }
                        shared.generation.fetch_add(1, Ordering::Release);
                        wake();
                    }
                    if let Some(shared) = shared.upgrade() {
                        shared.exited.store(true, Ordering::Release);
                        shared.generation.fetch_add(1, Ordering::Release);
                        wake();
                    }
                });
            step(reader_thread, "start the PTY reader thread")?;
        }
        Ok(Self {
            shared,
            input,
            master: pair.master,
            child: Some(child),
            size: (rows, cols),
            shell: shell_name(&program),
            cwd: opts.cwd,
        })
    }

    /// Send bytes to the program (keys, paste); never waits for it.
    pub fn write(&self, bytes: &[u8]) {
        if !bytes.is_empty() {
            queue_input(&self.input, bytes.to_vec());
        }
    }

    /// Resize the PTY (the program gets SIGWINCH) and the parser.
    pub fn resize(&mut self, rows: u16, cols: u16) {
        let (rows, cols) = (rows.max(2), cols.max(10));
        if (rows, cols) == self.size {
            return;
        }
        self.size = (rows, cols);
        // The PTY first: what the program draws for the new size is then
        // parsed at that size.
        if let Err(e) = self.master.resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        }) {
            tracing::debug!("terminal resize failed: {e}");
        }
        state::resize(&mut lock(&self.shared.parser), rows, cols);
        self.shared.generation.fetch_add(1, Ordering::Release);
    }

    /// (rows, cols).
    pub fn size(&self) -> (u16, u16) {
        self.size
    }

    /// Changes since the last call to this with the same counter: compare
    /// with a saved value to know whether to re-snapshot.
    pub fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::Acquire)
    }

    pub fn snapshot(&self, offset: usize) -> TermState {
        state::snapshot(&mut lock(&self.shared.parser), offset)
    }

    /// Selected text between two (absolute line, column) points.
    pub fn text_range(&self, a: (usize, u16), b: (usize, u16)) -> String {
        state::text_range(&mut lock(&self.shared.parser), a, b)
    }

    /// Clear screen and history locally (Cmd+K).
    pub fn clear(&self) {
        state::clear(&mut lock(&self.shared.parser));
        self.shared.generation.fetch_add(1, Ordering::Release);
    }

    /// A bell rang since the last call.
    pub fn take_bell(&self) -> bool {
        std::mem::take(&mut lock(&self.shared.parser).callbacks_mut().bell)
    }

    /// The shell has exited (its output is still readable).
    pub fn exited(&self) -> bool {
        self.shared.exited.load(Ordering::Acquire)
    }

    /// End the shell: a hang-up now (what closing a terminal window sends),
    /// then, on a thread of its own, a kill if it does not go, and the wait
    /// that keeps it from staying behind as a zombie.
    pub fn kill(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        // An already exited shell fails both kills; that is the normal case.
        if let Err(e) = child.clone_killer().kill() {
            tracing::debug!("hang up the terminal shell: {e}");
        }
        let reaper = std::thread::Builder::new()
            .name("dbreak-pty-reaper".into())
            .spawn(move || {
                if let Err(e) = child.kill() {
                    tracing::debug!("kill the terminal shell: {e}");
                }
                if let Err(e) = child.wait() {
                    tracing::debug!("reap the terminal shell: {e}");
                }
            });
        if let Err(e) = reaper {
            tracing::warn!("terminal shell not reaped: {e}");
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_names() {
        assert_eq!(shell_name("/bin/zsh"), "zsh");
        assert_eq!(shell_name("bash"), "bash");
    }

    /// Spawns a real process: `cargo test live -- --ignored`.
    #[test]
    #[ignore]
    fn live_spawn_prints_and_exits() {
        let t = Terminal::spawn(
            SpawnOptions {
                shell: Some("/bin/sh".into()),
                args: vec!["-c".into(), "printf hi".into()],
                cwd: std::env::temp_dir(),
                rows: 5,
                cols: 20,
                ..Default::default()
            },
            || {},
        )
        .unwrap();
        let start = std::time::Instant::now();
        while !t.exited() && start.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(t.exited());
        assert_eq!(t.snapshot(0).row_text(0), "hi");
    }

    /// A program that prints position queries and never reads: the reader
    /// used to block writing the replies, and typing then froze the UI.
    #[cfg(unix)]
    #[test]
    #[ignore]
    fn live_a_program_that_never_reads_does_not_block_writes() {
        let mut t = Terminal::spawn(
            SpawnOptions {
                shell: Some("/bin/sh".into()),
                args: vec![
                    "-c".into(),
                    "stty raw -echo; i=0; while [ $i -lt 20000 ]; do printf '\\033[6n'; i=$((i+1)); done; printf done; sleep 30".into(),
                ],
                cwd: std::env::temp_dir(),
                rows: 5,
                cols: 20,
                ..Default::default()
            },
            || {},
        )
        .unwrap();
        let start = std::time::Instant::now();
        for _ in 0..3000 {
            t.write(&[b'x'; 64]);
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(1));
        // (The input may be echoed until `stty` ran.)
        let done = || {
            let s = t.snapshot(0);
            (0..5).any(|r| s.row_text(r).contains("done"))
        };
        while !done() {
            assert!(start.elapsed() < std::time::Duration::from_secs(10));
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // Killed and reaped: the process is gone, not a zombie.
        let pid = t.child.as_ref().and_then(|c| c.process_id()).unwrap();
        t.kill();
        let alive = || {
            std::process::Command::new("ps")
                .args(["-o", "stat=", "-p", &pid.to_string()])
                .output()
                .is_ok_and(|o| !o.stdout.is_empty())
        };
        let start = std::time::Instant::now();
        while alive() {
            assert!(
                start.elapsed() < std::time::Duration::from_secs(5),
                "zombie"
            );
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    /// A full-screen program on the alternate screen: `vim` draws its `~`
    /// lines and status, `:q` returns to the normal screen.
    #[test]
    #[ignore]
    fn live_vim_uses_the_alternate_screen() {
        let wait = |t: &Terminal, f: &dyn Fn(&TermState) -> bool| {
            let start = std::time::Instant::now();
            while start.elapsed() < std::time::Duration::from_secs(5) {
                if f(&t.snapshot(0)) {
                    return true;
                }
                std::thread::sleep(std::time::Duration::from_millis(30));
            }
            false
        };
        let t = Terminal::spawn(
            SpawnOptions {
                shell: Some("vim".into()),
                args: vec!["-u".into(), "NONE".into(), "-N".into()],
                cwd: std::env::temp_dir(),
                rows: 10,
                cols: 40,
                ..Default::default()
            },
            || {},
        )
        .unwrap();
        assert!(wait(&t, &|s| s.alt_screen && s.row_text(1).starts_with('~')));
        t.write(b"ityped\x1b");
        assert!(wait(&t, &|s| s.row_text(0) == "typed"));
        t.write(b":q!\r");
        assert!(wait(&t, &|_| t.exited()));
    }
}
