//! X9: the stream cut (row limit without touching the user's SQL) through
//! the worker, on all three engines. SQLite always runs (temp file); the
//! PostgreSQL and MySQL tests are `#[ignore]`d and need the demo databases
//! (`demo/up.sh`, `demo/mysql.sh`) and `DBREAK_TEST_PG` / `DBREAK_TEST_MYSQL`:
//!
//! ```sh
//! DBREAK_TEST_PG=postgres://breakfast:breakfast@127.0.0.1:55439/breakfast \
//! DBREAK_TEST_MYSQL=mysql://breakfast:breakfast@127.0.0.1:33069/breakfast \
//! cargo test -p dbreak-driver --test live_stream -- --ignored --nocapture
//! ```
//!
//! They create nothing but a temp table that dies with its transaction.

#[cfg(feature = "sqlite")]
use std::thread;
use std::time::{Duration, Instant};

#[cfg(any(feature = "postgres", feature = "mysql"))]
use dbreak_config::workspace::SslMode;
use dbreak_driver::*;

const PAGE: usize = 500;

fn spawn(info: ConnectionInfo) -> DbHandle {
    let h = DbHandle::spawn(|| {});
    h.send(Request::Connect(info));
    match next(&h) {
        Response::Connected(_) => h,
        other => panic!("connect: {other:?}"),
    }
}

/// The next response (60 s at most).
fn next(h: &DbHandle) -> Response {
    h.recv_timeout(Duration::from_secs(60))
        .expect("no response within 60 s")
}

fn stream(h: &DbHandle, id: u64, sql: &str, offset: usize) {
    h.send(Request::Run {
        id,
        sql: sql.into(),
        params: Vec::new(),
        offset,
        page_size: PAGE,
        mode: RunMode::Stream,
    });
}

/// Responses up to the answer to request `id`: (rows page, other responses).
fn answer(h: &DbHandle, id: u64) -> (Page, Vec<Response>) {
    let mut seen = Vec::new();
    loop {
        match next(h) {
            Response::Rows { id: i, page, .. } if i == id => return (page, seen),
            Response::Error { message, .. } => panic!("request {id}: {message}"),
            other => seen.push(other),
        }
    }
}

/// The first cell of every row.
fn firsts(p: &Page) -> Vec<String> {
    p.rows
        .iter()
        .map(|r| r.get(0).unwrap_or_default().into_owned())
        .collect()
}

fn closed(seen: &[Response]) -> Option<CursorEnd> {
    seen.iter().find_map(|r| match r {
        Response::CursorClosed(e) => Some(*e),
        _ => None,
    })
}

#[cfg(any(feature = "postgres", feature = "mysql"))]
fn info_from(url: &str, engine: Engine) -> ConnectionInfo {
    let u = dbreak_config::workspace::parse_url(url).expect("test URL");
    ConnectionInfo {
        engine,
        host: u.host.unwrap_or_else(|| "127.0.0.1".into()),
        port: u.port.unwrap_or(5432),
        user: u.user.unwrap_or_default(),
        password: u.password.unwrap_or_default(),
        database: u.database.unwrap_or_default(),
        ssl: SslMode::Disable,
        ..Default::default()
    }
}

