//! The MCP tools, independent of the transport: their JSON schemas, the
//! strict read-only check, and dispatch over a [`Db`] (real drivers in
//! `backend.rs`, a fake in the tests).
//!
//! Every statement an MCP client sends must be one read-only statement:
//! the allowlist below, the dialect's read classifier, and on top of that
//! the sessions themselves are opened read-only.

use super::McpResult;
use serde_json::{Map, Value, json};

use crate::driver::{Dialect, Page, TableInfo};
use crate::workspace::{AgentAct, AgentSee, AiPrivacy};
use dbreak_config::mcp_grants::McpGrant;
use dbreak_core::lex::Flavor;

pub const DEFAULT_LIMIT: usize = 100;
pub const MAX_LIMIT: usize = 1000;
const CELL_CHARS: usize = 500;

/// One data source as MCP clients see it (never host, user or password).
#[derive(Debug, Clone)]
pub struct SourceInfo {
    pub name: String,
    /// X12: the source's id in the workspace; a database of a server
    /// source is `<server id>/<database>`.
    pub id: String,
    /// X12: a server source (PostgreSQL / MySQL saved without a database):
    /// `list_sources` lists its databases after it.
    pub server: bool,
    /// X12: a database of a server source: the server's name.
    pub parent: Option<String>,
    pub engine: &'static str,
    pub database: String,
    /// `prod`, `dev`, … or empty.
    pub group: String,
    /// Read-only in the app (MCP sessions are always read-only).
    pub read_only: bool,
    /// The source's access mode in the app: `read-only`, `read-write`, `full`.
    pub access: String,
    pub mode: crate::workspace::AccessMode,
    /// X9 (4): what of this source may reach the model.
    pub privacy: AiPrivacy,
    /// X15 (C1): a server source: the databases it shows (`None` = all);
    /// `list_sources` leaves the others out and counts them as `hidden`.
    pub shown: Option<Vec<String>>,
    /// X17 (P2): whether agents see the source (`hidden` = every tool
    /// answers as if it did not exist).
    pub see: AgentSee,
    /// X17 (P2): the agent setting, before the access mode caps it
    /// ([`SourceInfo::agent_act`]).
    pub act: AgentAct,
    /// X17 (P4): a live session grant (`<ws>/mcp-grants.toml`), with its act
    /// already capped by the client's limit ([`super::scope::ScopedDb`]).
    pub granted: Option<McpGrant>,
}

impl SourceInfo {
    /// X17 (P2): what an agent may do without a grant: the lower of the
    /// agent setting and the access mode.
    pub fn base_act(&self) -> AgentAct {
        self.act.min(AgentAct::of_access(self.mode))
    }

    /// X17 (P4): what an agent may do now: the base, raised by a live
    /// session grant. A grant goes past the access mode on purpose: agents
    /// only propose, and Apply checks the access mode again.
    pub fn agent_act(&self) -> AgentAct {
        let base = self.base_act();
        self.granted.as_ref().map_or(base, |g| base.max(g.act))
    }

    /// X17 (P4): the grant, when it is what lets the agent do more now.
    pub fn grant_in_use(&self) -> Option<&McpGrant> {
        self.granted.as_ref().filter(|g| g.act > self.base_act())
    }
}

/// What the tools need from the databases.
pub trait Db: Send + Sync {
    fn sources(&self) -> Vec<SourceInfo>;
    /// The source `name` resolves to, with the same matching as every tool
    /// (exact name first, then ignoring ASCII case). X12: the backend also
    /// resolves a database of a server source (`<server> / <db>` or
    /// `<server id>/<db>`) without connecting.
    fn source_info(&self, name: &str) -> Option<SourceInfo> {
        let list = self.sources();
        let i = list
            .iter()
            .position(|i| i.name == name)
            .or_else(|| list.iter().position(|i| i.name.eq_ignore_ascii_case(name)))?;
        list.into_iter().nth(i)
    }
    /// X12: the databases of server source `server`, one entry each
    /// (`parent` set). Connects to the server; engines and sources that
    /// are not servers have none.
    fn databases(&self, _server: &str) -> McpResult<Vec<SourceInfo>> {
        Ok(Vec::new())
    }
    fn dialect(&self, source: &str) -> McpResult<&'static dyn Dialect>;
    fn tables(&self, source: &str) -> McpResult<Vec<TableInfo>>;
    /// Run one statement already checked by [`check_read_only`].
    fn query(&self, source: &str, sql: &str, limit: usize) -> McpResult<Page>;
    /// X9 (4): the proposal inbox (`propose_change`), when there is one.
    fn proposals(&self) -> Option<&super::proposals::ProposalStore> {
        None
    }
    /// X17 (P1): the audit file every call is written to, when there is one.
    fn audit(&self) -> Option<&super::audit::AuditLog> {
        None
    }
    /// X15 (A3): close the sessions unused for too long now (not at the
    /// next request); returns how many closed. Never blocks: a backend busy
    /// with a call skips this round.
    fn close_idle(&self) -> usize {
        0
    }
    /// X15 (A4): the open sessions, for the connections popup. Never
    /// blocks: while a call holds them, the list as last seen (review R15).
    fn open_sessions(&self) -> Vec<OpenSession> {
        Vec::new()
    }
    /// X15 (A4): close the session of source id `id`. Never blocks: while a
    /// call holds the sessions, [`SessionClose::Busy`] (review R14).
    fn close_session(&self, _id: &str) -> SessionClose {
        SessionClose::NotOpen
    }
}

/// X15 review R14: what [`Db::close_session`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionClose {
    Closed,
    /// No session of that id was open.
    NotOpen,
    /// A call holds the sessions right now: nothing closed, try again.
    Busy,
}

/// X15 (A4): one open database session of a [`Db`].
#[derive(Clone, Debug)]
pub struct OpenSession {
    /// The data source id (`<server id>/<db>` for a database of a server).
    pub id: String,
    pub name: String,
    pub info: crate::driver::HandleInfo,
}

/// Name, description, input schema, read-only hint.
pub struct ToolDef {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub schema: Value,
}

