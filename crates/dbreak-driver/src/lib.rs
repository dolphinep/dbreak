//! DBreak's database sessions (X7): the request / response protocol the app
//! talks, the `Driver` trait, one worker thread per session, the PostgreSQL /
//! MySQL / SQLite drivers and the SSH tunnel. The data model and the SQL
//! dialects come from `dbreak-core` and are re-exported here.

mod driver;
pub mod tunnel;

pub use driver::*;

// The modules name these as `crate::…`.
use dbreak_config::{env, workspace};
#[cfg(test)]
use dbreak_core::plan;
use dbreak_core::{dialect, export, import, logging, model, sql};