/// One cell of a one-row query on a monitoring session.
fn scalar(h: &DbHandle, id: u64, sql: &str) -> Option<String> {
    h.send(Request::Run {
        id,
        sql: sql.into(),
        params: Vec::new(),
        offset: 0,
        page_size: 10,
        mode: RunMode::Console,
    });
    let (p, _) = answer(h, id);
    p.rows.text(0, 0).map(std::borrow::Cow::into_owned)
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
fn pg_live_stream_cut_cancels_outside_a_transaction() {
    let Some(url) = dbreak_config::env::var("TEST_PG") else {
        eprintln!("DBREAK_TEST_PG not set; skipped");
        return;
    };
    let info = info_from(&url, Engine::Postgres);
    let h = spawn(info.clone());
    let mon = spawn(info);
    let pid = scalar(&h, 1, "select pg_backend_pid()").expect("pid");
    let sql = "SELECT * FROM generate_series(1, 10_000_000)";

    // The first page comes back long before 10 M rows could.
    let t = Instant::now();
    stream(&h, 2, sql, 0);
    let (p, _) = answer(&h, 2);
    let first_ms = t.elapsed().as_millis();
    assert_eq!(p.rows.len(), PAGE);
    assert!(!p.precise, "more rows must be available");
    assert_eq!(p.total, PAGE + 1);
    assert_eq!(firsts(&p)[0], "1");
    eprintln!("PG first {PAGE} of 10,000,000 rows in {first_ms} ms");
    assert!(first_ms < 15_000, "first page took {first_ms} ms");

    // The statement is still running on the server, waiting for us.
    let active = format!("select state from pg_stat_activity where pid = {pid}");
    assert_eq!(scalar(&mon, 10, &active).as_deref(), Some("active"));

    // Fetch more continues the same stream: rows 501..=1000.
    let t = Instant::now();
    stream(&h, 3, sql, PAGE);
    let (p, _) = answer(&h, 3);
    assert_eq!(p.offset, PAGE);
    assert_eq!(firsts(&p)[0], "501");
    assert_eq!(firsts(&p)[PAGE - 1], "1000");
    assert!(!p.precise);
    eprintln!("PG fetch more in {} ms", t.elapsed().as_millis());

    // Anything else closes it: outside a transaction with a cancel request.
    let t = Instant::now();
    stream(&h, 4, "select 42", 0);
    let (p, seen) = answer(&h, 4);
    assert_eq!(firsts(&p), ["42"]);
    assert_eq!(closed(&seen), Some(CursorEnd::Cancelled), "{seen:?}");
    eprintln!(
        "PG cancel + next statement in {} ms",
        t.elapsed().as_millis()
    );
    let state = scalar(&mon, 11, &active);
    let query = scalar(
        &mon,
        12,
        &format!("select query from pg_stat_activity where pid = {pid}"),
    );
    eprintln!("pg_stat_activity after the cut: state {state:?}, query {query:?}");
    assert_eq!(state.as_deref(), Some("idle"));
    assert!(!query.unwrap_or_default().contains("generate_series"));
}

#[cfg(feature = "postgres")]
#[test]
#[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
fn pg_live_stream_cut_rolls_back_to_a_savepoint_inside_a_transaction() {
    let Some(url) = dbreak_config::env::var("TEST_PG") else {
        eprintln!("DBREAK_TEST_PG not set; skipped");
        return;
    };
    let h = spawn(info_from(&url, Engine::Postgres));
    // BEGIN typed in the console: the session follows it.
    h.send(Request::Run {
        id: 1,
        sql: "begin".into(),
        params: Vec::new(),
        offset: 0,
        page_size: PAGE,
        mode: RunMode::Stream,
    });
    let tx_open = loop {
        match next(&h) {
            Response::Affected { id: 1, .. } => {}
            Response::Tx { in_tx, .. } => break in_tx,
            other => panic!("{other:?}"),
        }
    };
    assert!(tx_open, "BEGIN must open the transaction");
    // Work done in the transaction before the cut read must survive.
    assert_eq!(
        scalar(&h, 2, "select set_config('dbreak.x9', 'kept', true)").as_deref(),
        Some("kept")
    );
    let sql = "select * from generate_series(1, 10000000)";
    stream(&h, 3, sql, 0);
    let (p, _) = answer(&h, 3);
    assert!(!p.precise);
    // Fetch more still continues it (the savepoint does not get in the way).
    stream(&h, 4, sql, PAGE);
    let (p, _) = answer(&h, 4);
    assert_eq!(firsts(&p)[0], "501");
    // X9 (2): cancelled and rolled back to the savepoint, not drained: the
    // close takes far less than reading ten million rows would.
    let t = Instant::now();
    stream(&h, 5, "select current_setting('dbreak.x9'), 1", 0);
    let (p, seen) = answer(&h, 5);
    let close_ms = t.elapsed().as_millis();
    assert_eq!(
        closed(&seen),
        Some(CursorEnd::CancelledToSavepoint),
        "{seen:?}"
    );
    assert_eq!(
        p.rows.text(0, 0).as_deref(),
        Some("kept"),
        "earlier work kept"
    );
    assert_eq!(
        p.rows.text(0, 1).as_deref(),
        Some("1"),
        "transaction usable"
    );
    eprintln!("PG close inside a transaction in {close_ms} ms");
    assert!(close_ms < 5_000, "close took {close_ms} ms");
    // A short read in the transaction leaves no savepoint behind: ROLLBACK
    // TO it now fails.
    stream(&h, 6, "select 1", 0);
    answer(&h, 6);
    h.send(Request::Run {
        id: 7,
        sql: "rollback to savepoint dbreak_cut".into(),
        params: Vec::new(),
        offset: 0,
        page_size: PAGE,
        mode: RunMode::Console,
    });
    loop {
        match next(&h) {
            Response::Error {
                id: Some(7),
                message,
                ..
            } => {
                assert!(message.contains("dbreak_cut"), "{message}");
                break;
            }
            Response::Affected { id: 7, .. } | Response::Rows { id: 7, .. } => {
                panic!("a savepoint was left behind")
            }
            _ => {}
        }
    }
    // That error aborted the transaction; DBreak rolled it back.
    assert_eq!(scalar(&h, 8, "select 1").as_deref(), Some("1"));
}

/// Review #11: `rollback to savepoint` typed inside a transaction must not
/// get DBreak's cut savepoint (its RELEASE would fail and abort the
/// transaction).
#[cfg(feature = "postgres")]
#[test]
#[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
fn pg_live_user_savepoints_inside_a_transaction_keep_it_usable() {
    let Some(url) = dbreak_config::env::var("TEST_PG") else {
        eprintln!("DBREAK_TEST_PG not set; skipped");
        return;
    };
    let h = spawn(info_from(&url, Engine::Postgres));
    let mut id = 0;
    let mut exec = |sql: &str| {
        id += 1;
        stream(&h, id, sql, 0);
        loop {
            match next(&h) {
                Response::Affected { id: i, .. } | Response::Rows { id: i, .. } if i == id => {
                    break;
                }
                Response::Error { message, .. } => panic!("{sql}: {message}"),
                _ => {}
            }
        }
    };
    exec("begin");
    exec("select set_config('dbreak.review', 'kept', true)");
    exec("savepoint sp1");
    exec("select 1");
    exec("rollback to savepoint sp1");
    exec("release savepoint sp1");
    // The transaction is still usable and holds the earlier work.
    assert_eq!(
        scalar(&h, 100, "select current_setting('dbreak.review')").as_deref(),
        Some("kept")
    );
    exec("rollback");
}

/// Review #36: a grid submit whose row count is wrong, inside the user's
/// transaction, goes back to a savepoint: PostgreSQL's transaction is not
/// aborted and the console work before it stays. Uses a temp table.
#[cfg(feature = "postgres")]
#[test]
#[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
fn pg_live_failed_submit_inside_a_transaction_keeps_it_usable() {
    let Some(url) = dbreak_config::env::var("TEST_PG") else {
        eprintln!("DBREAK_TEST_PG not set; skipped");
        return;
    };
    let h = spawn(info_from(&url, Engine::Postgres));
    let mut id = 0;
    let mut exec = |sql: &str| {
        id += 1;
        stream(&h, id, sql, 0);
        loop {
            match next(&h) {
                Response::Affected { id: i, .. } | Response::Rows { id: i, .. } if i == id => {
                    break;
                }
                Response::Error { message, .. } => panic!("{sql}: {message}"),
                _ => {}
            }
        }
    };
    exec("begin");
    exec("create temp table r36 (id int primary key, v text) on commit drop");
    exec("insert into r36 values (1, 'one'), (2, 'console work')");
    h.send(Request::Submit {
        id: 50,
        statements: vec![
            Dml {
                sql: "update r36 set v = $1 where id = 1".into(),
                preview: "update 1".into(),
                params: vec![Some("changed".into())],
                expected: 1,
            },
            Dml {
                sql: "delete from r36 where id = 99".into(),
                preview: "delete 99".into(),
                params: Vec::new(),
                expected: 1,
            },
        ],
        commit: false,
    });
    let mut in_tx = None;
    let mut failed = false;
    while in_tx.is_none() || !failed {
        match next(&h) {
            Response::Error { message, .. } => {
                assert!(message.contains("transaction goes on"), "{message}");
                failed = true;
            }
            Response::Tx { in_tx: t, .. } => in_tx = Some(t),
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(in_tx, Some(true));
    assert_eq!(
        scalar(&h, 100, "select string_agg(v, ',' order by id) from r36").as_deref(),
        Some("one,console work")
    );
    exec("rollback");
}

#[cfg(feature = "mysql")]
#[test]
#[ignore = "needs DBREAK_TEST_MYSQL (demo/mysql.sh)"]
fn mysql_live_stream_cut_kills_the_query() {
    let Some(url) = dbreak_config::env::var("TEST_MYSQL") else {
        eprintln!("DBREAK_TEST_MYSQL not set; skipped");
        return;
    };
    let mut info = info_from(&url, Engine::Mysql);
    if info.port == 5432 {
        info.port = 3306;
    }
    let h = spawn(info.clone());
    let mon = spawn(info);
    let id = scalar(&h, 1, "select connection_id()").expect("id");
    // 10 M rows from a recursive CTE, streamed as they are made.
    let sql = "with recursive n (i) as (select 1 union all select i + 1 from n where i < 10000000) \
               select i from n";
    let t = Instant::now();
    h.send(Request::Run {
        id: 2,
        sql: "set session cte_max_recursion_depth = 20000000".into(),
        params: Vec::new(),
        offset: 0,
        page_size: PAGE,
        mode: RunMode::Stream,
    });
    loop {
        if let Response::Affected { id: 2, .. } = next(&h) {
            break;
        }
    }
    stream(&h, 3, sql, 0);
    let (p, _) = answer(&h, 3);
    let first_ms = t.elapsed().as_millis();
    assert_eq!(p.rows.len(), PAGE);
    assert!(!p.precise);
    eprintln!("MySQL first {PAGE} rows in {first_ms} ms");
    stream(&h, 4, sql, PAGE);
    let (p, _) = answer(&h, 4);
    assert_eq!(firsts(&p)[0], "501");
    let running = format!(
        "select command from information_schema.processlist where id = {id} and info like 'with recursive%'"
    );
    assert_eq!(scalar(&mon, 10, &running).as_deref(), Some("Query"));
    stream(&h, 5, "select 42", 0);
    let (p, seen) = answer(&h, 5);
    assert_eq!(firsts(&p), ["42"]);
    assert_eq!(closed(&seen), Some(CursorEnd::Cancelled), "{seen:?}");
    assert_eq!(scalar(&mon, 11, &running), None, "the query must be gone");
}

#[cfg(feature = "sqlite")]
#[test]
fn sqlite_stream_cut_steps_on_and_closes() {
    let dir = std::env::temp_dir().join(format!("dbreak-x9-stream-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s.sqlite");
    sqlite::create_file(&path.to_string_lossy()).unwrap();
    let h = spawn(ConnectionInfo {
        engine: Engine::Sqlite,
        path: path.to_string_lossy().into_owned(),
        ..Default::default()
    });
    let sql = "with recursive n(i) as (select 1 union all select i + 1 from n where i < 10000000) \
               select i from n";
    let t = Instant::now();
    stream(&h, 1, sql, 0);
    let (p, _) = answer(&h, 1);
    assert_eq!(p.rows.len(), PAGE);
    assert!(!p.precise);
    assert!(t.elapsed() < Duration::from_secs(10));
    stream(&h, 2, sql, PAGE);
    let (p, _) = answer(&h, 2);
    assert_eq!(firsts(&p)[0], "501");
    // Another statement closes it (nothing more is stepped).
    stream(&h, 3, "select 7", 0);
    let (p, seen) = answer(&h, 3);
    assert_eq!(firsts(&p), ["7"]);
    assert_eq!(closed(&seen), Some(CursorEnd::Closed), "{seen:?}");
    // A short result is read to its end: exact, nothing left open.
    stream(&h, 4, "select 1 union all select 2", 0);
    let (p, _) = answer(&h, 4);
    assert!(p.precise && p.total == 2);
    // Writes are never cut: every row is inserted even if only one page shows.
    h.send(Request::Run {
        id: 5,
        sql: "create table w (i integer)".into(),
        params: Vec::new(),
        offset: 0,
        page_size: PAGE,
        mode: RunMode::Stream,
    });
    while !matches!(next(&h), Response::Affected { id: 5, .. }) {}
    stream(
        &h,
        6,
        "insert into w with recursive n(i) as (select 1 union all select i + 1 from n where i < 2000) \
         select i from n returning i",
        0,
    );
    let (p, seen) = answer(&h, 6);
    assert!(p.precise, "a write is read to the end");
    assert_eq!(p.total, 2000);
    assert_eq!(closed(&seen), None);
    assert_eq!(
        scalar(&h, 7, "select count(*) from w").as_deref(),
        Some("2000")
    );
    thread::sleep(Duration::from_millis(10));
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// X9 (2): an open result nobody reads is closed after the idle timeout;
/// a Fetch more before it continues the same result.
#[cfg(feature = "sqlite")]
#[test]
fn sqlite_open_result_closes_after_idle_timeout() {
    let dir = std::env::temp_dir().join(format!("dbreak-x9-idle-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("i.sqlite");
    sqlite::create_file(&path.to_string_lossy()).unwrap();
    let h = spawn(ConnectionInfo {
        engine: Engine::Sqlite,
        path: path.to_string_lossy().into_owned(),
        ..Default::default()
    });
    h.set_cursor_idle(Some(Duration::from_millis(400)));
    let sql = "with recursive n(i) as (select 1 union all select i + 1 from n where i < 100000) \
               select i from n";
    stream(&h, 1, sql, 0);
    let (p, _) = answer(&h, 1);
    assert!(!p.precise);
    // Within the timeout: still open, Fetch more continues it.
    thread::sleep(Duration::from_millis(100));
    stream(&h, 2, sql, PAGE);
    let (p, seen) = answer(&h, 2);
    assert_eq!(firsts(&p)[0], "501");
    assert_eq!(closed(&seen), None, "{seen:?}");
    // Then nobody reads it: closed by the worker on its own.
    let t = Instant::now();
    let end = match next(&h) {
        Response::CursorIdle { end, idle } => {
            assert_eq!(idle, Duration::from_millis(400));
            end
        }
        other => panic!("{other:?}"),
    };
    assert_eq!(end, CursorEnd::Closed);
    assert!(t.elapsed() < Duration::from_secs(5));
    // Off (takes effect from the next request on): nothing closes it.
    h.set_cursor_idle(None);
    // Fetch more now runs the statement again and skips to the offset.
    stream(&h, 3, sql, 2 * PAGE);
    let (p, seen) = answer(&h, 3);
    assert_eq!(firsts(&p)[0], "1001");
    assert_eq!(closed(&seen), None, "{seen:?}");
    assert!(h.recv_timeout(Duration::from_millis(800)).is_none());
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// X9: an export writes `<file>.partial` and renames it when complete; a
/// cancelled export leaves neither file behind.
#[cfg(feature = "sqlite")]
#[test]
fn sqlite_export_renames_when_complete_and_cleans_up_on_cancel() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let dir = std::env::temp_dir().join(format!("dbreak-x9-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("e.sqlite");
    sqlite::create_file(&db.to_string_lossy()).unwrap();
    let h = spawn(ConnectionInfo {
        engine: Engine::Sqlite,
        path: db.to_string_lossy().into_owned(),
        ..Default::default()
    });
    let sql = "with recursive n(i) as (select 1 union all select i + 1 from n where i < 5000) \
               select i, 'row ' || i as label from n";
    let export = |id: u64, path: &std::path::Path, cancel: Arc<AtomicBool>| {
        h.send(Request::Export {
            id,
            sql: sql.into(),
            format: dbreak_core::export::Format::Csv,
            opts: dbreak_core::export::Options::default(),
            path: path.to_path_buf(),
            fetch: 100,
            cancel,
        });
        loop {
            match next(&h) {
                Response::Exported {
                    id: i,
                    rows,
                    cancelled,
                    ..
                } if i == id => return (rows, cancelled),
                Response::Error { message, .. } => panic!("export: {message}"),
                _ => {}
            }
        }
    };
    let out = dir.join("all.csv");
    let (rows, cancelled) = export(1, &out, Arc::new(AtomicBool::new(false)));
    assert_eq!((rows, cancelled), (5000, false));
    assert!(out.exists(), "renamed into place");
    assert!(!partial_path(&out).exists(), "no .partial left");
    let text = std::fs::read_to_string(&out).unwrap();
    assert_eq!(text.lines().count(), 5001, "header + every row");
    // Cancelled before it starts: nothing is left, not even the partial.
    let gone = dir.join("cancelled.csv");
    let (_, cancelled) = export(2, &gone, Arc::new(AtomicBool::new(true)));
    assert!(cancelled);
    assert!(!gone.exists() && !partial_path(&gone).exists());
    drop(h);
    let _ = std::fs::remove_dir_all(&dir);
}
