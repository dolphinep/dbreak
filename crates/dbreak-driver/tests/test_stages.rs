//! X9 (3): "Test connection" stage by stage, without a server: a closed
//! port fails at `tcp` (and nothing after it runs); a SQLite file passes
//! `auth` and `read-only session`.

use dbreak_driver::*;

#[test]
fn closed_port_fails_at_tcp() {
    // Bind then drop: the port is (very likely) closed right after.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .expect("free port");
    let info = ConnectionInfo {
        engine: Engine::Postgres,
        host: "127.0.0.1".into(),
        port,
        user: "nobody".into(),
        database: "none".into(),
        ..Default::default()
    };
    let r = test_connection_stages(&info);
    let names: Vec<&str> = r.stages.iter().map(|s| s.name).collect();
    assert_eq!(names, ["tcp"], "{r:?}");
    assert!(!r.ok());
    assert_eq!(r.failed().map(|s| s.name), Some("tcp"));
}

#[cfg(feature = "sqlite")]
#[test]
fn sqlite_file_passes_auth_and_read_only_session() {
    let dir = std::env::temp_dir().join(format!("dbreak-stages-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let db = dir.join("t.sqlite");
    sqlite::create_file(&db.to_string_lossy()).expect("create");
    let info = ConnectionInfo {
        engine: Engine::Sqlite,
        path: db.to_string_lossy().into_owned(),
        key: "stages".into(),
        ..Default::default()
    };
    let r = test_connection_stages(&info);
    let names: Vec<&str> = r.stages.iter().map(|s| s.name).collect();
    assert_eq!(names, ["auth", "read-only session"], "{r:?}");
    assert!(r.ok(), "{r:?}");
    assert!(r.version.is_some());
    std::fs::remove_dir_all(&dir).ok();
}
