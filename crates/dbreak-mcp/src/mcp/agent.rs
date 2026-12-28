//! X9 (4): the MCP tools as the Assistant's agent tools — one
//! implementation for both. In the app the agent is bound to one data
//! source (the active console's), so `source` is left out of the schemas
//! and filled in here.

use std::sync::Arc;

use serde_json::{Map, Value};

use super::tools::{self, Db};
use crate::ai::ToolSpec;
use crate::ai::agent::{ToolExec, ToolOutput};

/// The tools the in-app agent may call: read-only, plus `propose_change`,
/// which only queues a proposal for the user.
pub const AGENT_TOOLS: &[&str] = &[
    "list_tables",
    "describe_table",
    "run_query",
    "explain",
    "get_erd",
    "propose_change",
];

/// [`tools::tool_defs`] for the agent: only [`AGENT_TOOLS`], without `source`.
pub fn agent_specs() -> Vec<ToolSpec> {
    tools::tool_defs()
        .into_iter()
        .filter(|d| AGENT_TOOLS.contains(&d.name))
        .map(|d| {
            let mut schema = d.schema;
            if let Some(p) = schema["properties"].as_object_mut() {
                p.remove("source");
            }
            if let Some(r) = schema["required"].as_array_mut() {
                r.retain(|v| v != "source");
            }
            ToolSpec {
                name: d.name.into(),
                description: d.description.into(),
                schema,
            }
        })
        .collect()
}

/// The agent's tools over `db`, bound to data source `source`.
pub struct AgentTools {
    pub db: Arc<dyn Db>,
    pub source: String,
    /// Review W2: the app's "share sample rows" switch. Off: `run_query`
    /// rows never reach the model (column names + row count only), even
    /// where the source's AI privacy would allow them.
    pub share_rows: bool,
    /// X17 (P1): the audit's way in: `assistant` (the in-app agent) or
    /// `agent-cli` (a CLI's per-run server).
    pub via: &'static str,
}

impl ToolExec for AgentTools {
    fn specs(&self) -> Vec<ToolSpec> {
        agent_specs()
    }

    fn call(&self, name: &str, input: &Value) -> ToolOutput {
        if !AGENT_TOOLS.contains(&name) {
            return ToolOutput::error(format!("unknown tool `{name}`"));
        }
        let mut args: Map<String, Value> = input.as_object().cloned().unwrap_or_default();
        // The agent works on the console's source only.
        args.insert("source".into(), Value::String(self.source.clone()));
        let caller = super::audit::Caller::via(self.via);
        let mut out = tools::call_by(self.db.as_ref(), name, &args, &caller);
        if !self.share_rows {
            let sql = args.get("sql").and_then(Value::as_str);
            out = out
                .map(|o| tools::withhold_shared_rows(name, sql, o))
                // Review G-15: an error can quote a row value as well.
                .map_err(super::McpError::without_values);
        }
        match out {
            Ok(o) => ToolOutput {
                for_model: o.text,
                is_error: false,
                summary: o.summary,
                shown: o.rows,
                withheld: o.withheld,
            },
            Err(e) => ToolOutput::error(e.to_string()),
        }
    }
}
