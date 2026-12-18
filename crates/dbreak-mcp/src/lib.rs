//! DBreak's MCP server (X7): a pure tool layer with a read-only check,
//! read-only driver sessions per data source, and the rmcp handler on stdio
//! (`dbreak --mcp`; stdout is the protocol) or Streamable HTTP on
//! 127.0.0.1 (the in-app toggle).

mod mcp;
pub use mcp::*;

// The modules name these as `crate::…`.
use dbreak_ai as ai;
use dbreak_config::{env, secrets, settings, workspace};
use dbreak_core::sql;
use dbreak_driver as driver;
use dbreak_erd::erd;
