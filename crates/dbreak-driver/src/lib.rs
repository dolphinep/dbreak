//! DBreak's database sessions (X7): the request / response protocol the app
//! talks, the `Driver` trait, one worker thread per session, the PostgreSQL /
//! MySQL / SQLite drivers and the SSH tunnel. The data model and the SQL
//! dialects come from `dbreak-core` and are re-exported here.
//!
//! Cargo features (all on by default): `postgres`, `mysql`, `sqlite` (one
//! per engine; a source of a disabled engine fails to connect with a clear
//! message) and `ssh` (the built-in russh tunnel; the system `ssh` client
//! of X9 (3) needs no feature).

// First, so its `err!` / `bail!` macros are in scope in every module.
#[macro_use]
pub mod error;
mod driver;
/// X9 (3): the tunnel through the system `ssh` program (no cargo feature).
pub mod ssh_system;
#[cfg(feature = "ssh")]
pub mod tunnel;
/// Without the `ssh` feature: same API, every tunnel fails to open.
#[cfg(not(feature = "ssh"))]
#[path = "tunnel_off.rs"]
pub mod tunnel;

pub use driver::*;
pub use error::{DbResult, DriverError};

/// The process's one tokio runtime (X7; review P1). Each database session's
/// worker thread drives its requests with `block_on`, connection tasks run
/// on the shared workers, and cancel / Test connection use it too. The
/// assistant (`dbreak-ai`, which gets this runtime's `Handle` from its
/// caller) drives each request with `block_on` on its own job thread, and
/// the MCP server (`dbreak-mcp`: stdio, the in-app HTTP listener and each
/// agent-CLI run) runs its tasks here with every tool call on the blocking
/// pool. Rule: never block inside a task on this runtime; block on your
/// own thread (`block_on`) or in `spawn_blocking`.
pub fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: std::sync::LazyLock<tokio::runtime::Runtime> = std::sync::LazyLock::new(|| {
        tokio::runtime::Builder::new_multi_thread()
            // Database connections, HTTP to AI providers and the MCP
            // listener are all I/O; four workers leave headroom.
            .worker_threads(4)
            .thread_name("dbreak-db")
            .enable_all()
            .build()
            .expect("tokio runtime")
    });
    &RT
}

// The modules name these as `crate::…`.
use dbreak_config::env;
use dbreak_config::secrets;
use dbreak_config::workspace;
use dbreak_core::sql;
use dbreak_core::{dialect, export, import, logging, model, text};
