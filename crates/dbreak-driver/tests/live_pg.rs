//! Live PostgreSQL tests through the worker (X7: moved out of
//! `src/driver/postgres.rs`). All `#[ignore]`d: they need the demo database
//! (`demo/up.sh`) and `DBREAK_TEST_PG` (and `DBREAK_TEST_SSH*` for the tunnel).
#![cfg(feature = "postgres")]

use std::thread;

use std::time::Instant;

use dbreak_config::workspace::{SshTunnel, SslMode};
use dbreak_driver::postgres::PG;
use dbreak_driver::*;

/// The worker against the demo PostgreSQL: `demo/up.sh`, then
/// `DBREAK_TEST_PG=postgres://breakfast:breakfast@127.0.0.1:55439/breakfast
/// cargo test pg_live -- --ignored`. Read-only: touches no rows.
/// W2c: COPY FROM STDIN through the worker against the demo database.
/// Writes: creates and drops `public.w2c_live_import` (nothing else).
#[test]
#[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
fn pg_live_import_uses_copy() {
    use dbreak_core::import::{CsvOptions, Guess, Job, Target, create_table_sql};
    let Some(url) = dbreak_config::env::live_var("TEST_PG") else {
        return;
    };
    let u = dbreak_config::workspace::parse_url(&url).expect("DBREAK_TEST_PG");
    let info = ConnectionInfo {
        host: u.host.unwrap_or_else(|| "127.0.0.1".into()),
        port: u.port.unwrap_or(5432),
        user: u.user.unwrap_or_default(),
        password: u.password.unwrap_or_default(),
        database: u.database.unwrap_or_default(),
        ssl: SslMode::Disable,
        ..Default::default()
    };
    let h = DbHandle::spawn(|| {});
    let wait = |h: &DbHandle| {
        for _ in 0..3000 {
            if let Some(r) = h.try_recv() {
                return r;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("no response")
    };
    h.send(Request::Connect(info));
    assert!(matches!(wait(&h), Response::Connected(_)));
    let dir = std::env::temp_dir().join(format!("dbreak-pg-import-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let csv = dir.join("x.csv");
    let mut text = String::from("id,name,spicy,price\n");
    for i in 1..=12_000 {
        text.push_str(&format!("{i},\"เมนู, {i}\",{},{}.5\n", i % 2 == 0, i));
    }
    text.push_str("12001,\\N,,\n");
    std::fs::write(&csv, text).unwrap();
    let t = |i, n: &str, ty: &str, guess| Target {
        file_col: i,
        name: n.into(),
        type_name: ty.into(),
        guess,
        nullable: true,
    };
    let columns = vec![
        t(0, "id", "integer", Guess::Int),
        t(1, "name", "text", Guess::Text),
        t(2, "spicy", "boolean", Guess::Bool),
        t(3, "price", "numeric", Guess::Float),
    ];
    let table = "public.w2c_live_import";
    let job = Job {
        path: csv,
        csv: CsvOptions::default(),
        engine: Engine::Postgres,
        table: table.into(),
        prelude: vec![
            format!("drop table if exists {table}"),
            create_table_sql(&PG, table, &columns),
        ],
        columns,
        copy: true,
        batch_rows: 500,
    };
    let started = Instant::now();
    h.send(Request::Import {
        id: 1,
        job,
        cancel: Default::default(),
    });
    loop {
        match wait(&h) {
            Response::ImportProgress { .. } => {}
            Response::Imported {
                rows,
                error,
                method,
                ..
            } => {
                assert_eq!((rows, error, method), (12_001, None, "COPY"));
                break;
            }
            other => panic!("{other:?}"),
        }
    }
    eprintln!("COPY 12001 rows in {} ms", started.elapsed().as_millis());
    h.send(Request::Run {
        id: 2,
        sql: format!(
            "select count(*), count(*) filter (where spicy), sum(price), \
             (select name from {table} where id = 12001) from {table}"
        ),
        params: Vec::new(),
        offset: 0,
        page_size: 10,
        mode: RunMode::Console,
    });
    match wait(&h) {
        Response::Rows { page, .. } => assert_eq!(
            page.rows.row_vec(0),
            vec![
                Some("12001".into()),
                Some("6000".into()),
                Some("72012000.0".into()),
                Some("\\N".into())
            ]
        ),
        other => panic!("{other:?}"),
    }
    h.send(Request::Run {
        id: 3,
        sql: format!("drop table {table}"),
        params: Vec::new(),
        offset: 0,
        page_size: 10,
        mode: RunMode::Console,
    });
    let _ = wait(&h);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
fn pg_live_import_refuses_a_value_longer_than_the_column() {
    use dbreak_core::import::{CsvOptions, Guess, Job, Target, create_table_sql};
    let Some(url) = dbreak_config::env::live_var("TEST_PG") else {
        return;
    };
    let u = dbreak_config::workspace::parse_url(&url).expect("DBREAK_TEST_PG");
    let h = DbHandle::spawn(|| {});
    let wait = || {
        for _ in 0..3000 {
            if let Some(r) = h.try_recv() {
                return r;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("no response")
    };
    h.send(Request::Connect(ConnectionInfo {
        host: u.host.unwrap_or_else(|| "127.0.0.1".into()),
        port: u.port.unwrap_or(5432),
        user: u.user.unwrap_or_default(),
        password: u.password.unwrap_or_default(),
        database: u.database.unwrap_or_default(),
        ssl: u.ssl.unwrap_or_default(),
        ..Default::default()
    }));
    assert!(matches!(wait(), Response::Connected(_)));
    let dir = std::env::temp_dir().join(format!("dbreak-pg-import-len-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let csv = dir.join("x.csv");
    std::fs::write(&csv, "code\nabcdefgh\n").unwrap();
    let columns = vec![Target {
        file_col: 0,
        name: "code".into(),
        type_name: "varchar(5)".into(),
        guess: Guess::Text,
        nullable: true,
    }];
    // The CREATE is in the import's transaction: nothing stays behind.
    let table = "public.r5_live_import_len";
    h.send(Request::Import {
        id: 1,
        job: Job {
            path: csv,
            csv: CsvOptions::default(),
            engine: Engine::Postgres,
            table: table.into(),
            prelude: vec![create_table_sql(&PG, table, &columns)],
            columns,
            copy: false,
            batch_rows: 500,
        },
        cancel: Default::default(),
    });
    let error = loop {
        match wait() {
            Response::ImportProgress { .. } => {}
            Response::Imported { error, .. } => break error,
            other => panic!("{other:?}"),
        }
    };
    let _ = std::fs::remove_dir_all(&dir);
    let error = error.expect("the value is too long").to_string();
    assert!(error.contains("too long"), "{error}");
}

#[test]
#[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
fn pg_live_paging_plan_and_read_only() {
    let Some(url) = dbreak_config::env::live_var("TEST_PG") else {
        return;
    };
    let u = dbreak_config::workspace::parse_url(&url).expect("DBREAK_TEST_PG");
    let info = ConnectionInfo {
        host: u.host.unwrap_or_else(|| "127.0.0.1".into()),
        port: u.port.unwrap_or(5432),
        user: u.user.unwrap_or_default(),
        password: u.password.unwrap_or_default(),
        database: u.database.unwrap_or_default(),
        ssl: SslMode::Disable,
        read_only: true,
        ..Default::default()
    };
    let h = DbHandle::spawn(|| {});
    let wait = |h: &DbHandle| {
        for _ in 0..1000 {
            if let Some(r) = h.try_recv() {
                return r;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("no response")
    };
    h.send(Request::Connect(info));
    assert!(matches!(wait(&h), Response::Connected(_)));
    let d = PG.paging(0, 501);
    h.send(Request::Run {
        id: 1,
        sql: format!("select m.* from menu m order by id{d}"),
        params: Vec::new(),
        offset: 0,
        page_size: 500,
        mode: RunMode::Table,
    });
    match wait(&h) {
        Response::Rows { page, .. } => {
            assert_eq!(
                (page.rows.len(), page.total, page.precise),
                (500, 501, false)
            )
        }
        other => panic!("{other:?}"),
    }
    h.send(Request::Run {
        id: 2,
        sql: PG
            .explain("select * from menu where id = 1", false)
            .unwrap(),
        params: Vec::new(),
        offset: 0,
        page_size: 500,
        mode: RunMode::Console,
    });
    match wait(&h) {
        Response::Rows { page, .. } => assert!(dbreak_core::plan::from_page(&page).is_some()),
        other => panic!("{other:?}"),
    }
    h.send(Request::Run {
        id: 3,
        sql: "update menu set price = price where id = -1".into(),
        params: Vec::new(),
        offset: 0,
        page_size: 500,
        mode: RunMode::Console,
    });
    match wait(&h) {
        Response::Error { message, .. } => assert!(message.contains("25006"), "{message}"),
        other => panic!("{other:?}"),
    }
}

/// Manual check of the SSH tunnel against a real server (needs a network,
/// so it is ignored by default). `DBREAK_TEST_SSH=user@host:port`,
/// `DBREAK_TEST_SSH_KEY=<key file>` (empty: ssh-agent), the `PG*`
/// variables describe the database as seen from the SSH server, and
/// `DBREAK_KNOWN_HOSTS` may point at a known_hosts file. Run with
/// `cargo test ssh_tunnel_live -- --ignored`.
/// X12: a server source (no database) logs in to the maintenance database
/// (`postgres` first), lists the databases a session may open (no
/// templates) and names the current one; Test connection reports both.
/// `cargo test -p dbreak-driver --test live_pg pg_live_server -- --ignored`.
/// Read-only.
#[test]
#[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
fn pg_live_server_source_lists_databases() {
    let Some(url) = dbreak_config::env::live_var("TEST_PG") else {
        return;
    };
    let u = dbreak_config::workspace::parse_url(&url).expect("DBREAK_TEST_PG");
    let own = u.database.clone().unwrap_or_default();
    let info = ConnectionInfo {
        host: u.host.unwrap_or_else(|| "127.0.0.1".into()),
        port: u.port.unwrap_or(5432),
        user: u.user.unwrap_or_default(),
        password: u.password.unwrap_or_default(),
        database: String::new(),
        ssl: SslMode::Disable,
        read_only: true,
        ..Default::default()
    };
    assert!(info.server_level());
    let h = DbHandle::spawn(|| {});
    let wait = |h: &DbHandle| {
        for _ in 0..1000 {
            if let Some(r) = h.try_recv() {
                return r;
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("no response");
    };
    h.send(Request::Connect(info.clone()));
    match wait(&h) {
        Response::Connected(label) => {
            assert!(label.ends_with("(via postgres)"), "{label}");
            eprintln!("connected: {label}");
        }
        other => panic!("connect: {other:?}"),
    }
    h.send(Request::ListDatabases);
    let dbs = match wait(&h) {
        Response::Databases(Ok(d)) => d,
        other => panic!("list: {other:?}"),
    };
    let names: Vec<&str> = dbs.iter().map(|d| d.name.as_str()).collect();
    assert!(names.contains(&own.as_str()), "{names:?}");
    assert!(names.contains(&"postgres"), "{names:?}");
    assert!(!names.contains(&"template0") && !names.contains(&"template1"));
    let current: Vec<&str> = dbs
        .iter()
        .filter(|d| d.is_current)
        .map(|d| d.name.as_str())
        .collect();
    assert_eq!(current, ["postgres"]);
    assert!(dbs.iter().all(|d| d.owner.is_some()), "{dbs:?}");
    let t = test_connection(&info).expect("test connection");
    let server = t.server.expect("server test");
    assert_eq!(server.via.as_deref(), Some("postgres"));
    assert_eq!(server.databases, dbs.len());
    let report = test_connection_stages(&info);
    assert!(report.ok(), "{report:?}");
    let auth = report
        .stages
        .iter()
        .find(|s| s.name == "auth")
        .expect("auth");
    let text = auth.result.as_ref().expect("auth ok");
    assert!(text.contains("(via postgres)"), "{text}");
    // X12 C: the editor's Browse… lists the same, whatever database the
    // form holds (it is ignored).
    let mut form = info.clone();
    form.database = "no_such_db_x12".into();
    let browsed = list_server_databases(&form).expect("browse");
    let browsed: Vec<&str> = browsed.iter().map(|d| d.name.as_str()).collect();
    assert_eq!(browsed, names);
    eprintln!("pg server source: {names:?} · {text}");
}

#[test]
#[ignore]
fn ssh_tunnel_live() {
    let Some(target) = dbreak_config::env::live_var("TEST_SSH") else {
        return;
    };
    let (user, hostport) = target.split_once('@').expect("user@host:port");
    let (host, port) = hostport.rsplit_once(':').unwrap_or((hostport, "22"));
    let mut info = ConnectionInfo::from_env();
    info.ssl = SslMode::Disable;
    info.ssh = Some(SshTunnel {
        host: host.into(),
        port: port.parse().expect("ssh port"),
        user: user.into(),
        key_path: dbreak_config::env::var("TEST_SSH_KEY").unwrap_or_default(),
        ..Default::default()
    });
    let ConnTest {
        version,
        connect_ms,
        ..
    } = test_connection(&info).expect("tunnel");
    assert!(version.starts_with("PostgreSQL"), "{version}");
    eprintln!("through the tunnel: {version} in {connect_ms} ms");
}

/// X9 (3): the same check through the system `ssh` program. Uses only the
/// `DBREAK_TEST_SSH*` settings (never the owner's own hosts): `DBREAK_TEST_SSH`
/// = `user@host[:port]` or a `~/.ssh/config` alias, `DBREAK_TEST_SSH_KEY`
/// optional; the `PG*` variables describe the database as seen from the SSH
/// server. Skipped when `DBREAK_TEST_SSH` is unset or no `ssh` is on PATH.
/// `cargo test ssh_system_tunnel_live -- --ignored`.
#[test]
#[ignore = "needs DBREAK_TEST_SSH and a reachable SSH server"]
fn ssh_system_tunnel_live() {
    use dbreak_config::workspace::SshMode;
    let Some(target) = dbreak_config::env::live_var("TEST_SSH") else {
        return;
    };
    if ssh_system::ssh_program().is_none() {
        eprintln!("no ssh program on PATH; skipped");
        return;
    }
    let (user, hostport) = target.split_once('@').unwrap_or(("", target.as_str()));
    let (host, port) = hostport.rsplit_once(':').unwrap_or((hostport, "22"));
    let mut info = ConnectionInfo::from_env();
    info.ssl = SslMode::Disable;
    info.ssh = Some(SshTunnel {
        host: host.into(),
        port: port.parse().expect("ssh port"),
        user: user.into(),
        key_path: dbreak_config::env::var("TEST_SSH_KEY").unwrap_or_default(),
        mode: SshMode::System,
    });
    let ConnTest {
        version,
        connect_ms,
        ..
    } = test_connection(&info).expect("system ssh tunnel");
    assert!(version.starts_with("PostgreSQL"), "{version}");
    // The throw-away session dropped its tunnel: no ssh child is left.
    assert_eq!(ssh_system::running(), 0);
    eprintln!("through system ssh: {version} in {connect_ms} ms");
    // X9 (3): the staged test names every step and leaves no child behind.
    let report = test_connection_stages(&info);
    let names: Vec<&str> = report.stages.iter().map(|s| s.name).collect();
    assert_eq!(
        names,
        ["tunnel", "tcp", "auth", "read-only session"],
        "{report:?}"
    );
    assert!(report.ok(), "{report:?}");
    for s in &report.stages {
        eprintln!("  {:<18} {:>5} ms  {:?}", s.name, s.ms, s.result);
    }
    assert_eq!(ssh_system::running(), 0);
}

/// Review #23: system ssh next to a ControlMaster the user already runs.
/// Needs `DBREAK_TEST_SSH=<alias>` and `DBREAK_SSH_PROGRAM` = a wrapper that
/// adds `-F <temp config>` whose host sets `ControlMaster auto`,
/// `ControlPersist` and a temp `ControlPath` (never the owner's
/// `~/.ssh`). `DBREAK_TEST_SSH_FORWARD=host:port` is the forward target as
/// seen from the SSH server (default `127.0.0.1:22`, the sshd itself).
/// The test starts the master itself (`ssh -M -N -f`), shows that killing a
/// plain `ssh -N -L` client leaves its forward in the master (the bug), then
/// checks that a DBreak tunnel's forward is gone after disconnect while the
/// master keeps running, with `ssh.use_control_master` on and off, and
/// stops the master. `cargo test ssh_control_master_live -- --ignored`.
#[test]
#[ignore = "needs DBREAK_TEST_SSH, DBREAK_SSH_PROGRAM and an SSH server"]
fn ssh_control_master_live() {
    use dbreak_config::workspace::SshMode;
    use std::process::{Command, Stdio};
    let Some(alias) = dbreak_config::env::live_var("TEST_SSH") else {
        return;
    };
    let Some(program) = ssh_system::ssh_program() else {
        eprintln!("no ssh program; skipped");
        return;
    };
    let fwd = dbreak_config::env::var("TEST_SSH_FORWARD").unwrap_or("127.0.0.1:22".into());
    let (fwd_host, fwd_port) = fwd.rsplit_once(':').expect("host:port");
    let fwd_port: u16 = fwd_port.parse().expect("forward port");
    let ssh = |args: &[&str]| {
        Command::new(&program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run ssh")
            .success()
    };
    let accepts = |port: u16| std::net::TcpStream::connect(("127.0.0.1", port)).is_ok();
    // The forward may take a moment to go away after a cancel.
    let closes = |port: u16| {
        (0..40).any(|_| {
            let gone = !accepts(port);
            if !gone {
                thread::sleep(std::time::Duration::from_millis(50));
            }
            gone
        })
    };
    let ours_left = |port: u16| {
        Command::new("pgrep")
            .args(["-f", "--", &format!("127.0.0.1:{port}:")])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default()
    };
    let free = || {
        std::net::TcpListener::bind(("127.0.0.1", 0))
            .and_then(|l| l.local_addr())
            .map(|a| a.port())
            .expect("free port")
    };

    assert!(
        ssh(&["-M", "-N", "-f", "-o", "BatchMode=yes", "--", &alias]),
        "start the master"
    );
    assert!(ssh(&["-O", "check", "--", &alias]), "master runs");

    // The bug: a plain mux client's forward outlives the client.
    let p = free();
    let spec = format!("127.0.0.1:{p}:{fwd_host}:{fwd_port}");
    let mut plain = Command::new(&program)
        .args(["-N", "-L", &spec, "-o", "BatchMode=yes", "--", &alias])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("plain ssh -N -L");
    assert!(
        (0..100).any(|_| accepts(p) || {
            thread::sleep(std::time::Duration::from_millis(50));
            false
        }),
        "plain forward up"
    );
    plain.kill().expect("kill our plain client");
    plain.wait().expect("reap");
    thread::sleep(std::time::Duration::from_millis(300));
    let leaked = accepts(p);
    eprintln!("plain client killed: forward still accepts = {leaked}");
    assert!(leaked, "the master keeps the forward of a killed client");
    assert!(ssh(&["-O", "cancel", "-L", &spec, "--", &alias]));
    assert!(closes(p), "manual cancel removes it");

    let tunnel = SshTunnel {
        host: alias.clone(),
        port: 22,
        user: String::new(),
        key_path: String::new(),
        mode: SshMode::System,
    };
    for use_master in [true, false] {
        ssh_system::set_use_control_master(use_master);
        let t = runtime()
            .block_on(ssh_system::open(&tunnel, fwd_host, fwd_port))
            .expect("tunnel");
        let port = t.local_port;
        assert!(
            accepts(port),
            "forward up (use_control_master = {use_master})"
        );
        assert_eq!(ssh_system::running(), 1);
        // On: ssh handed the forward to the master and exited. Off: our
        // own `ssh -N -L` holds it.
        let held_by_child = !ours_left(port).is_empty();
        assert_eq!(held_by_child, !use_master, "who holds the forward");
        let started = Instant::now();
        drop(t);
        assert!(ssh_system::wait_stopped(std::time::Duration::from_secs(6)));
        let close_ms = started.elapsed().as_millis();
        assert!(
            closes(port),
            "forward gone (use_control_master = {use_master})"
        );
        assert_eq!(ssh_system::running(), 0);
        assert_eq!(ours_left(port), "", "no ssh -N -L of ours is left");
        assert!(ssh(&["-O", "check", "--", &alias]), "the master still runs");
        eprintln!(
            "use_control_master = {use_master}: forward held by {}, port {port} closed after \
             disconnect ({close_ms} ms), master still running, no child left",
            if held_by_child {
                "our ssh child"
            } else {
                "the master"
            }
        );
    }
    ssh_system::set_use_control_master(true);
    assert!(ssh(&["-O", "exit", "--", &alias]), "stop the master");
}