pub fn tool_defs() -> Vec<ToolDef> {
    let source = json!({"type": "string", "description": "Data source name (from list_sources)"});
    vec![
        ToolDef {
            name: "list_sources",
            title: "List data sources",
            description: "Data sources configured in DBreak: name, engine, database, group (prod/dev/…) and whether it is read-only; a server source is followed by the databases it shows (`hidden` = how many more it has).",
            schema: json!({"type": "object", "properties": {}, "additionalProperties": false}),
        },
        ToolDef {
            name: "list_tables",
            title: "List tables",
            description: "Tables and views of a data source with their row estimates, optionally only one schema.",
            schema: json!({
                "type": "object",
                "properties": {
                    "source": source,
                    "schema": {"type": "string", "description": "Only this schema (e.g. public)"}
                },
                "required": ["source"],
                "additionalProperties": false
            }),
        },
        ToolDef {
            name: "describe_table",
            title: "Describe table",
            description: "Columns (type, nullable, default, primary key), foreign keys, indexes and constraints of one table. `table` may be `schema.table`.",
            schema: json!({
                "type": "object",
                "properties": {"source": source, "table": {"type": "string"}},
                "required": ["source", "table"],
                "additionalProperties": false
            }),
        },
        ToolDef {
            name: "run_query",
            title: "Run a read-only query",
            description: "Run ONE read-only statement (SELECT / WITH / VALUES / TABLE / SHOW / EXPLAIN without ANALYZE / DESCRIBE) and return up to `limit` rows as JSON. The SQL is sent as written: DBreak stops reading after `limit` rows (no LIMIT is added; `applied_limit` in the result says so). Writes, DDL and multiple statements are refused; the session is read-only as well.",
            schema: json!({
                "type": "object",
                "properties": {
                    "source": source,
                    "sql": {"type": "string"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": MAX_LIMIT, "default": DEFAULT_LIMIT}
                },
                "required": ["source", "sql"],
                "additionalProperties": false
            }),
        },
        ToolDef {
            name: "explain",
            title: "Explain a query",
            description: "The execution plan of one read-only statement (EXPLAIN without ANALYZE: nothing runs).",
            schema: json!({
                "type": "object",
                "properties": {"source": source, "sql": {"type": "string"}},
                "required": ["source", "sql"],
                "additionalProperties": false
            }),
        },
        ToolDef {
            name: "propose_change",
            title: "Propose a change",
            description: "Propose DDL / DML for the user to review in DBreak. Nothing runs: DDL goes to Pending DDL, DML to Proposed changes, and only a click in the app applies them (after a preview with row estimates). Returns a proposal_id; check it later with get_proposal. Refused on read-only sources, and DDL is refused on read-write sources.",
            schema: json!({
                "type": "object",
                "properties": {
                    "source": source,
                    "statements": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": super::proposals::MAX_STATEMENTS, "description": "One SQL statement per item"},
                    "reason": {"type": "string", "description": "Why, in one or two sentences; shown to the user"}
                },
                "required": ["source", "statements", "reason"],
                "additionalProperties": false
            }),
        },
        ToolDef {
            name: "get_proposal",
            title: "Proposal status",
            description: "Status of a proposal made with propose_change: pending, applied, partially_applied or discarded, per statement.",
            schema: json!({
                "type": "object",
                "properties": {"proposal_id": {"type": "string"}},
                "required": ["proposal_id"],
                "additionalProperties": false
            }),
        },
        ToolDef {
            name: "get_erd",
            title: "ER model",
            description: "The ER model of a schema as JSON: tables with columns (pk, fk, unique) and relations with cardinality and on-delete rules.",
            schema: json!({
                "type": "object",
                "properties": {"source": source, "schema": {"type": "string", "description": "Defaults to the main schema (public / the database)"}},
                "required": ["source"],
                "additionalProperties": false
            }),
        },
    ]
}

/// First words allowed in an MCP query.
const READ_STARTS: &[&str] = &[
    "select", "with", "values", "table", "show", "explain", "describe", "desc",
];
/// Words that never appear in an MCP query (outside strings and comments):
/// writes, DDL, locking reads, session and transaction control.
const FORBIDDEN: &[&str] = &[
    "insert",
    "update",
    "delete",
    "merge",
    "upsert",
    "replace",
    "into",
    "truncate",
    "drop",
    "create",
    "alter",
    "grant",
    "revoke",
    "copy",
    "call",
    "do",
    "lock",
    "vacuum",
    "analyze",
    "analyse",
    "set",
    "reset",
    "begin",
    "commit",
    "rollback",
    "savepoint",
    "pragma",
    "attach",
    "detach",
    "load",
    "handler",
    "refresh",
    "reindex",
    "cluster",
    "comment",
    "notify",
];

/// Functions that read files (DuckDB on this machine; MySQL / PostgreSQL on
/// the server), matched in the lowercased statement, quotes included.
const FILE_READERS: &[&str] = &[
    "read_text",
    "read_blob",
    "read_csv",
    "read_parquet",
    "parquet_scan",
    "read_json",
    "read_ndjson",
    "read_xlsx",
    "read_avro",
    "read_duckdb",
    "sqlite_scan",
    "postgres_scan",
    "postgres_query",
    "mysql_scan",
    "mysql_query",
    "delta_scan",
    "iceberg_scan",
    "st_read",
    "sniff_csv",
    // Review #40: parquet metadata functions open the file too.
    "parquet_metadata",
    "parquet_schema",
    "parquet_kv_metadata",
    "parquet_file_metadata",
    "glob(",
    "load_file",
    "pg_read_file",
    "pg_read_binary_file",
    "pg_ls_dir",
    "pg_stat_file",
    "lo_import",
    "lo_export",
];

/// v0.2 security review #4: PostgreSQL functions a read-only transaction
/// does not stop (another connection, other sessions, the server config) or
/// that run SQL passed as text.
const SIDE_EFFECTS: &[&str] = &[
    "dblink",
    "dblink_exec",
    "dblink_send_query",
    "dblink_connect",
    "dblink_connect_u",
    "pg_terminate_backend",
    "pg_cancel_backend",
    "pg_reload_conf",
    "pg_rotate_logfile",
    "pg_promote",
    "query_to_xml",
    "query_to_xml_and_xmlschema",
    "query_to_xmlschema",
    "cursor_to_xml",
];

/// A call of `name` in `text` (lower case, comments removed): the name as a
/// whole word, quoted or not, then optional spaces and `(` (review #40:
/// `glob ('~/**')`).
fn calls_fn(text: &str, name: &str) -> bool {
    let b = text.as_bytes();
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$';
    let mut at = 0;
    while let Some(i) = text[at..].find(name) {
        let s = at + i;
        let mut e = s + name.len();
        at = e;
        if s > 0 && ident(b[s - 1]) {
            continue;
        }
        if b.get(e).is_some_and(|c| *c == b'"' || *c == b'`') {
            e += 1;
        }
        while b.get(e).is_some_and(u8::is_ascii_whitespace) {
            e += 1;
        }
        if b.get(e) == Some(&b'(') {
            return true;
        }
    }
    false
}

/// `text` starts with a dotted name DuckDB reads as a file when no such table
/// exists: `secrets.csv`, `"my data".parquet`, `a.json.gz`.
fn names_a_file(text: &str) -> bool {
    const READ: &[&str] = &[
        "csv", "tsv", "txt", "parquet", "json", "jsonl", "ndjson", "geojson", "gz", "zst", "xlsx",
        "avro", "db", "ddb", "duckdb", "sqlite", "sqlite3",
    ];
    let mut rest = text;
    let mut parts = 0;
    loop {
        let (part, after) = if let Some(q) = rest.strip_prefix('"') {
            let Some(end) = q.find('"') else { return false };
            (&q[..end], &q[end + 1..])
        } else {
            let end = rest
                .find(|c: char| c.is_ascii() && !c.is_ascii_alphanumeric() && c != '_' && c != '$')
                .unwrap_or(rest.len());
            rest.split_at(end)
        };
        if part.is_empty() {
            return false;
        }
        parts += 1;
        match after.trim_start().strip_prefix('.') {
            Some(r) => rest = r.trim_start(),
            None => return parts > 1 && READ.contains(&part),
        }
    }
}

/// Does DuckDB statement `lower` (lower case, comments removed) name a file
/// where a table goes? DuckDB reads one for a quoted path in any table
/// position: `FROM 'x.csv'`, `JOIN`, `TABLE "x.csv"`, `DESCRIBE 'x.csv'`,
/// `SUMMARIZE`, a prefix alias `t: 'x.csv'`, a comma list … (reviews #8,
/// H19). Rather than list the places, a quoted text that looks like a path
/// (`.`, `/`, `\`, `~`) is refused everywhere except as a plain value: a
/// single- or dollar-quoted string after an operator, `(` or a word such as
/// LIKE, in a list of values. A string right after FROM / JOIN is refused
/// whatever it says, and so is an unquoted `secrets.csv` in a table position.
fn duckdb_file_scan(lower: &str) -> bool {
    /// Words a string value can follow.
    const VALUE_AFTER: &[&str] = &[
        "select",
        "distinct",
        "all",
        "like",
        "ilike",
        "glob",
        "similar",
        "to",
        "and",
        "or",
        "not",
        "when",
        "then",
        "else",
        "case",
        "between",
        "escape",
        "is",
        "date",
        "timestamp",
        "time",
        "interval",
        "by",
        "having",
        "where",
        "on",
        "in",
        "separator",
        "return",
        "e",
        "x",
        "b",
    ];
    /// An opening parenthesis where a table may stand.
    const FROM_PAREN: &str = "from (";
    /// After `prev` comes a table.
    fn table_next(prev: &str) -> bool {
        matches!(
            prev,
            "from"
                | "join"
                | "lateral"
                | "table"
                | "describe"
                | "desc"
                | "show"
                | "summarize"
                | "pivot"
                | "unpivot"
                | ","
                | ":"
                | FROM_PAREN
        )
    }
    let b = lower.as_bytes();
    let pathy = |s: &str| s.contains(['.', '/', '\\', '~']);
    // The last token before the current one: a word, or one character.
    let mut prev = String::new();
    // For the statement and each open parenthesis: values stand here (a
    // select list, a condition, arguments), not tables.
    let mut in_values = vec![false];
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if table_next(&prev) && names_a_file(&lower[i..]) {
            return true;
        }
        if c.is_ascii_alphanumeric() || c == b'_' || !c.is_ascii() {
            let s = i;
            while i < b.len()
                && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'_' | b'$') || !b[i].is_ascii())
            {
                i += 1;
            }
            let word = &lower[s..i];
            if prev != "."
                && let Some(here) = in_values.last_mut()
            {
                match word {
                    "select" | "where" | "group" | "having" | "order" | "limit" => *here = true,
                    "from" | "join" => *here = false,
                    _ => {}
                }
            }
            // `e'…'`: the prefix belongs to the string.
            if !(word == "e" && b.get(i) == Some(&b'\'')) {
                word.clone_into(&mut prev);
            }
            continue;
        }
        let quoted = match c {
            b'\'' | b'"' => {
                let s = i + 1;
                i = s;
                while i < b.len() {
                    if b[i] == c {
                        if b.get(i + 1) == Some(&c) {
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    i += 1;
                }
                let body = &lower[s..i.min(b.len())];
                i += 1;
                Some((body, c == b'"'))
            }
            b'$' => {
                // `$tag$ … $tag$`; `$1` is a parameter.
                let tag = lower[i + 1..]
                    .find('$')
                    .map(|n| &lower[i..i + n + 2])
                    .filter(|t| {
                        t[1..t.len() - 1]
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'_')
                    });
                tag.map(|t| {
                    let s = i + t.len();
                    let e = lower[s..].find(t).map_or(b.len(), |n| s + n);
                    i = (e + t.len()).min(b.len());
                    (&lower[s..e], false)
                })
            }
            _ => None,
        };
        let Some((body, ident)) = quoted else {
            let values = in_values.last() == Some(&true);
            let table = c == b'(' && table_next(&prev);
            match c {
                b'(' => in_values.push(!table),
                b')' if in_values.len() > 1 => {
                    in_values.pop();
                }
                _ => {}
            }
            prev.clear();
            prev.push_str(match c {
                b'(' if table => FROM_PAREN,
                // The next item of a list of values, `{'k': 'v'}`.
                b',' | b':' if values => "in",
                _ => &lower[i..=i],
            });
            i += 1;
            continue;
        };
        if !ident && table_next(&prev) && !matches!(prev.as_str(), "," | ":") {
            return true;
        }
        let value = !ident
            && (VALUE_AFTER.contains(&prev.as_str())
                || matches!(
                    prev.as_str(),
                    "=" | "<" | ">" | "(" | "|" | "+" | "-" | "*" | "/" | "%" | "~" | "^" | "["
                ));
        if pathy(body) && !value {
            return true;
        }
        "\"".clone_into(&mut prev);
    }
    false
}

