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

// The modules name these as `crate::…`.
#[cfg(feature = "ssh")]
use dbreak_config::env;
use dbreak_config::workspace;
#[cfg(feature = "sqlite")]
use dbreak_core::sql;
use dbreak_core::{dialect, export, import, logging, model};
