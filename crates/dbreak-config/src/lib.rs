//! DBreak's configuration layer (X7): `DBREAK_*` environment switches,
//! passwords (OS keychain, X8 master-password file and password commands,
//! session memory), connection import from other tools (X8), the workspace files under
//! `~/.config/dbreak/`, snippets and the query history. Depends on
//! `dbreak-core` only; no UI, no database I/O.

pub mod connimport;
pub mod env;
pub mod files;
pub mod history;
pub mod mcp_clients;
pub mod mcp_grants;
pub mod secrets;
pub mod semantics;
pub mod settings;
pub mod snippets;
pub mod workspace;

// The modules name these core modules as `crate::…`.
use dbreak_core::{complete, export, logging, model, suggest};