/// The statement to run when `sql` is exactly one read-only statement.
pub fn check_read_only(d: &dyn Dialect, sql: &str) -> McpResult<String> {
    let f = d.flavor();
    let statements = crate::sql::split(f, sql);
    let statements: Vec<_> = statements
        .iter()
        .filter(|s| !crate::sql::words(f, &s.text).is_empty())
        .collect();
    let st = match statements.as_slice() {
        [] => return Err("empty statement".into()),
        [one] => one.text.trim().to_owned(),
        _ => return Err("one statement per call".into()),
    };
    let words = crate::sql::words(f, &st);
    let first = words.first().map(String::as_str).unwrap_or("");
    if !READ_STARTS.contains(&first) {
        return Err(format!(
            "refused: `{first}` is not a read-only statement (DBreak MCP runs SELECT / WITH / VALUES / SHOW / EXPLAIN only)"
        ).into());
    }
    if let Some(w) = words.iter().find(|w| FORBIDDEN.contains(&w.as_str())) {
        return Err(format!(
            "refused: `{w}` may write or change the session; DBreak MCP is read-only"
        )
        .into());
    }
    // Review #3: `set_config()` changes the session (e.g. turns the
    // read-only default off) from inside a SELECT, and MySQL runs the text
    // of `/*! … */` comments, which the word scan skips.
    let lower = st.to_ascii_lowercase();
    if lower.contains("set_config") {
        return Err("refused: `set_config` changes the session; DBreak MCP is read-only".into());
    }
    // Review #6: functions that read files on the client (DuckDB) or the
    // database server; with rows allowed the content would reach the model.
    let bare = crate::sql::without_comments(f, &st).to_ascii_lowercase();
    if let Some(f) = FILE_READERS.iter().find(|f| lower.contains(*f)) {
        return Err(format!(
            "refused: `{}` reads files; DBreak MCP only reads tables",
            f.trim_end_matches('(')
        )
        .into());
    }
    // Review v0.2 #4: `U&"pg\005Fread\005Ffile"` spells any name past the
    // checks above.
    if bare.contains("u&\"") {
        return Err(
            "refused: `U&\"…\"` names are not allowed; DBreak MCP checks names as written".into(),
        );
    }
    if let Some(f) = SIDE_EFFECTS.iter().find(|f| calls_fn(&bare, f)) {
        return Err(format!(
            "refused: `{f}` acts outside this read-only query; DBreak MCP only reads"
        )
        .into());
    }
    if calls_fn(&bare, "glob") {
        return Err("refused: `glob` lists files; DBreak MCP only reads tables".into());
    }
    if d.name() == "DuckDB" {
        if duckdb_file_scan(&bare) {
            return Err(
                "refused: a file name in place of a table reads the file; DBreak MCP only reads tables"
                    .into(),
            );
        }
        // Review H19: both take SQL / a table name as text.
        if let Some(f) = ["query", "query_table"].iter().find(|f| calls_fn(&bare, f)) {
            return Err(format!("refused: `{f}` runs text as SQL; write the query itself").into());
        }
    }
    // Review #6 / #66: MariaDB runs `/*M! … */` the same way.
    if dbreak_core::dialect::mysql::has_exec_comment(&st) {
        return Err(
            "refused: `/*! … */` / `/*M! … */` comments are executed by MySQL / MariaDB; DBreak MCP does not run them"
                .into(),
        );
    }
    // Review #2: a string that never closes could hide the rest of the text
    // from the checks above.
    if let Some(what) = crate::sql::unterminated(f, &st) {
        return Err(format!("refused: an unterminated {what}").into());
    }
    if !d.is_read(&st) {
        return Err("refused: not a read-only statement".into());
    }
    Ok(st)
}

/// What a query failed with is the database's text (see [`super::McpError::Db`]).
fn db_error(e: super::McpError) -> super::McpError {
    super::McpError::Db(e.to_string())
}

fn arg<'a>(args: &'a Map<String, Value>, k: &str) -> McpResult<&'a str> {
    args.get(k)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("missing argument `{k}`").into())
}

fn page_json(p: &Page, limit: usize) -> Value {
    let rows: Vec<Value> = p
        .rows
        .iter()
        .take(limit)
        .map(|r| {
            Value::Array(
                r.cells()
                    .map(|c| {
                        c.map(|s| Value::String(dbreak_core::text::clip(&s, CELL_CHARS)))
                            .unwrap_or(Value::Null)
                    })
                    .collect(),
            )
        })
        .collect();
    let truncated = p.rows.len() > limit || p.total > limit || !p.precise;
    json!({
        "columns": p.columns.iter().map(|c| json!({"name": c.name, "type": c.type_name})).collect::<Vec<_>>(),
        "rows": rows,
        "row_count": rows.len(),
        "truncated": truncated,
        // Visible limit (X9): DBreak stopped reading after this many rows;
        // the SQL itself ran as written, with no LIMIT added.
        "applied_limit": limit,
        "limit_method": "stream cut: DBreak stopped reading after applied_limit rows; the SQL was sent as written",
    })
}

fn find_table<'a>(tables: &'a [TableInfo], name: &str) -> Option<&'a TableInfo> {
    let (schema, table) = match name.rsplit_once('.') {
        Some((s, t)) => (Some(s), t),
        None => (None, name),
    };
    let unq = |s: &str| s.trim_matches('"').trim_matches('`').to_owned();
    let table = unq(table);
    let schema = schema.map(unq);
    tables
        .iter()
        .filter(|t| t.name.eq_ignore_ascii_case(&table))
        .find(|t| {
            schema
                .as_deref()
                .is_none_or(|s| t.schema.eq_ignore_ascii_case(s))
        })
}

fn describe(t: &TableInfo) -> Value {
    json!({
        "schema": t.schema,
        "name": t.name,
        "kind": t.kind,
        "comment": t.comment,
        "row_estimate": t.row_estimate,
        "columns": t.columns.iter().map(|c| json!({
            "name": c.name,
            "type": c.data_type,
            "nullable": c.nullable,
            "default": c.default,
            "primary_key": c.is_pk,
            "comment": c.comment,
        })).collect::<Vec<_>>(),
        "constraints": t.constraints.iter().map(|k| json!({
            "name": k.name,
            "kind": k.kind.label(),
            "columns": k.columns,
            "references": k.ref_table.as_ref().map(|(s, n)| format!("{s}.{n}")),
            "ref_columns": k.ref_columns,
            "definition": k.definition,
        })).collect::<Vec<_>>(),
        "indexes": t.indexes.iter().map(|i| json!({
            "name": i.name,
            "definition": i.definition,
        })).collect::<Vec<_>>(),
    })
}

