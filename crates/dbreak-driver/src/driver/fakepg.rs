//! X15 (tests only): a PostgreSQL server that speaks just enough of the
//! wire protocol (trust login, simple queries, refused prepares) to make
//! real tokio-postgres errors and to drop sessions on cue. No live
//! database needed.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// What the server does at the next query (or, for `TerminateNow`, at once).
#[derive(Clone, Debug)]
pub enum Reply {
    /// One text column `v` with these rows.
    Rows(Vec<&'static str>),
    /// A statement without rows, e.g. `BEGIN` or `INSERT 0 1`.
    Done(&'static str),
    /// ERROR 42601 (the session goes on).
    SyntaxError,
    /// FATAL 57P01 (`pg_terminate_backend`), then close.
    Terminate,
    /// FATAL 57P01 sent unasked, right after the previous reply, then close.
    TerminateNow,
}

/// What the server saw (for assertions).
#[derive(Default, Debug)]
pub struct Seen {
    pub sessions: AtomicUsize,
    pub queries: std::sync::Mutex<Vec<String>>,
}

/// Listen on 127.0.0.1; the n-th session plays `scripts[n]` (the last one
/// again for later sessions). A query after its script ran out gets
/// `Rows(["1"])`. Returns the port.
pub async fn serve(scripts: Vec<Vec<Reply>>) -> u16 {
    serve_seen(scripts).await.0
}

/// [`serve`], also returning what the server saw.
pub async fn serve_seen(scripts: Vec<Vec<Reply>>) -> (u16, Arc<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let seen = Arc::new(Seen::default());
    let watch = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else {
                return;
            };
            let n = watch.sessions.fetch_add(1, Ordering::SeqCst);
            let script = scripts
                .get(n)
                .or(scripts.last())
                .cloned()
                .unwrap_or_default();
            let seen = watch.clone();
            tokio::spawn(async move {
                // A test that ends early drops the socket: nothing to report.
                let _ = session(sock, script, &seen).await;
            });
        }
    });
    (port, seen)
}

fn msg(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut m = vec![tag];
    m.extend_from_slice(&(body.len() as i32 + 4).to_be_bytes());
    m.extend_from_slice(body);
    m
}

fn error(severity: &str, code: &str, text: &str) -> Vec<u8> {
    let mut b = Vec::new();
    for (k, v) in [
        (b'S', severity),
        (b'V', severity),
        (b'C', code),
        (b'M', text),
    ] {
        b.push(k);
        b.extend_from_slice(v.as_bytes());
        b.push(0);
    }
    b.push(0);
    msg(b'E', &b)
}

fn ready() -> Vec<u8> {
    msg(b'Z', b"I")
}

fn terminate() -> Vec<u8> {
    error(
        "FATAL",
        "57P01",
        "terminating connection due to administrator command",
    )
}

fn rows(values: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    // RowDescription: one text column `v`.
    let mut d = Vec::new();
    d.extend_from_slice(&1i16.to_be_bytes());
    d.extend_from_slice(b"v\0");
    d.extend_from_slice(&0i32.to_be_bytes());
    d.extend_from_slice(&0i16.to_be_bytes());
    d.extend_from_slice(&25i32.to_be_bytes());
    d.extend_from_slice(&(-1i16).to_be_bytes());
    d.extend_from_slice(&(-1i32).to_be_bytes());
    d.extend_from_slice(&0i16.to_be_bytes());
    out.extend(msg(b'T', &d));
    for v in values {
        let mut r = Vec::new();
        r.extend_from_slice(&1i16.to_be_bytes());
        r.extend_from_slice(&(v.len() as i32).to_be_bytes());
        r.extend_from_slice(v.as_bytes());
        out.extend(msg(b'D', &r));
    }
    out.extend(msg(b'C', format!("SELECT {}\0", values.len()).as_bytes()));
    out
}

async fn session(mut s: TcpStream, script: Vec<Reply>, seen: &Seen) -> std::io::Result<()> {
    // Startup: length + protocol + parameters; trust login.
    let len = s.read_i32().await?;
    let mut startup = vec![0u8; (len - 4).max(0) as usize];
    s.read_exact(&mut startup).await?;
    let mut hello = msg(b'R', &0i32.to_be_bytes());
    hello.extend(msg(b'S', b"client_encoding\0UTF8\0"));
    hello.extend(msg(b'S', b"server_version\0 17.0\0"));
    let mut key = 4242i32.to_be_bytes().to_vec();
    key.extend_from_slice(&7i32.to_be_bytes());
    hello.extend(msg(b'K', &key));
    hello.extend(ready());
    s.write_all(&hello).await?;
    let mut script = script.into_iter().peekable();
    loop {
        if matches!(script.peek(), Some(Reply::TerminateNow)) {
            s.write_all(&terminate()).await?;
            return Ok(());
        }
        let tag = s.read_u8().await?;
        let len = s.read_i32().await?;
        let mut body = vec![0u8; (len - 4).max(0) as usize];
        s.read_exact(&mut body).await?;
        match tag {
            b'X' => return Ok(()),
            // Extended protocol (a prepare for the column types): refused
            // at its Sync, unless the session is to end here.
            b'S' => {
                if matches!(script.peek(), Some(Reply::Terminate)) {
                    s.write_all(&terminate()).await?;
                    return Ok(());
                }
                let mut out = error("ERROR", "0A000", "the fake server does not prepare");
                out.extend(ready());
                s.write_all(&out).await?;
            }
            b'Q' => {
                let sql = String::from_utf8_lossy(&body)
                    .trim_end_matches('\0')
                    .to_owned();
                if let Ok(mut q) = seen.queries.lock() {
                    q.push(sql);
                }
                let mut out = match script.next().unwrap_or(Reply::Rows(vec!["1"])) {
                    Reply::Rows(v) => rows(&v),
                    Reply::Done(tag) => msg(b'C', format!("{tag}\0").as_bytes()),
                    Reply::SyntaxError => error("ERROR", "42601", "syntax error"),
                    Reply::Terminate | Reply::TerminateNow => {
                        s.write_all(&terminate()).await?;
                        return Ok(());
                    }
                };
                out.extend(ready());
                s.write_all(&out).await?;
            }
            // Parse / Bind / Describe / Execute / Close / Flush: wait for Sync.
            _ => {}
        }
    }
}
