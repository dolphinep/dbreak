//! X15 (A1): telling a dropped connection from any other failure, and a
//! [`Driver`] wrapper that notes when a call failed because of one. The
//! worker reconnects and retries on that note (see `docs/CONNECTIONS.md`).

use std::cell::Cell;
use std::rc::Rc;

use super::{
    Canceller, CursorEnd, DatabaseInfo, DbFuture, Dialect, Dml, Driver, ExportJob, Page,
    RoutineInfo, RunMode, RunOutcome, TableInfo,
};
use crate::DriverError;

/// Did `e` happen because the connection to the server is gone (socket
/// closed or reset, broken pipe, the server ended the session, the SSH
/// tunnel dropped)? `false` for everything the server answered as a
/// statement error (syntax, constraint, permission …) and for the
/// in-process engines, which have no connection to lose.
pub fn connection_lost(e: &DriverError) -> bool {
    match e {
        #[cfg(feature = "postgres")]
        DriverError::Postgres(pg) => {
            if pg.is_closed() {
                // The client's connection task has ended.
                return true;
            }
            if let Some(db) = pg.as_db_error() {
                let code = db.code().code();
                // Class 08 = connection exception; 57P01 / 57P02 / 57P03 =
                // the server ended the session (pg_terminate_backend,
                // shutdown, crash, not accepting connections).
                return code.starts_with("08") || matches!(code, "57P01" | "57P02" | "57P03");
            }
            source_io_lost(pg)
        }
        #[cfg(feature = "mysql")]
        DriverError::Mysql(m) => match m {
            mysql_async::Error::Io(mysql_async::IoError::Io(io)) => io_lost(io),
            // A TLS stream that failed is a dead stream.
            mysql_async::Error::Io(mysql_async::IoError::Tls(_)) => true,
            mysql_async::Error::Driver(mysql_async::DriverError::ConnectionClosed) => true,
            // 2006 server has gone away, 2013 lost connection during query
            // (client codes some servers and proxies send back), 1053 server
            // shutdown, 1927 connection killed.
            mysql_async::Error::Server(s) => matches!(s.code, 2006 | 2013 | 1053 | 1927),
            _ => false,
        },
        #[cfg(feature = "ssh")]
        DriverError::Ssh(s) => match s {
            russh::Error::IO(io) => io_lost(io),
            russh::Error::Disconnect
            | russh::Error::HUP
            | russh::Error::SendError
            | russh::Error::ConnectionTimeout
            | russh::Error::KeepaliveTimeout
            | russh::Error::InactivityTimeout => true,
            _ => false,
        },
        DriverError::Io(io) => io_lost(io),
        _ => false,
    }
}

/// An I/O error that means the socket is unusable.
fn io_lost(e: &std::io::Error) -> bool {
    use std::io::ErrorKind as K;
    matches!(
        e.kind(),
        K::ConnectionReset
            | K::ConnectionAborted
            | K::BrokenPipe
            | K::UnexpectedEof
            | K::NotConnected
    )
}

