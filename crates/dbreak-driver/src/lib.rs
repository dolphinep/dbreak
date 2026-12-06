//! DBreak's database sessions (X7): the request / response protocol the app
//! talks, the `Driver` trait, one worker thread per session, the PostgreSQL /
//! MySQL / SQLite drivers and the SSH tunnel. The data model and the SQL
//! dialects come from `dbreak-core` and are re-exported here.
//!
//! Cargo features (all on by default): `postgres`, `mysql`, `sqlite` (one
//! per engine; a source of a disabled engine fails to connect with a clear
//! message) and `ssh` (the russh tunnel).

mod driver;
#[cfg(feature = "ssh")]
pub mod tunnel;
/// Without the `ssh` feature: same API, every tunnel fails to open.
#[cfg(not(feature = "ssh"))]
#[path = "tunnel_off.rs"]
pub mod tunnel;

pub use driver::*;

/// The one tokio runtime of every database session (X7): each session's
/// worker thread drives its requests with `block_on`, connection tasks run
/// on the shared workers, and cancel / Test connection use it too instead
/// of building a runtime each time. (The MCP server keeps its own runtime:
/// its handlers block on sessions and must not starve these workers.)
pub fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: std::sync::LazyLock<tokio::runtime::Runtime> = std::sync::LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("dbreak-db")
            .enable_all()
            .build()
            .expect("tokio runtime")
    });
    &RT
}

// The modules name these as `crate::…`.
#[cfg(feature = "ssh")]
use dbreak_config::env;
use dbreak_config::secrets;
use dbreak_config::workspace;
#[cfg(feature = "sqlite")]
use dbreak_core::sql;
use dbreak_core::{dialect, export, import, logging, model};
