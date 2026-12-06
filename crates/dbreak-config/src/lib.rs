//! DBreak's configuration layer (X7): `DBREAK_*` environment switches,
//! passwords (OS keychain + session memory), the workspace files under
//! `~/.config/dbreak/`, snippets and the query history. Depends on
//! `dbreak-core` only; no UI, no database I/O.

pub mod env;
pub mod history;
pub mod secrets;
pub mod snippets;
pub mod workspace;

// The modules name these core modules as `crate::…`.
use dbreak_core::{complete, export, logging, model, suggest};