/// The ER model of `schema` as JSON.
pub fn erd_json(tables: &[TableInfo], schema: Option<&str>) -> Value {
    let m = crate::erd::model::Model::build(tables, schema);
    json!({
        "tables": m.tables.iter().map(|t| json!({
            "name": format!("{}.{}", t.schema, t.name),
            "kind": t.kind,
            "rows": t.rows,
            "columns": t.columns.iter().map(|c| {
                let mut v = json!({"name": c.name, "type": c.data_type, "nullable": c.nullable});
                if c.pk { v["pk"] = json!(true); }
                if c.unique { v["unique"] = json!(true); }
                if let Some((t, col)) = &c.fk { v["fk"] = json!(format!("{t}.{col}")); }
                v
            }).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "relations": m.relations.iter().map(|r| json!({
            "name": r.name,
            "from": format!("{}.{}", m.tables[r.from].schema, m.tables[r.from].name),
            "from_columns": r.from_cols,
            "to": format!("{}.{}", m.tables[r.to].schema, m.tables[r.to].name),
            "to_columns": r.to_cols,
            "cardinality": match r.cardinality {
                crate::erd::model::Cardinality::OneToOne => "one-to-one",
                crate::erd::model::Cardinality::OneToMany => "many-to-one",
                crate::erd::model::Cardinality::ManyToMany => "many-to-many",
            },
            "optional": r.optional,
            "on_delete": r.on_delete,
            "on_update": r.on_update,
        })).collect::<Vec<_>>(),
    })
}

/// The main schema of a source: `public` when there is one, else the first.
fn main_schema(tables: &[TableInfo]) -> Option<String> {
    if tables.iter().any(|t| t.schema == "public") {
        return Some("public".into());
    }
    tables.first().map(|t| t.schema.clone())
}

/// A short DDL-like summary of a source (the `schema://<source>` resource).
pub fn schema_text(source: &str, tables: &[TableInfo]) -> String {
    let mut out =
        dbreak_core::text::sql_comment(&format!("{source}: {} tables", tables.len())) + "\n";
    for t in tables {
        out.push_str(&crate::ai::context::table_line(t, false));
        out.push('\n');
    }
    out
}

/// Rows a tool card shows the user (in-app agent).
pub const CARD_ROWS: usize = crate::ai::agent::CARD_ROWS;

/// A tool result: the text the caller gets, a one-line summary, and the
/// rows (for the in-app tool card).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolOut {
    pub text: String,
    pub summary: String,
    pub rows: Option<crate::ai::agent::ShownRows>,
    /// Rows were kept from the caller by the source's privacy setting.
    pub withheld: bool,
}

impl ToolOut {
    fn new(text: String, summary: String) -> Self {
        Self {
            text,
            summary,
            ..Default::default()
        }
    }
}

fn shown_rows(p: &Page) -> crate::ai::agent::ShownRows {
    crate::ai::agent::ShownRows {
        columns: p.columns.iter().map(|c| c.name.clone()).collect(),
        rows: p.rows.iter().take(CARD_ROWS).map(|r| r.to_vec()).collect(),
    }
}

fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

/// Run tool `name`. `Ok` is the text result, `Err` a tool error the client sees.
pub fn call(db: &dyn Db, name: &str, args: &Map<String, Value>) -> McpResult<String> {
    call_full(db, name, args).map(|o| o.text)
}

/// X9 (4): the privacy gate at the tool boundary. `nothing` refuses every
/// tool on the source.
pub fn privacy_gate(privacy: Option<AiPrivacy>) -> McpResult<()> {
    match privacy {
        Some(AiPrivacy::Nothing) => Err(
            "refused: this data source's AI privacy is \"nothing\" in DBreak: no schema or rows are shared with AI (the user changes this in the source settings)"
                .into(),
        ),
        _ => Ok(()),
    }
}

/// X9 (4): the privacy filter at the tool boundary. `schema_only`: a
/// `run_query` result reaches the model as columns + row count; the rows
/// stay in `rows` for the app's tool card and `withheld` says so.
pub fn privacy_filter(
    privacy: Option<AiPrivacy>,
    tool: &str,
    sql: Option<&str>,
    mut out: ToolOut,
) -> ToolOut {
    if privacy.is_none_or(AiPrivacy::rows) {
        return out;
    }
    if tool == "explain" {
        // Review #67: the planner's estimates are an oracle on row values.
        out.text = crate::sql::strip_estimates(&out.text);
        return out;
    }
    if tool != "run_query" {
        return out;
    }
    // Review #31: the row count turns `select 1 from t where secret = 'x'`
    // into a yes / no oracle, and PIVOT makes row values into column
    // names, so under schema_only neither reaches the model.
    // Review #9: DuckDB's `PIVOT_WIDER` is the same PIVOT.
    let pivot = sql.is_some_and(pivots);
    let mut v: Value = serde_json::from_str(&out.text).unwrap_or(Value::Null);
    if let Some(o) = v.as_object_mut() {
        o.remove("rows");
        o.remove("row_count");
        o.remove("truncated");
        o.insert("rows_withheld".into(), Value::Bool(true));
        if pivot {
            withhold_columns(o);
        }
        o.insert(
            "privacy".into(),
            json!("schema_only: the result is shown to the user in DBreak, not sent to you; reason from the schema and the column names (no rows, no row count)"),
        );
        out.text = v.to_string();
    } else {
        out.text = json!({"rows_withheld": true}).to_string();
    }
    out.withheld = true;
    out
}

/// PIVOT makes row values into column names.
fn pivots(sql: &str) -> bool {
    // Whatever the engine: too many column names withheld is fine.
    Flavor::ALL.iter().any(|f| {
        crate::sql::words(*f, sql)
            .iter()
            .any(|w| w == "pivot" || w == "pivot_wider")
    })
}

fn withhold_columns(o: &mut Map<String, Value>) {
    let n = o
        .get("columns")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    o.remove("columns");
    o.insert("column_count".into(), json!(n));
    o.insert("columns_withheld".into(), Value::Bool(true));
}

/// Review W2: "share sample rows" is off in the app, so a `run_query`
/// result the source's privacy would allow reaches the agent's model as
/// column names + row count only; the rows stay in `rows` for the app's
/// tool card and result grid. A result already withheld is left as it is.
pub fn withhold_shared_rows(tool: &str, sql: Option<&str>, mut out: ToolOut) -> ToolOut {
    if tool != "run_query" || out.withheld {
        return out;
    }
    let mut v: Value = serde_json::from_str(&out.text).unwrap_or(Value::Null);
    if let Some(o) = v.as_object_mut() {
        o.remove("rows");
        o.insert("rows_withheld".into(), Value::Bool(true));
        // Review G-15.
        if sql.is_some_and(pivots) {
            withhold_columns(o);
        }
        o.insert(
            "privacy".into(),
            json!("share sample rows is off in DBreak: the rows are shown to the user, not sent to you; you get the column names and the row count"),
        );
        out.text = v.to_string();
    } else {
        out.text = json!({"rows_withheld": true}).to_string();
    }
    out.withheld = true;
    out
}

/// The privacy of the source `name` resolves to, with the same matching as
/// the backend ([`Db::source_info`]: exact name first, then ignoring ASCII
/// case; X12: a database of a server source has its server's), so a client
/// cannot reach a source under another spelling without its policy.
fn source_privacy(db: &dyn Db, name: &str) -> Option<AiPrivacy> {
    db.source_info(name).map(|i| i.privacy)
}

/// X17 (P2): a `hidden` source answers exactly like a missing one; the
/// names offered are the listed sources only.
pub fn see_gate(db: &dyn Db, name: &str) -> McpResult<()> {
    match db.source_info(name) {
        Some(i) if i.see == AgentSee::Hidden => Err(unknown_source(db, name).into()),
        _ => Ok(()),
    }
}

/// The "no data source" answer, naming only listed top-level sources.
pub fn unknown_source(db: &dyn Db, name: &str) -> String {
    let names: Vec<String> = db
        .sources()
        .into_iter()
        .filter(|s| s.see.listed() && s.parent.is_none())
        .map(|s| s.name)
        .collect();
    format!("no data source `{name}` (have: {})", names.join(", "))
}

/// The `schema://<source>` resource text, behind the same privacy gate as
/// the tools (review #4: resources skipped it).
pub fn schema_resource(db: &dyn Db, source: &str) -> McpResult<String> {
    see_gate(db, source)?;
    privacy_gate(source_privacy(db, source))?;
    let tables = db.tables(source)?;
    Ok(schema_text(source, &tables))
}

/// [`call`] with the summary and rows for a tool card. The source's AI
/// privacy is applied here, so every caller (MCP server, Assistant) gets it.
/// Written to the audit file as a `direct` call; transports use [`call_by`].
pub fn call_full(db: &dyn Db, name: &str, args: &Map<String, Value>) -> McpResult<ToolOut> {
    call_by(db, name, args, &super::audit::Caller::via("direct"))
}

/// X17 (P1): [`call_full`] for `caller`, written to the backend's audit
/// file (when it has one) with the outcome, the row count and the queued
/// proposal — never row values.
pub fn call_by(
    db: &dyn Db,
    name: &str,
    args: &Map<String, Value>,
    caller: &super::audit::Caller,
) -> McpResult<ToolOut> {
    let started = std::time::Instant::now();
    let (out, rows) = call_checked(db, name, args);
    if let Some(log) = db.audit() {
        let sql = args
            .get("sql")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                args.get("statements").and_then(Value::as_array).map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(";\n")
                })
            });
        let mut e = super::audit::Entry::now(caller, name).with_sql(sql.as_deref());
        e.source = args
            .get("source")
            .and_then(Value::as_str)
            .map(str::to_owned);
        e.ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        match &out {
            Ok(o) => {
                e.rows = rows;
                e.withheld = o.withheld;
                if name == "propose_change" {
                    let v = serde_json::from_str::<Value>(&o.text).ok();
                    e.proposal = v
                        .as_ref()
                        .and_then(|v| v["proposal_id"].as_str().map(str::to_owned));
                    // X17 (P4): a note, not a refusal (the outcome stays ok).
                    e.reason = v
                        .as_ref()
                        .and_then(|v| v["session_grant_until"].as_str())
                        .map(|u| format!("session grant until {u}"));
                }
            }
            Err(err) => e = e.with_reason(&err.to_string()),
        }
        log.record(&e);
    }
    out
}

/// The tool with the privacy gate and filter, and the rows `run_query`
/// read (before the filter; for the audit only).
fn call_checked(
    db: &dyn Db,
    name: &str,
    args: &Map<String, Value>,
) -> (McpResult<ToolOut>, Option<u64>) {
    let source = args.get("source").and_then(Value::as_str);
    if let Some(s) = source
        && let Err(e) = see_gate(db, s)
    {
        return (Err(e), None);
    }
    let privacy = source.and_then(|s| source_privacy(db, s));
    if let Err(e) = privacy_gate(privacy) {
        return (Err(e), None);
    }
    let sql = args.get("sql").and_then(Value::as_str);
    let mut rows = None;
    let out = call_inner(db, name, args)
        .map(|o| {
            if name == "run_query" {
                rows = serde_json::from_str::<Value>(&o.text)
                    .ok()
                    .and_then(|v| v["row_count"].as_u64());
            }
            privacy_filter(privacy, name, sql, o)
        })
        // Reviews #5, H18: errors echo row values (`invalid input syntax …:
        // "<value>"`); without rows allowed, the database's text stays here.
        .map_err(|e| {
            if privacy.is_some_and(|p| !p.rows()) {
                e.without_values()
            } else {
                e
            }
        });
    (out, rows)
}

/// One `list_sources` entry. X12 added `id`, `server` and (databases of a
/// server source) `parent`; older fields keep their names and meaning.
fn source_json(s: &SourceInfo) -> Value {
    let mut v = json!({
        "name": s.name,
        "id": s.id,
        "engine": s.engine,
        "database": s.database,
        "group": s.group,
        "read_only": s.read_only,
        "access": s.access,
        "ai_privacy": s.privacy.key(),
        "agent_may": s.agent_act().key(),
        "server": s.server,
    });
    if let Some(p) = &s.parent {
        v["parent"] = json!(p);
    }
    // X17 (P4): `agent_may` is raised for a while; say until when.
    if let Some(g) = s.grant_in_use() {
        v["agent_may_until"] = json!(g.until_label());
    }
    v
}

/// `list_sources`: every source; X12: a server source is followed by its
/// databases (`<server> / <db>`, usable as `source` in every tool) and says
/// how many it has, or why they could not be listed (`databases_error`).
/// A database listed twice (opened in the app and listed by its server)
/// appears once. X15 (C1): only the databases the server source shows
/// (`databases` counts them; `hidden` = how many more the server has).
fn list_sources(db: &dyn Db) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |out: &mut Vec<Value>, v: Value, name: &str| {
        if seen.insert(name.to_owned()) {
            out.push(v);
        }
    };
    let sources = db.sources();
    let shows = |server: &str, c: &SourceInfo| {
        sources
            .iter()
            .find(|s| s.name == server)
            .and_then(|s| s.shown.as_ref())
            .is_none_or(|v| v.contains(&c.database))
    };
    // X17 (P2): `on_request` and `hidden` sources (and their databases)
    // are left out.
    for s in sources.iter().filter(|s| s.see.listed()) {
        let mut v = source_json(s);
        if let Some(server) = &s.parent {
            if shows(server, s) {
                push(&mut out, v, &s.name);
            }
            continue;
        }
        if !s.server {
            push(&mut out, v, &s.name);
            continue;
        }
        match db.databases(&s.name) {
            Ok(children) => {
                let (shown, hidden): (Vec<SourceInfo>, Vec<SourceInfo>) =
                    children.into_iter().partition(|c| shows(&s.name, c));
                v["databases"] = json!(shown.len());
                if !hidden.is_empty() {
                    v["hidden"] = json!(hidden.len());
                }
                push(&mut out, v, &s.name);
                for c in shown.iter().filter(|c| c.see.listed()) {
                    push(&mut out, source_json(c), &c.name);
                }
            }
            Err(e) => {
                v["databases_error"] = json!(e.to_string());
                push(&mut out, v, &s.name);
            }
        }
    }
    out
}