/// An I/O error anywhere in the source chain of `e` that means the socket
/// is unusable (tokio-postgres wraps the socket's error).
#[cfg(feature = "postgres")]
fn source_io_lost(e: &(dyn std::error::Error + 'static)) -> bool {
    let mut cur = e.source();
    while let Some(s) = cur {
        if let Some(io) = s.downcast_ref::<std::io::Error>() {
            return io_lost(io);
        }
        cur = s.source();
    }
    false
}

/// Set when a call through a [`Watched`] driver failed with
/// [`connection_lost`]; the worker clears it before each request.
pub(super) type LostFlag = Rc<Cell<bool>>;

/// The session's driver behind a note-taker: every failing call that
/// [`connection_lost`] recognises sets the flag. Engines stay unaware.
pub(super) struct Watched {
    pub inner: Box<dyn Driver>,
    pub lost: LostFlag,
}

fn watch<'a, T: 'a>(lost: LostFlag, f: DbFuture<'a, T>) -> DbFuture<'a, T> {
    Box::pin(async move {
        let r = f.await;
        if let Err(e) = &r
            && connection_lost(e)
        {
            lost.set(true);
        }
        r
    })
}

impl Driver for Watched {
    fn dialect(&self) -> &'static dyn Dialect {
        self.inner.dialect()
    }
    fn load_schema(&mut self) -> DbFuture<'_, Vec<TableInfo>> {
        watch(self.lost.clone(), self.inner.load_schema())
    }
    fn run<'a>(
        &'a mut self,
        sql: &'a str,
        params: &'a [Option<String>],
        offset: usize,
        page_size: usize,
        mode: RunMode,
    ) -> DbFuture<'a, RunOutcome> {
        watch(
            self.lost.clone(),
            self.inner.run(sql, params, offset, page_size, mode),
        )
    }
    fn batch<'a>(&'a mut self, sql: &'a str) -> DbFuture<'a, ()> {
        watch(self.lost.clone(), self.inner.batch(sql))
    }
    fn execute_dml<'a>(&'a mut self, dml: &'a Dml) -> DbFuture<'a, u64> {
        watch(self.lost.clone(), self.inner.execute_dml(dml))
    }
    fn set_read_only(&mut self, on: bool) -> DbFuture<'_, ()> {
        watch(self.lost.clone(), self.inner.set_read_only(on))
    }
    fn export<'a>(
        &'a mut self,
        job: ExportJob,
        in_tx: bool,
        progress: &'a dyn Fn(usize),
    ) -> DbFuture<'a, (usize, bool)> {
        watch(self.lost.clone(), self.inner.export(job, in_tx, progress))
    }
    fn canceller(&self) -> Option<Canceller> {
        self.inner.canceller()
    }
    fn copy_in<'a>(
        &'a mut self,
        sql: &'a str,
        chunks: Vec<(Vec<u8>, usize)>,
        progress: &'a dyn Fn(usize),
        cancel: &'a std::sync::atomic::AtomicBool,
    ) -> Option<DbFuture<'a, (u64, bool)>> {
        let lost = self.lost.clone();
        self.inner
            .copy_in(sql, chunks, progress, cancel)
            .map(|f| watch(lost, f))
    }
    fn load_routines(&mut self) -> DbFuture<'_, Vec<RoutineInfo>> {
        watch(self.lost.clone(), self.inner.load_routines())
    }
    fn list_databases(&mut self) -> DbFuture<'_, Vec<DatabaseInfo>> {
        watch(self.lost.clone(), self.inner.list_databases())
    }
    fn current_database(&self) -> Option<String> {
        self.inner.current_database()
    }
    fn fetch_more(&mut self, offset: usize, page_size: usize) -> DbFuture<'_, Page> {
        watch(self.lost.clone(), self.inner.fetch_more(offset, page_size))
    }
    fn close_cursor(&mut self, in_tx: bool) -> DbFuture<'_, CursorEnd> {
        watch(self.lost.clone(), self.inner.close_cursor(in_tx))
    }
    fn has_cursor(&self) -> bool {
        self.inner.has_cursor()
    }
    fn cut_savepoint(&mut self) -> DbFuture<'_, bool> {
        watch(self.lost.clone(), self.inner.cut_savepoint())
    }
    fn release_cut_savepoint(&mut self, ok: bool) -> DbFuture<'_, ()> {
        watch(self.lost.clone(), self.inner.release_cut_savepoint(ok))
    }
    fn in_transaction(&mut self) -> DbFuture<'_, Option<bool>> {
        watch(self.lost.clone(), self.inner.in_transaction())
    }
    fn is_closed(&self) -> bool {
        self.inner.is_closed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Error as IoErr, ErrorKind};

    #[test]
    fn io_errors_that_end_a_socket_are_lost_others_are_not() {
        for k in [
            ErrorKind::ConnectionReset,
            ErrorKind::ConnectionAborted,
            ErrorKind::BrokenPipe,
            ErrorKind::UnexpectedEof,
            ErrorKind::NotConnected,
        ] {
            assert!(
                connection_lost(&DriverError::Io(IoErr::new(k, "x"))),
                "{k:?}"
            );
        }
        for k in [
            ErrorKind::NotFound,
            ErrorKind::PermissionDenied,
            ErrorKind::InvalidData,
        ] {
            assert!(
                !connection_lost(&DriverError::Io(IoErr::new(k, "x"))),
                "{k:?}"
            );
        }
        assert!(!connection_lost(&DriverError::msg("syntax error")));
    }

    #[cfg(feature = "mysql")]
    #[test]
    fn mysql_disconnects_are_lost_statement_errors_are_not() {
        use mysql_async::{DriverError as Md, Error as Me, IoError, ServerError};
        let lost = |e: Me| connection_lost(&DriverError::Mysql(e));
        assert!(lost(Me::Io(IoError::Io(IoErr::new(
            ErrorKind::UnexpectedEof,
            "connection closed"
        )))));
        assert!(lost(Me::Io(IoError::Io(IoErr::new(
            ErrorKind::BrokenPipe,
            "x"
        )))));
        assert!(lost(Me::Driver(Md::ConnectionClosed)));
        let server = |code: u16| {
            Me::Server(ServerError {
                code,
                message: "x".into(),
                state: "HY000".into(),
            })
        };
        for code in [2006, 2013, 1053, 1927] {
            assert!(lost(server(code)), "{code}");
        }
        // 1064 syntax error, 1062 duplicate key, 1205 lock wait timeout.
        for code in [1064, 1062, 1205] {
            assert!(!lost(server(code)), "{code}");
        }
        assert!(!lost(Me::Driver(Md::MixedParams)));
    }

    #[cfg(feature = "sqlite")]
    #[test]
    fn sqlite_errors_are_never_lost() {
        assert!(!connection_lost(&DriverError::Sqlite(
            rusqlite::Error::QueryReturnedNoRows
        )));
        assert!(!connection_lost(&DriverError::Sqlite(
            rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
                None
            )
        )));
    }

    #[cfg(feature = "ssh")]
    #[test]
    fn a_dropped_ssh_tunnel_is_lost() {
        let lost = |e: russh::Error| connection_lost(&DriverError::Ssh(e));
        assert!(lost(russh::Error::Disconnect));
        assert!(lost(russh::Error::HUP));
        assert!(lost(russh::Error::SendError));
        assert!(lost(russh::Error::KeepaliveTimeout));
        assert!(lost(russh::Error::IO(IoErr::new(
            ErrorKind::ConnectionReset,
            "x"
        ))));
        assert!(!lost(russh::Error::NotAuthenticated));
        assert!(!lost(russh::Error::IO(IoErr::new(
            ErrorKind::NotFound,
            "x"
        ))));
    }

    /// PostgreSQL errors cannot be built by hand: a fake server that speaks
    /// just enough of the wire protocol makes real ones.
    #[cfg(feature = "postgres")]
    #[test]
    fn postgres_terminated_and_closed_sessions_are_lost_statement_errors_are_not() {
        use super::super::fakepg::{Reply, serve};
        let rt = crate::runtime();
        rt.block_on(async {
            // One session: a syntax error, then the server ends the session.
            let port = serve(vec![vec![Reply::SyntaxError, Reply::Terminate]]).await;
            let mut config = tokio_postgres::Config::new();
            config
                .host("127.0.0.1")
                .port(port)
                .user("t")
                .dbname("t")
                .ssl_mode(tokio_postgres::config::SslMode::Disable);
            let (client, conn) = config.connect(tokio_postgres::NoTls).await.expect("login");
            let task = tokio::spawn(conn);
            let syntax = client.simple_query("selec 1").await.expect_err("42601");
            assert!(syntax.as_db_error().is_some());
            assert!(!connection_lost(&DriverError::Postgres(syntax)));
            let ended = client.simple_query("select 1").await.expect_err("57P01");
            assert!(!ended.is_closed(), "the first error is the server's own");
            assert!(connection_lost(&DriverError::Postgres(ended)));
            let _ = task.await;
            let closed = client.simple_query("select 1").await.expect_err("closed");
            assert!(closed.is_closed());
            assert!(connection_lost(&DriverError::Postgres(closed)));
            assert!(client.is_closed());
        });
    }

    /// Worker-level: the X15 (A1) rules against the fake server.
    #[cfg(feature = "postgres")]
    mod worker {
        use super::super::super::fakepg::{Reply, Seen, serve_seen};
        use super::super::super::{
            ConnectionInfo, DbHandle, Engine, LOST_COMMIT_UNKNOWN, LOST_IN_TX, LOST_NOT_RETRIED,
            Request, Response, RunMode, STATE_LOST_NOT_RUN,
        };
        use crate::workspace::SslMode;
        use std::sync::Arc;
        use std::sync::atomic::Ordering;
        use std::time::Duration;

        fn start(scripts: Vec<Vec<Reply>>) -> (DbHandle, Arc<Seen>) {
            let (port, seen) = crate::runtime().block_on(serve_seen(scripts));
            let h = DbHandle::spawn(|| {});
            h.send(Request::Connect(ConnectionInfo {
                engine: Engine::Postgres,
                host: "127.0.0.1".into(),
                port,
                user: "t".into(),
                database: "t".into(),
                ssl: SslMode::Disable,
                ..ConnectionInfo::default()
            }));
            match next(&h) {
                Response::Connected(_) => {}
                other => panic!("connect: {other:?}"),
            }
            (h, seen)
        }

        fn next(h: &DbHandle) -> Response {
            h.recv_timeout(Duration::from_secs(10))
                .expect("a response within 10 s")
        }

        fn run(h: &DbHandle, id: u64, sql: &str) {
            h.send(Request::Run {
                id,
                sql: sql.into(),
                params: Vec::new(),
                offset: 0,
                page_size: 100,
                mode: RunMode::Console,
            });
        }

        /// Responses up to and including the answer to request `id`.
        fn until(h: &DbHandle, id: u64) -> Vec<Response> {
            let mut out = Vec::new();
            loop {
                let r = next(h);
                let done = matches!(
                    &r,
                    Response::Rows { id: i, .. } | Response::Affected { id: i, .. } if *i == id
                ) || matches!(&r, Response::Error { id: Some(i), .. } if *i == id);
                out.push(r);
                if done {
                    return out;
                }
            }
        }

        fn reconnects(rs: &[Response]) -> usize {
            rs.iter()
                .filter(|r| {
                    matches!(
                        r,
                        Response::Reconnected {
                            after_idle: false,
                            ..
                        }
                    )
                })
                .count()
        }

        #[test]
        fn a_read_on_a_terminated_session_reconnects_and_runs_once_more() {
            let (h, seen) = start(vec![vec![Reply::Terminate], vec![Reply::Rows(vec!["7"])]]);
            run(&h, 1, "select 7");
            let rs = until(&h, 1);
            assert_eq!(reconnects(&rs), 1, "{rs:?}");
            match rs.last() {
                Some(Response::Rows { page, .. }) => {
                    assert_eq!(page.rows.text(0, 0).as_deref(), Some("7"));
                }
                other => panic!("{other:?}"),
            }
            assert_eq!(seen.sessions.load(Ordering::SeqCst), 2);
        }

        #[test]
        fn a_write_the_connection_broke_under_is_not_run_again() {
            let (h, seen) = start(vec![vec![Reply::Terminate], vec![]]);
            run(&h, 1, "insert into t values (1)");
            let rs = until(&h, 1);
            assert_eq!(reconnects(&rs), 1, "{rs:?}");
            match rs.last() {
                Some(Response::Error { message, .. }) => {
                    assert!(message.contains(LOST_NOT_RETRIED), "{message}");
                }
                other => panic!("{other:?}"),
            }
            assert!(
                seen.queries.lock().expect("lock").is_empty(),
                "the insert never reached a server"
            );
        }

        #[test]
        fn a_session_the_server_already_ended_reconnects_before_the_next_write() {
            let (h, seen) = start(vec![
                vec![Reply::Rows(vec!["1"]), Reply::TerminateNow],
                vec![Reply::Done("INSERT 0 1")],
            ]);
            run(&h, 1, "select 1");
            assert!(matches!(until(&h, 1).last(), Some(Response::Rows { .. })));
            // Let the client see the server's goodbye.
            std::thread::sleep(Duration::from_millis(300));
            run(&h, 2, "insert into t values (1)");
            let rs = until(&h, 2);
            assert_eq!(reconnects(&rs), 1, "{rs:?}");
            assert!(
                matches!(rs.last(), Some(Response::Affected { count: 1, .. })),
                "{rs:?}"
            );
            let q = seen.queries.lock().expect("lock").clone();
            assert_eq!(q, ["select 1", "insert into t values (1)"]);
        }

        #[test]
        fn a_connection_lost_in_a_transaction_is_not_retried_and_disconnects() {
            let (h, seen) = start(vec![vec![Reply::Done("BEGIN"), Reply::Terminate]]);
            run(&h, 1, "begin");
            let rs = until(&h, 1);
            assert!(
                matches!(rs.last(), Some(Response::Affected { .. })),
                "{rs:?}"
            );
            // The Tx note follows the answer.
            assert!(matches!(next(&h), Response::Tx { in_tx: true, .. }));
            run(&h, 2, "select 1");
            let rs = until(&h, 2);
            assert_eq!(reconnects(&rs), 0, "{rs:?}");
            match rs.last() {
                Some(Response::Error { message, .. }) => {
                    assert!(message.contains(LOST_IN_TX), "{message}");
                }
                other => panic!("{other:?}"),
            }
            match next(&h) {
                Response::Tx { in_tx: false, note } => assert_eq!(note, LOST_IN_TX),
                other => panic!("{other:?}"),
            }
            assert!(matches!(next(&h), Response::Disconnected));
            // Nothing opens the session again by itself.
            run(&h, 3, "select 1");
            match until(&h, 3).last() {
                Some(Response::Error { message, .. }) => assert_eq!(message, "not connected"),
                other => panic!("{other:?}"),
            }
            assert_eq!(seen.sessions.load(Ordering::SeqCst), 1);
        }

        /// Review H4: the server ended a session that ran `SET search_path`;
        /// the next write must not run on the new one, where the same name
        /// is another schema's table. Running it again afterwards works.
        #[test]
        fn a_write_is_not_sent_when_the_session_state_was_lost() {
            let (h, seen) = start(vec![
                vec![Reply::Done("SET"), Reply::TerminateNow],
                vec![Reply::Done("DELETE 1")],
            ]);
            run(&h, 1, "set search_path = staging");
            until(&h, 1);
            std::thread::sleep(Duration::from_millis(300));
            run(&h, 2, "delete from t where id = 1");
            let rs = until(&h, 2);
            match rs.last() {
                Some(Response::Error { message, .. }) => {
                    assert!(message.contains(STATE_LOST_NOT_RUN), "{message}");
                }
                other => panic!("{other:?}"),
            }
            assert_eq!(reconnects(&rs), 1, "{rs:?}");
            let sent = || seen.queries.lock().expect("lock").clone();
            assert_eq!(sent(), ["set search_path = staging"]);
            run(&h, 3, "delete from t where id = 1");
            assert!(matches!(
                until(&h, 3).last(),
                Some(Response::Affected { count: 1, .. })
            ));
            assert_eq!(sent().len(), 2);
        }

        /// X15 review R1: a `SET` is gone after a reconnect; the worker says
        /// so, and (review H4) does not run the read either.
        #[test]
        fn a_reconnect_after_set_reports_the_lost_session_state() {
            let (h, seen) = start(vec![
                vec![Reply::Done("SET"), Reply::Terminate],
                vec![Reply::Rows(vec!["7"])],
            ]);
            run(&h, 1, "set search_path = shop");
            assert!(
                matches!(until(&h, 1).last(), Some(Response::Affected { .. })),
                "the SET ran"
            );
            run(&h, 2, "select 7");
            let rs = until(&h, 2);
            let lost: Vec<bool> = rs
                .iter()
                .filter_map(|r| match r {
                    Response::Reconnected { state_lost, .. } => Some(*state_lost),
                    _ => None,
                })
                .collect();
            assert_eq!(lost, [true], "{rs:?}");
            match rs.last() {
                Some(Response::Error { message, .. }) => {
                    assert!(message.contains(STATE_LOST_NOT_RUN), "{message}");
                }
                other => panic!("{other:?}"),
            }
            run(&h, 3, "select 7");
            assert!(matches!(until(&h, 3).last(), Some(Response::Rows { .. })));
            assert_eq!(seen.sessions.load(Ordering::SeqCst), 2);
            // The new session has no state of its own yet: the next loss
            // reports nothing lost.
        }

        /// X15 review R1: a plain session reconnects without the warning.
        #[test]
        fn a_reconnect_without_session_state_loses_nothing() {
            let (h, _seen) = start(vec![vec![Reply::Terminate], vec![Reply::Rows(vec!["7"])]]);
            run(&h, 1, "select 7");
            let rs = until(&h, 1);
            assert!(
                rs.iter().any(|r| matches!(
                    r,
                    Response::Reconnected {
                        state_lost: false,
                        ..
                    }
                )),
                "{rs:?}"
            );
        }

        /// X15 review R1: a session that ran `SET` is never idle-closed.
        #[test]
        fn a_session_with_session_state_is_never_idle_closed() {
            let (h, seen) = start(vec![vec![Reply::Done("SET")]]);
            h.set_idle_close(Some(Duration::from_millis(100)));
            run(&h, 1, "set role reporting");
            until(&h, 1);
            // Longer than the worker's 2 s timer poll.
            assert!(
                h.recv_timeout(Duration::from_millis(2600)).is_none(),
                "closed although SET state would be lost"
            );
            assert_eq!(h.info().link, crate::Link::Open);
            assert_eq!(seen.sessions.load(Ordering::SeqCst), 1);
        }

        /// X15 review R2: lost under a typed COMMIT: the outcome is unknown.
        #[test]
        fn a_connection_lost_under_a_typed_commit_says_the_outcome_is_unknown() {
            let (h, _seen) = start(vec![vec![Reply::Done("BEGIN"), Reply::Terminate]]);
            run(&h, 1, "begin");
            until(&h, 1);
            assert!(matches!(next(&h), Response::Tx { in_tx: true, .. }));
            run(&h, 2, "commit");
            let rs = until(&h, 2);
            match rs.last() {
                Some(Response::Error { message, .. }) => {
                    assert!(message.contains(LOST_COMMIT_UNKNOWN), "{message}");
                    assert!(!message.contains(LOST_IN_TX), "{message}");
                }
                other => panic!("{other:?}"),
            }
            match next(&h) {
                Response::Tx { in_tx: false, note } => assert_eq!(note, LOST_COMMIT_UNKNOWN),
                other => panic!("{other:?}"),
            }
            assert!(matches!(next(&h), Response::Disconnected));
        }

        /// X15 review R2: the same for the toolbar's Commit.
        #[test]
        fn a_connection_lost_under_the_commit_button_says_the_outcome_is_unknown() {
            let (h, _seen) = start(vec![vec![Reply::Done("BEGIN"), Reply::Terminate]]);
            run(&h, 1, "begin");
            until(&h, 1);
            assert!(matches!(next(&h), Response::Tx { in_tx: true, .. }));
            h.send(Request::Commit);
            match next(&h) {
                Response::Error {
                    id: None, message, ..
                } => {
                    assert!(message.contains(LOST_COMMIT_UNKNOWN), "{message}");
                }
                other => panic!("{other:?}"),
            }
            match next(&h) {
                Response::Tx { in_tx: false, note } => assert_eq!(note, LOST_COMMIT_UNKNOWN),
                other => panic!("{other:?}"),
            }
            assert!(matches!(next(&h), Response::Disconnected));
        }

        /// X15 review R3: a read that calls a function with side effects is
        /// not run a second time.
        #[test]
        fn a_read_calling_nextval_is_not_run_again() {
            let (h, seen) = start(vec![vec![Reply::Terminate], vec![]]);
            run(&h, 1, "select nextval('menu_id_seq')");
            let rs = until(&h, 1);
            assert_eq!(reconnects(&rs), 1, "{rs:?}");
            match rs.last() {
                Some(Response::Error { message, .. }) => {
                    assert!(message.contains(LOST_NOT_RETRIED), "{message}");
                }
                other => panic!("{other:?}"),
            }
            assert!(seen.queries.lock().expect("lock").is_empty());
        }
    }

    /// X15 review R3: which requests the worker runs again after a reconnect.
    #[test]
    fn retry_copy_follows_retry_safe() {
        use super::super::{Request, RunMode, retry_copy};
        let d = super::super::dialect(crate::Engine::Postgres);
        let run = |sql: &str| Request::Run {
            id: 1,
            sql: sql.into(),
            params: Vec::new(),
            offset: 0,
            page_size: 10,
            mode: RunMode::Console,
        };
        for (sql, again) in [
            ("select * from menu", true),
            ("select count(*) from menu", true),
            ("select nextval('s')", false),
            ("set search_path = x", false),
            ("notify jobs", false),
            ("begin", false),
            ("commit", false),
            ("fetch 10 from c", false),
            ("update menu set x = 1", false),
        ] {
            assert_eq!(retry_copy(&run(sql), d).is_some(), again, "{sql}");
        }
        assert!(retry_copy(&Request::LoadSchema, d).is_some());
        assert!(retry_copy(&Request::ListDatabases, d).is_some());
        assert!(retry_copy(&Request::Commit, d).is_none());
    }
}