fn call_inner(db: &dyn Db, name: &str, args: &Map<String, Value>) -> McpResult<ToolOut> {
    let pretty = |v: Value| serde_json::to_string_pretty(&v).unwrap_or_default();
    match name {
        "list_sources" => {
            let list = list_sources(db);
            let n = list.len();
            Ok(ToolOut::new(
                pretty(Value::Array(list)),
                plural(n, "source"),
            ))
        }
        "list_tables" => {
            let source = arg(args, "source")?;
            let schema = args.get("schema").and_then(Value::as_str);
            let tables = db.tables(source)?;
            let picked: Vec<&TableInfo> = tables
                .iter()
                .filter(|t| schema.is_none_or(|s| t.schema.eq_ignore_ascii_case(s)))
                .collect();
            let n = picked.len();
            Ok(ToolOut::new(
                pretty(Value::Array(
                    picked
                        .into_iter()
                        .map(|t| {
                            json!({
                                "schema": t.schema,
                                "name": t.name,
                                "kind": t.kind,
                                "row_estimate": t.row_estimate,
                                "columns": t.columns.len(),
                            })
                        })
                        .collect(),
                )),
                plural(n, "table"),
            ))
        }
        "describe_table" => {
            let source = arg(args, "source")?;
            let table = arg(args, "table")?;
            let tables = db.tables(source)?;
            let t = find_table(&tables, table)
                .ok_or_else(|| format!("no table `{table}` in {source}"))?;
            Ok(ToolOut::new(
                pretty(describe(t)),
                format!(
                    "{}.{}: {}",
                    t.schema,
                    t.name,
                    plural(t.columns.len(), "column")
                ),
            ))
        }
        "run_query" => {
            let source = arg(args, "source")?;
            let sql = arg(args, "sql")?;
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .map(|n| (n as usize).clamp(1, MAX_LIMIT))
                .unwrap_or(DEFAULT_LIMIT);
            let st = check_read_only(db.dialect(source)?, sql)?;
            let page = db.query(source, &st, limit).map_err(db_error)?;
            let v = page_json(&page, limit);
            let n = v["row_count"].as_u64().unwrap_or(0) as usize;
            let more = v["truncated"].as_bool().unwrap_or(false);
            // Compact: rows can be many.
            Ok(ToolOut {
                text: v.to_string(),
                summary: format!(
                    "{}{}",
                    plural(n, "row"),
                    if more {
                        " (stopped reading at the limit)"
                    } else {
                        ""
                    }
                ),
                rows: Some(shown_rows(&page)),
                withheld: false,
            })
        }
        "explain" => {
            let source = arg(args, "source")?;
            let sql = arg(args, "sql")?;
            let d = db.dialect(source)?;
            let st = check_read_only(d, sql)?;
            let plan_sql = d
                .explain(&st, false)
                .ok_or_else(|| format!("{} has no EXPLAIN here", d.name()))?;
            let page = db.query(source, &plan_sql, MAX_LIMIT).map_err(db_error)?;
            let text: Vec<String> = page
                .rows
                .iter()
                .map(|r| {
                    r.cells()
                        .map(|c| c.map_or_else(|| "NULL".into(), std::borrow::Cow::into_owned))
                        .collect::<Vec<_>>()
                        .join(" | ")
                })
                .collect();
            let n = text.len();
            Ok(ToolOut::new(
                text.join("\n"),
                format!("plan, {}", plural(n, "line")),
            ))
        }
        "get_erd" => {
            let source = arg(args, "source")?;
            let tables = db.tables(source)?;
            let schema = args
                .get("schema")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .or_else(|| main_schema(&tables));
            let v = erd_json(&tables, schema.as_deref());
            let summary = format!(
                "{}, {}",
                plural(v["tables"].as_array().map_or(0, Vec::len), "table"),
                plural(v["relations"].as_array().map_or(0, Vec::len), "relation")
            );
            Ok(ToolOut::new(pretty(v), summary))
        }
        "propose_change" => {
            let source = arg(args, "source")?;
            let reason = arg(args, "reason")?;
            let statements: Vec<String> = args
                .get("statements")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let info = db
                .source_info(source)
                .ok_or_else(|| unknown_source(db, source))?;
            let store = db
                .proposals()
                .ok_or("this server has no proposal inbox: run DBreak and turn on Settings → MCP → HTTP server")?;
            let d = db.dialect(source)?;
            // X17 (P2): the agent's ceiling, never above the access mode.
            let act = info.agent_act();
            let capped = act < AgentAct::of_access(info.mode);
            if act == AgentAct::Read && capped {
                return Err(format!(
                    "refused: agents may only read `{}` in DBreak (the agent limit is `read`: set in the source settings, or for this client in Settings → MCP → Clients)",
                    info.name
                )
                .into());
            }
            let classified = super::proposals::classify(d, act.as_access(), &statements)
                .map_err(|e| -> super::McpError {
                    if capped && e.to_string().contains(" is DDL and ") {
                        format!(
                            "refused: agents may propose DML only on `{}` (the agent limit is `{}`: set in the source settings, or for this client in Settings → MCP → Clients)",
                            info.name,
                            act.key()
                        )
                        .into()
                    } else {
                        e
                    }
                })?;
            let p = store.submit(&info.name, classified, reason, "mcp")?;
            let (ddl, dml) = (
                p.count(super::proposals::StmtKind::Ddl),
                p.count(super::proposals::StmtKind::Dml),
            );
            // X17 (P4): the reply and the audit line say when a session
            // grant let it through.
            let grant_until = info.grant_in_use().map(McpGrant::until_label);
            let granted = grant_until
                .as_ref()
                .map(|u| format!(" (session grant until {u})"))
                .unwrap_or_default();
            let mut reply = json!({
                "proposal_id": p.id,
                "status": "pending",
                "open_in_app": true,
                "ddl_statements": ddl,
                "dml_statements": dml,
                "note": "Nothing ran. The user reviews it in DBreak (Proposed changes) and applies or discards it.",
            });
            if let Some(u) = &grant_until {
                reply["session_grant_until"] = json!(u);
            }
            Ok(ToolOut::new(
                pretty(reply),
                format!(
                    "proposal {}: {ddl} DDL, {dml} DML, pending review{granted}",
                    p.id
                ),
            ))
        }
        "get_proposal" => {
            let id = arg(args, "proposal_id")?;
            let store = db.proposals().ok_or("this server has no proposal inbox")?;
            let p = store.get(id).ok_or_else(|| format!("no proposal `{id}`"))?;
            // Review #37: the failed-Apply error is a database message and
            // follows the source's AI privacy like every other tool.
            let info = db.source_info(&p.source);
            // Hidden from this caller, or a source that no longer resolves.
            if info.as_ref().is_none_or(|i| i.see == AgentSee::Hidden) {
                return Err(format!("no proposal `{id}`").into());
            }
            let privacy = info.map(|i| i.privacy);
            if privacy == Some(AiPrivacy::Nothing) {
                return Err(format!(
                    "refused: `{}` shares nothing with AI (privacy `nothing`)",
                    p.source
                )
                .into());
            }
            let mut v = p.status_json();
            if privacy.is_none_or(|pr| !pr.rows())
                && let Some(e) = v.get_mut("error")
                && let Some(t) = e.as_str()
            {
                *e = Value::String(crate::sql::withheld_error(t));
            }
            Ok(ToolOut::new(
                pretty(v),
                format!("proposal {}: {}", p.id, p.status.label()),
            ))
        }
        other => Err(format!("unknown tool `{other}`").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::{Column, ColumnInfo, ConstraintInfo};
    use dbreak_core::model::ConstraintKind;
    use std::sync::Mutex;

    /// A fake database that records what it was asked to run.
    struct Fake {
        ran: Mutex<Vec<String>>,
        store: crate::mcp::proposals::ProposalStore,
    }

    fn menu() -> Vec<TableInfo> {
        let col = |n: &str, t: &str, pk: bool| ColumnInfo {
            name: n.into(),
            data_type: t.into(),
            is_pk: pk,
            ..Default::default()
        };
        vec![
            TableInfo {
                schema: "public".into(),
                name: "menu".into(),
                kind: "TABLE".into(),
                columns: vec![col("id", "integer", true), col("name", "text", false)],
                constraints: vec![ConstraintInfo {
                    name: "menu_pkey".into(),
                    kind: ConstraintKind::Primary,
                    columns: vec!["id".into()],
                    ..Default::default()
                }],
                ..Default::default()
            },
            TableInfo {
                schema: "public".into(),
                name: "orders".into(),
                kind: "TABLE".into(),
                columns: vec![col("id", "integer", true), col("menu_id", "integer", false)],
                constraints: vec![ConstraintInfo {
                    name: "orders_menu_id_fkey".into(),
                    kind: ConstraintKind::Foreign,
                    columns: vec!["menu_id".into()],
                    ref_table: Some(("public".into(), "menu".into())),
                    ref_columns: vec!["id".into()],
                    ..Default::default()
                }],
                ..Default::default()
            },
        ]
    }

    impl Db for Fake {
        fn sources(&self) -> Vec<SourceInfo> {
            vec![
                SourceInfo {
                    name: "shop".into(),
                    id: "shop".into(),
                    server: false,
                    parent: None,
                    engine: "PostgreSQL",
                    database: "shop".into(),
                    group: "prod".into(),
                    read_only: true,
                    access: "read-only".into(),
                    mode: crate::workspace::AccessMode::ReadOnly,
                    privacy: AiPrivacy::SchemaAndSamples,
                    see: AgentSee::Listed,
                    act: AgentAct::ProposeDdl,
                    granted: None,
                    shown: None,
                },
                SourceInfo {
                    name: "dev".into(),
                    id: "dev".into(),
                    server: false,
                    parent: None,
                    engine: "PostgreSQL",
                    database: "dev".into(),
                    group: "dev".into(),
                    read_only: false,
                    access: "full".into(),
                    mode: crate::workspace::AccessMode::Full,
                    privacy: AiPrivacy::SchemaAndSamples,
                    see: AgentSee::Listed,
                    act: AgentAct::ProposeDdl,
                    granted: None,
                    shown: None,
                },
                SourceInfo {
                    name: "prod".into(),
                    id: "prod".into(),
                    server: false,
                    parent: None,
                    engine: "PostgreSQL",
                    database: "prod".into(),
                    group: "prod".into(),
                    read_only: true,
                    access: "read-only".into(),
                    mode: crate::workspace::AccessMode::ReadOnly,
                    privacy: AiPrivacy::SchemaOnly,
                    see: AgentSee::Listed,
                    act: AgentAct::ProposeDdl,
                    granted: None,
                    shown: None,
                },
                SourceInfo {
                    name: "secret".into(),
                    id: "secret".into(),
                    server: false,
                    parent: None,
                    engine: "PostgreSQL",
                    database: "secret".into(),
                    group: "prod".into(),
                    read_only: true,
                    access: "read-only".into(),
                    mode: crate::workspace::AccessMode::ReadOnly,
                    privacy: AiPrivacy::Nothing,
                    see: AgentSee::Listed,
                    act: AgentAct::ProposeDdl,
                    granted: None,
                    shown: None,
                },
            ]
        }
        fn proposals(&self) -> Option<&crate::mcp::proposals::ProposalStore> {
            Some(&self.store)
        }
        fn dialect(&self, source: &str) -> McpResult<&'static dyn Dialect> {
            // Like the backend: names match ignoring ASCII case.
            if matches!(
                source.to_ascii_lowercase().as_str(),
                "shop" | "prod" | "secret" | "dev"
            ) {
                Ok(crate::driver::dialect(crate::workspace::Kind::Postgres))
            } else {
                Err(format!("no data source `{source}`").into())
            }
        }
        fn tables(&self, _source: &str) -> McpResult<Vec<TableInfo>> {
            Ok(menu())
        }
        fn query(&self, _source: &str, sql: &str, limit: usize) -> McpResult<Page> {
            self.ran.lock().unwrap().push(sql.to_owned());
            if sql.contains("cast(") {
                return Err("invalid input syntax for type integer: \"123-45-6789\"".into());
            }
            let d = crate::driver::dialect(crate::workspace::Kind::Postgres);
            let rows: Vec<Vec<Option<String>>> = (0..limit + 1)
                .map(|i| {
                    vec![
                        Some(i.to_string()),
                        if i == 0 { None } else { Some("x".into()) },
                    ]
                })
                .collect();
            Ok(Page {
                columns: vec![Column::new("id", "int4", d), Column::new("name", "text", d)],
                total: rows.len(),
                rows: rows.into(),
                offset: 0,
                page_size: limit,
                precise: true,
            })
        }
    }

    fn fake() -> Fake {
        Fake {
            ran: Mutex::new(Vec::new()),
            store: crate::mcp::proposals::ProposalStore::memory(),
        }
    }

    fn args(v: Value) -> Map<String, Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn privacy_policy_at_the_tool_boundary() {
        let db = fake();
        let q = |source: &str| {
            call_full(
                &db,
                "run_query",
                &args(json!({"source": source, "sql": "select id, name from menu", "limit": 3})),
            )
        };
        // schema_and_samples: rows reach the model.
        let open = q("shop").unwrap();
        assert!(!open.withheld);
        let v: Value = serde_json::from_str(&open.text).unwrap();
        assert_eq!(v["rows"].as_array().unwrap().len(), 3);
        // schema_only: columns only (no rows, no row count, review #31);
        // the card keeps the rows.
        let only = q("prod").unwrap();
        assert!(only.withheld);
        let v: Value = serde_json::from_str(&only.text).unwrap();
        assert!(v.get("rows").is_none());
        assert!(v.get("row_count").is_none(), "{v}");
        assert!(v.get("truncated").is_none(), "{v}");
        assert_eq!(v["columns"][1]["name"], "name");
        assert_eq!(v["rows_withheld"], true);
        assert!(!only.text.contains("\"x\""), "{}", only.text);
        assert_eq!(only.rows.as_ref().unwrap().rows.len(), 4);
        // schema_only still allows the schema.
        assert!(
            call(
                &db,
                "describe_table",
                &args(json!({"source": "prod", "table": "menu"}))
            )
            .is_ok()
        );
        // nothing: every tool refuses, before the database is asked.
        let ran = db.ran.lock().unwrap().len();
        for (tool, a) in [
            ("list_tables", json!({"source": "secret"})),
            (
                "describe_table",
                json!({"source": "secret", "table": "menu"}),
            ),
            ("run_query", json!({"source": "secret", "sql": "select 1"})),
            ("explain", json!({"source": "secret", "sql": "select 1"})),
            ("get_erd", json!({"source": "secret"})),
        ] {
            let e = call(&db, tool, &args(a)).unwrap_err().to_string();
            assert!(e.contains("privacy"), "{tool}: {e}");
        }
        assert_eq!(db.ran.lock().unwrap().len(), ran);
        // Review #1: another spelling of the name still gets the policy
        // (the backend resolves names ignoring case).
        for spelling in ["SECRET", "Secret"] {
            let e = call(
                &db,
                "run_query",
                &args(json!({"source": spelling, "sql": "select 1"})),
            )
            .unwrap_err()
            .to_string();
            assert!(e.contains("privacy"), "{spelling}: {e}");
        }
        let only = q("PROD").unwrap();
        assert!(only.withheld, "{}", only.text);
        assert!(!only.text.contains("\"x\""), "{}", only.text);
        assert_eq!(db.ran.lock().unwrap().len(), ran + 1);
        // Review #5: an error echoing a value keeps it under schema_only.
        let cast = |source: &str| {
            call(
                &db,
                "run_query",
                &args(json!({"source": source, "sql": "select cast(name as int) from menu"})),
            )
            .unwrap_err()
            .to_string()
        };
        assert!(!cast("prod").contains("123-45"), "{}", cast("prod"));
        assert!(cast("shop").contains("123-45"));
        // Review #4: the schema resource has the same gate.
        assert!(
            schema_resource(&db, "secret")
                .unwrap_err()
                .to_string()
                .contains("privacy")
        );
        assert!(
            schema_resource(&db, "Secret")
                .unwrap_err()
                .to_string()
                .contains("privacy")
        );
        assert!(schema_resource(&db, "prod").unwrap().contains("menu"));
        // list_sources says which policy each source has.
        let list: Value =
            serde_json::from_str(&call(&db, "list_sources", &Map::new()).unwrap()).unwrap();
        assert_eq!(list[2]["ai_privacy"], "schema_only");
        assert_eq!(list[3]["ai_privacy"], "nothing");
        // Review #67: plans keep their shape, not the planner's estimates.
        let plan =
            "Seq Scan on users  (cost=0.00..35.50 rows=1 width=4)\n  Filter: (email = 'x'::text)";
        let out = ToolOut::new(plan.into(), "plan".into());
        let text = privacy_filter(Some(AiPrivacy::SchemaOnly), "explain", None, out).text;
        assert_eq!(
            text,
            "Seq Scan on users  (cost=? rows=? width=?)\n  Filter: (email = 'x'::text)"
        );
        let out = ToolOut::new(plan.into(), "plan".into());
        assert_eq!(
            privacy_filter(Some(AiPrivacy::SchemaAndSamples), "explain", None, out).text,
            plan
        );
    }

    #[test]
    fn schema_only_withholds_pivot_column_names() {
        let text = json!({
            "columns": [{"name": "alice", "type": "int"}, {"name": "bob", "type": "int"}],
            "rows": [[1, 2]],
            "row_count": 1,
            "truncated": false,
        })
        .to_string();
        let pivot = "select * from pay pivot (sum(amount) for who in ('alice', 'bob'))";
        let out = privacy_filter(
            Some(AiPrivacy::SchemaOnly),
            "run_query",
            Some(pivot),
            ToolOut::new(text.clone(), String::new()),
        );
        let v: Value = serde_json::from_str(&out.text).unwrap();
        assert!(!out.text.contains("alice"), "{}", out.text);
        assert_eq!(v["column_count"], 2);
        assert_eq!(v["columns_withheld"], true);
        assert!(v.get("row_count").is_none());
        // Review #9: DuckDB's PIVOT_WIDER alias.
        let out = privacy_filter(
            Some(AiPrivacy::SchemaOnly),
            "run_query",
            Some("select * from (pivot_wider pay on who using sum(amount))"),
            ToolOut::new(text.clone(), String::new()),
        );
        assert!(!out.text.contains("alice"), "{}", out.text);
        // Without PIVOT the column names stay.
        let plain = privacy_filter(
            Some(AiPrivacy::SchemaOnly),
            "run_query",
            Some("select alice, bob from pay"),
            ToolOut::new(text, String::new()),
        );
        assert!(plain.text.contains("alice"));
        assert!(!plain.text.contains("columns_withheld"));
    }

    #[test]
    fn tool_schemas_are_objects_with_required_fields() {
        let defs = tool_defs();
        let names: Vec<&str> = defs.iter().map(|d| d.name).collect();
        assert_eq!(
            names,
            [
                "list_sources",
                "list_tables",
                "describe_table",
                "run_query",
                "explain",
                "propose_change",
                "get_proposal",
                "get_erd"
            ]
        );
        for d in &defs {
            assert_eq!(d.schema["type"], "object", "{}", d.name);
            let props = d.schema["properties"].as_object().unwrap();
            for r in d.schema["required"].as_array().into_iter().flatten() {
                assert!(props.contains_key(r.as_str().unwrap()), "{}: {r}", d.name);
            }
            if !matches!(d.name, "list_sources" | "get_proposal") {
                assert!(props.contains_key("source"), "{}", d.name);
            }
        }
        let rq = defs.iter().find(|d| d.name == "run_query").unwrap();
        assert_eq!(rq.schema["properties"]["limit"]["default"], DEFAULT_LIMIT);
    }

    #[test]
    fn read_only_check_allows_reads_only() {
        let d = crate::driver::dialect(crate::workspace::Kind::Postgres);
        for ok in [
            "select * from menu",
            "  with t as (select 1) select * from t;",
            "explain select * from orders",
            "select 'please delete me' as note",
            "-- just looking\nselect 1",
            "values (1), (2)",
            "show search_path",
        ] {
            assert!(check_read_only(d, ok).is_ok(), "{ok}");
        }
        for bad in [
            "delete from orders",
            "update menu set price = 0",
            "insert into menu (name) values ('x')",
            "drop table menu",
            "select 1; delete from orders",
            "with gone as (delete from orders returning *) select * from gone",
            "select * into backup from menu",
            "select * from menu for update",
            "explain analyze delete from orders",
            "explain analyze select 1",
            "/* select */ truncate orders",
            "set default_transaction_read_only = off",
            // Review #3: session changes hidden inside a SELECT.
            "select set_config('default_transaction_read_only', 'off', false)",
            "select \"set_config\"('default_transaction_read_only', 'off', false)",
            "select pg_catalog.SET_CONFIG('transaction_read_only', 'off', true)",
            "select 1 /*!50000 into outfile '/tmp/x' */",
            // Review #6 / #66: MariaDB executable comments.
            "select 1 /*M!100000 into outfile '/tmp/x' */",
            "select 1 /*m! into dumpfile '/tmp/x' */",
            // Review #2: `$` inside a name, an unterminated dollar-quote.
            "select 1 as a$b$ where false; commit; set default_transaction_read_only = off; commit; delete from t",
            "with x as (select 1 as a$b$) delete from t",
            "select $q$ ; delete from t",
            // Review #6: file readers.
            "select * from read_text('/home/u/.ssh/id_rsa')",
            "select load_file('/etc/passwd')",
            "select pg_read_file('pg_hba.conf')",
            // Review v0.2 #4: names spelled with U& escapes, side effects a
            // read-only transaction does not stop.
            "select U&\"pg\\005Fread\\005Ffile\"('/etc/passwd')",
            "select dblink_exec('dbname=x', 'delete from t')",
            "select pg_terminate_backend(123)",
            "select \"pg_cancel_backend\" (123)",
            "select query_to_xml('delete from t returning *', true, true, '')",
            "begin",
            "",
            "  ;  ",
        ] {
            assert!(
                check_read_only(d, bad).is_err(),
                "{bad:?} should be refused"
            );
        }
    }

    #[test]
    fn duckdb_file_scans_are_refused() {
        let d = crate::driver::dialect(crate::workspace::Kind::Duckdb);
        for bad in [
            "select * from '/home/u/.aws/credentials'",
            "select * from \"~/secrets.csv\"",
            "from 'data.parquet'",
            "select * from t join 'x.csv' using (id)",
            // Review #8: a comment between FROM and the path.
            "select * from /**/ '~/.claude.json'",
            "select * from -- x\n'~/x.csv'",
            "select * from 'creds'",
            "select * from t, '~/x.csv'",
            // Review #40.
            "table 'creds'",
            "select * from t where a in (select x from u, '~/x.csv')",
            "select * from t where a in ('a.b', 'c.d') and b in (select 1 from '~/x')",
            "select * from ('/x/secrets.csv' cross join range(1))",
            "select * from (( '/x/secrets.csv' cross join range(1)))",
            "select * from t, ('~/x.csv' cross join range(1))",
            "select * from t, lateral ('~/x.csv' cross join range(1))",
            "pivot ('~/x.csv' cross join range(1)) on a",
            "pivot 'x.csv' on a",
            "select 1 from t: 'x.csv'",
            "select 1 from t: ('x.csv' cross join range(1))",
            // A name DuckDB takes for a file when there is no such table.
            "select * from secrets.csv",
            "from secrets.csv",
            "table secrets.parquet",
            "describe secrets.csv",
            "select * from \"my secrets\" . csv",
            "select * from secrets.\"csv\"",
            "select * from range(1) t, a.json.gz",
            "select 'a', 'b.c' from t where x in ('a.b', 'c.d') union all from secrets.csv",
            "describe 'creds'",
            "with a as (table 'x.csv') select * from a",
            "select * from glob ('~/**')",
            "select * from \"glob\"('*')",
            "select * from parquet_metadata('~/x.parquet')",
            "select * from parquet_schema('x.parquet')",
        ] {
            assert!(
                check_read_only(d, bad).is_err(),
                "{bad:?} should be refused"
            );
        }
        for ok in [
            "select * from cafe_sales",
            "select * from \"main\".\"Cafe Sales\"",
            "select 'from a.csv' as note",
            "select * from (select 'a.csv' as f) t where f in ('a.csv', 'b.csv')",
            "select concat('a.csv', ('b.csv' || 'x')) from t",
            "select coalesce(x, 'n.a'), 'b.c', {'k': 'v.w'}, ['a.b', 'c.d'] from t",
            "select t.json, t.csv from main.orders t where t.json = 'a.b' order by t.csv",
            "select * from a join b on a.json = b.json and b.host = 'x.io'",
            "select * from t where name glob 'a*'",
            "select 'a', 'b' from t -- from 'x.csv'",
        ] {
            assert!(check_read_only(d, ok).is_ok(), "{ok:?}");
        }
    }

    #[test]
    fn run_query_refuses_writes_before_reaching_the_database() {
        let db = fake();
        let e = call(
            &db,
            "run_query",
            &args(json!({"source": "shop", "sql": "delete from orders"})),
        )
        .unwrap_err()
        .to_string();
        assert!(e.starts_with("refused"), "{e}");
        let e = call(
            &db,
            "run_query",
            &args(json!({"source": "shop", "sql": "select 1; drop table menu"})),
        )
        .unwrap_err()
        .to_string();
        assert_eq!(e, "one statement per call");
        assert!(db.ran.lock().unwrap().is_empty(), "nothing ran");

        let out = call(
            &db,
            "run_query",
            &args(json!({"source": "shop", "sql": "select id, name from menu", "limit": 3})),
        )
        .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["row_count"], 3);
        assert_eq!(v["truncated"], true);
        assert_eq!(v["applied_limit"], 3);
        assert!(v["limit_method"].as_str().unwrap().contains("as written"));
        assert_eq!(v["rows"][0][1], Value::Null);
        assert_eq!(v["columns"][1]["name"], "name");
        assert_eq!(
            db.ran.lock().unwrap().as_slice(),
            ["select id, name from menu"]
        );
    }

    #[test]
    fn describe_erd_and_errors() {
        let db = fake();
        let v: Value = serde_json::from_str(
            &call(
                &db,
                "describe_table",
                &args(json!({"source": "shop", "table": "public.orders"})),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(v["constraints"][0]["references"], "public.menu");
        assert_eq!(v["columns"][0]["primary_key"], true);
        let v: Value =
            serde_json::from_str(&call(&db, "get_erd", &args(json!({"source": "shop"}))).unwrap())
                .unwrap();
        assert_eq!(v["relations"][0]["from"], "public.orders");
        assert_eq!(v["relations"][0]["to"], "public.menu");
        assert_eq!(v["relations"][0]["cardinality"], "many-to-one");
        let v: Value =
            serde_json::from_str(&call(&db, "list_sources", &Map::new()).unwrap()).unwrap();
        assert_eq!(v[0]["group"], "prod");
        assert!(
            call(
                &db,
                "describe_table",
                &args(json!({"source": "shop", "table": "nope"}))
            )
            .is_err()
        );
        assert!(
            call(
                &db,
                "run_query",
                &args(json!({"source": "other", "sql": "select 1"}))
            )
            .is_err()
        );
        assert!(
            call(&db, "list_tables", &Map::new())
                .unwrap_err()
                .to_string()
                .contains("`source`")
        );
        assert!(call(&db, "drop_everything", &Map::new()).is_err());
        let text = call(
            &db,
            "explain",
            &args(json!({"source": "shop", "sql": "select * from menu"})),
        )
        .unwrap();
        assert!(!text.is_empty());
        assert!(
            db.ran.lock().unwrap()[0]
                .to_ascii_lowercase()
                .starts_with("explain")
        );
    }

    #[test]
    fn agent_rows_reach_the_model_only_when_sharing_is_on() {
        // Review W2: "share sample rows" off keeps run_query rows from the
        // model (column names + row count), but the card still has them.
        use crate::ai::agent::ToolExec;
        use crate::mcp::agent::AgentTools;
        let t = AgentTools {
            db: std::sync::Arc::new(fake()),
            source: "shop".into(),
            share_rows: false,
            via: "assistant",
        };
        let o = t.call(
            "run_query",
            &json!({"sql": "select id, name from menu", "limit": 2}),
        );
        assert!(!o.is_error, "{}", o.for_model);
        let v: Value = serde_json::from_str(&o.for_model).unwrap();
        assert!(v.get("rows").is_none(), "{v}");
        assert_eq!(v["rows_withheld"], true);
        assert_eq!(v["row_count"], 2);
        assert_eq!(v["columns"].as_array().map(Vec::len), Some(2));
        assert!(o.withheld);
        // The card keeps the rows the model did not get.
        assert!(!o.shown.as_ref().unwrap().rows.is_empty());
        // Other tools are untouched.
        let o = t.call("list_tables", &json!({}));
        assert!(!o.withheld && !o.is_error, "{}", o.for_model);
    }

    #[test]
    fn agent_tools_are_the_mcp_tools_bound_to_one_source() {
        use crate::ai::agent::ToolExec;
        use crate::mcp::agent::{AgentTools, agent_specs};
        let specs = agent_specs();
        let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "list_tables",
                "describe_table",
                "run_query",
                "explain",
                "propose_change",
                "get_erd"
            ]
        );
        for s in &specs {
            assert!(s.schema["properties"].get("source").is_none(), "{}", s.name);
            assert!(
                !s.schema["required"]
                    .as_array()
                    .is_some_and(|r| r.iter().any(|v| v == "source"))
            );
        }
        let db = std::sync::Arc::new(fake());
        let t = AgentTools {
            db: db.clone(),
            source: "shop".into(),
            share_rows: true,
            via: "assistant",
        };
        // The model cannot pick another source: `source` is overwritten.
        let o = t.call(
            "run_query",
            &json!({"sql": "select id, name from menu", "limit": 2, "source": "other"}),
        );
        assert!(!o.is_error, "{}", o.for_model);
        assert_eq!(o.summary, "2 rows (stopped reading at the limit)");
        assert_eq!(o.shown.as_ref().unwrap().columns, ["id", "name"]);
        let o = t.call("run_query", &json!({"sql": "delete from orders"}));
        assert!(o.is_error && o.for_model.starts_with("refused"));
        assert!(t.call("list_sources", &json!({})).is_error);
        assert_eq!(db.ran.lock().unwrap().len(), 1);
    }

    /// Review #37: get_proposal follows the source's AI privacy.
    #[test]
    fn get_proposal_error_follows_privacy() {
        let db = fake();
        let st = crate::mcp::proposals::classify(
            crate::driver::dialect(crate::workspace::Kind::Postgres),
            crate::workspace::AccessMode::Full,
            &["delete from users where id = 1".to_owned()],
        )
        .unwrap();
        let err =
            "duplicate key value violates unique constraint: Key (email)=(alice@corp.example)"
                .to_owned();
        for (source, refused) in [("prod", false), ("secret", true), ("dev", false)] {
            let p = db.store.submit(source, st.clone(), "why", "mcp").unwrap();
            db.store.fail(&p.id, err.clone()).unwrap();
            let r = call(&db, "get_proposal", &args(json!({"proposal_id": p.id})));
            match (source, r) {
                (_, Err(e)) => assert!(refused, "{source}: {e}"),
                ("prod", Ok(t)) => assert!(!t.contains("alice@"), "{t}"),
                (_, Ok(t)) => assert!(t.contains("alice@"), "{t}"),
            }
        }
    }

    #[test]
    fn propose_change_queues_and_never_runs() {
        let db = fake();
        let e = call(
            &db,
            "propose_change",
            &args(json!({"source": "shop", "statements": ["delete from orders where id = 1"], "reason": "cleanup"})),
        )
        .unwrap_err().to_string();
        assert!(e.contains("read-only"), "{e}");
        let out = call(
            &db,
            "propose_change",
            &args(json!({"source": "dev", "statements": ["create index i on orders (menu_id)", "update menu set name = 'x' where id = 1"], "reason": "speed up the join"})),
        )
        .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["status"], "pending");
        assert_eq!(v["open_in_app"], true);
        assert_eq!(
            (v["ddl_statements"].as_u64(), v["dml_statements"].as_u64()),
            (Some(1), Some(1))
        );
        assert!(db.ran.lock().unwrap().is_empty(), "nothing ran");
        let id = v["proposal_id"].as_str().unwrap();
        let st: Value = serde_json::from_str(
            &call(&db, "get_proposal", &args(json!({"proposal_id": id}))).unwrap(),
        )
        .unwrap();
        assert_eq!(st["status"], "pending");
        assert_eq!(st["statements"][0]["kind"], "ddl");
        db.store.discard(id).unwrap();
        let st: Value = serde_json::from_str(
            &call(&db, "get_proposal", &args(json!({"proposal_id": id}))).unwrap(),
        )
        .unwrap();
        assert_eq!(st["status"], "discarded");
        assert!(
            call(
                &db,
                "propose_change",
                &args(json!({"source": "dev", "statements": ["select 1"], "reason": "r"}))
            )
            .is_err()
        );
    }

    /// X12: two server sources (one up, one down) and an ordinary source;
    /// the app has opened `srv / a` as a source of its own.
    struct Servers;

    fn info(name: &str, server: bool, parent: Option<&str>) -> SourceInfo {
        SourceInfo {
            name: name.into(),
            id: name.replace(" / ", "/"),
            server,
            parent: parent.map(str::to_owned),
            engine: "PostgreSQL",
            database: String::new(),
            group: String::new(),
            read_only: false,
            access: "full".into(),
            mode: crate::workspace::AccessMode::Full,
            privacy: AiPrivacy::SchemaAndSamples,
            see: AgentSee::Listed,
            act: AgentAct::ProposeDdl,
            granted: None,
            shown: None,
        }
    }

    impl Db for Servers {
        fn sources(&self) -> Vec<SourceInfo> {
            vec![
                info("srv", true, None),
                info("down", true, None),
                info("shop", false, None),
                info("srv / a", false, Some("srv")),
            ]
        }
        fn databases(&self, server: &str) -> McpResult<Vec<SourceInfo>> {
            match server {
                "srv" => Ok(vec![
                    info("srv / a", false, Some("srv")),
                    info("srv / b", false, Some("srv")),
                ]),
                _ => Err("cannot connect: connection refused".into()),
            }
        }
        fn dialect(&self, _s: &str) -> McpResult<&'static dyn Dialect> {
            Ok(crate::driver::dialect(crate::workspace::Kind::Postgres))
        }
        fn tables(&self, _s: &str) -> McpResult<Vec<TableInfo>> {
            Ok(Vec::new())
        }
        fn query(&self, _s: &str, _sql: &str, _limit: usize) -> McpResult<Page> {
            Err("no rows here".into())
        }
    }

    /// X15 (C1): a server source that shows `b` and `c` of `a`, `b`, `c`;
    /// the app has opened `a` (hidden since).
    struct Filtered;

    fn db_info(db: &str) -> SourceInfo {
        let mut i = info(&format!("srv / {db}"), false, Some("srv"));
        i.database = db.into();
        i
    }

    impl Db for Filtered {
        fn sources(&self) -> Vec<SourceInfo> {
            let mut srv = info("srv", true, None);
            srv.shown = Some(vec!["b".into(), "c".into()]);
            vec![srv, db_info("a")]
        }
        fn databases(&self, _server: &str) -> McpResult<Vec<SourceInfo>> {
            Ok(["a", "b", "c"].map(db_info).to_vec())
        }
        fn dialect(&self, _s: &str) -> McpResult<&'static dyn Dialect> {
            Ok(crate::driver::dialect(crate::workspace::Kind::Postgres))
        }
        fn tables(&self, _s: &str) -> McpResult<Vec<TableInfo>> {
            Ok(Vec::new())
        }
        fn query(&self, _s: &str, _sql: &str, _limit: usize) -> McpResult<Page> {
            Err("no rows here".into())
        }
    }

    #[test]
    fn list_sources_leaves_out_the_hidden_databases_and_counts_them() {
        let out = call(&Filtered, "list_sources", &Map::new()).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let names: Vec<&str> = v
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["srv", "srv / b", "srv / c"], "a is hidden");
        assert_eq!(v[0]["databases"], 2);
        assert_eq!(v[0]["hidden"], 1);
        // Without a filter there is no `hidden` key.
        let all = call(&Servers, "list_sources", &Map::new()).unwrap();
        let all: Value = serde_json::from_str(&all).unwrap();
        assert!(all[0].get("hidden").is_none(), "{}", all[0]);
    }

    #[test]
    fn list_sources_lists_the_databases_of_server_sources() {
        let out = call(&Servers, "list_sources", &Map::new()).unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let names: Vec<&str> = v
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap())
            .collect();
        // Each database right after its server, once (the app-opened `a`
        // is not listed twice).
        assert_eq!(names, ["srv", "srv / a", "srv / b", "down", "shop"]);
        assert_eq!(v[0]["server"], true);
        assert_eq!(v[0]["databases"], 2);
        assert_eq!(v[1]["id"], "srv/a");
        assert_eq!(v[1]["parent"], "srv");
        assert_eq!(v[1]["server"], false);
        assert_eq!(v[3]["server"], true);
        assert!(
            v[3]["databases_error"]
                .as_str()
                .is_some_and(|e| e.contains("refused")),
            "{}",
            v[3]
        );
        assert!(v[3].get("databases").is_none());
        // Older fields keep their names.
        for key in [
            "name",
            "engine",
            "database",
            "group",
            "read_only",
            "access",
            "ai_privacy",
        ] {
            assert!(v[4].get(key).is_some(), "{key}");
        }
        assert!(v[4].get("parent").is_none());
    }

    /// Reviews H19, G-C2: every table position DuckDB reads a file from,
    /// and MySQL's `#` comment.
    #[test]
    fn files_and_hash_comments_are_refused() {
        let duck = crate::driver::dialect(crate::workspace::Kind::Duckdb);
        for q in [
            "table \"/tmp/x.csv\"",
            "select * from (table '/tmp/x.csv')",
            "describe '/tmp/x.csv'",
            "explain describe '/tmp/x.csv'",
            "select * from t: \"/tmp/x.csv\"",
            "select * from t : '/tmp/x.csv'",
            "select * from $$/tmp/x.csv$$",
            "select * from $a$/tmp/x.csv$a$",
            "select * from e'/tmp/x.csv'",
            "select * from (summarize 'x.csv')",
            "select * from a, 'x.csv'",
            "select * from a positional join 'x.csv'",
            "select * from query('from ''/tmp/x.csv'' ')",
            "select * from query_table('/tmp/x.csv')",
            "select * from \"read_csv\"('/tmp/x')",
        ] {
            assert!(check_read_only(duck, q).is_err(), "{q}");
        }
        for q in [
            "select * from menu where path like '/a/%' and x = '~' or y in ('a.b')",
            "select 'a/b' as p, concat('x.y') from menu",
            "select case when a = '1/2' then 'n/a' else './' end from \"menu\"",
            "select date '2026-01-01', $1 from cafe.\"specials\"",
        ] {
            assert!(check_read_only(duck, q).is_ok(), "{q}");
        }
        let my = crate::driver::dialect(crate::workspace::Kind::Mysql);
        assert!(check_read_only(my, "select 1 # '\n into outfile '/tmp/p' -- '").is_err());
    }
}
