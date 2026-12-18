//! The rmcp side: a [`ServerHandler`] over the tool layer, the stdio
//! transport (`dbreak --mcp`) and the Streamable HTTP listener on
//! `127.0.0.1:<port>` that the app can switch on.

use super::McpResult;
use std::convert::Infallible;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use dbreak_core::text;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListResourcesResult, ListToolsResult, PaginatedRequestParams, ReadResourceRequestParams,
    ReadResourceResponse, ReadResourceResult, Resource, ResourceContents, ServerCapabilities,
    ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};
use tokio_util::sync::CancellationToken;

use super::tools::{self, Db};

/// Where each call is reported (the Output panel, or stderr when headless).
pub type LogFn = Arc<dyn Fn(String) + Send + Sync>;

#[derive(Clone)]
pub struct Server {
    db: Arc<dyn Db>,
    log: LogFn,
    /// X10: serving one agent-CLI run instead of every source.
    agent: Option<AgentRun>,
    /// X17 (P1): the audit's way in (`stdio` / `http`).
    via: &'static str,
}

/// X10: a per-run server for an agent CLI: only the agent tools, bound to
/// one source (like the in-app agent), and every full output tapped for
/// the chat's tool cards.
#[derive(Clone)]
struct AgentRun {
    tools: Arc<super::agent::AgentTools>,
    tap: Arc<Mutex<Sender<crate::ai::agent_cli::ToolRecord>>>,
}

const INSTRUCTIONS: &str = "DBreak database IDE. Read-only access to the user's data sources: \
call list_sources first, then list_tables / describe_table / get_erd to learn the schema, and \
run_query or explain with one SELECT-style statement at a time. Writes are refused: to change \
something, call propose_change; the user reviews and applies it in DBreak, and get_proposal \
tells you the outcome.";

impl Server {
    pub fn new(db: Arc<dyn Db>, log: LogFn) -> Self {
        Self {
            db,
            log,
            agent: None,
            via: "stdio",
        }
    }

    /// X17 (P1): the same server, audited as coming in over `via`.
    pub fn via(mut self, via: &'static str) -> Self {
        self.via = via;
        self
    }

    pub fn tools() -> Vec<Tool> {
        tools::tool_defs()
            .into_iter()
            .map(|d| {
                tool(
                    d.name.into(),
                    d.title.into(),
                    d.description.into(),
                    d.schema,
                )
            })
            .collect()
    }

    /// X10: the agent tools (no `source`: the run is bound to one).
    pub fn agent_tools() -> Vec<Tool> {
        let titles: std::collections::HashMap<&str, &str> = tools::tool_defs()
            .into_iter()
            .map(|d| (d.name, d.title))
            .collect();
        super::agent::agent_specs()
            .into_iter()
            .map(|s| {
                let title = titles.get(s.name.as_str()).copied().unwrap_or_default();
                tool(s.name, title.into(), s.description, s.schema)
            })
            .collect()
    }

    /// X10: run one agent tool and tap its full output.
    fn agent_call(run: &AgentRun, name: &str, args: serde_json::Value) -> McpResult<String> {
        use crate::ai::agent::ToolExec;
        let out = run.tools.call(name, &args);
        if let Ok(tx) = run.tap.lock()
            && tx
                .send(crate::ai::agent_cli::ToolRecord {
                    name: name.to_owned(),
                    input: args,
                    out: out.clone(),
                })
                .is_err()
        {
            tracing::debug!("agent CLI run ended before its tool result was shown");
        }
        if out.is_error {
            Err(out.for_model.into())
        } else {
            Ok(out.for_model)
        }
    }
}

fn tool(name: String, title: String, description: String, schema: serde_json::Value) -> Tool {
    let schema = match schema {
        serde_json::Value::Object(m) => m,
        _ => Default::default(),
    };
    // propose_change writes nothing to a database, but it does change
    // state (the inbox), so it is not marked read-only.
    let read_only = name != "propose_change";
    Tool::new(name, description, Arc::new(schema)).with_annotations(ToolAnnotations::from_raw(
        Some(title),
        Some(read_only),
        Some(false),
        Some(true),
        Some(false),
    ))
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
        .with_instructions(INSTRUCTIONS)
        .with_server_info(Implementation::new("dbreak", env!("CARGO_PKG_VERSION")))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(if self.agent.is_some() {
            Self::agent_tools()
        } else {
            Self::tools()
        }))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = request.name.to_string();
        // X17 (P1): the client's own name from its handshake, for the audit.
        let caller = crate::mcp::audit::Caller {
            via: self.via,
            client: context
                .peer
                .peer_info()
                .map(|p| text::clip(&p.client_info.name, 60).to_string()),
        };
        let args = request.arguments.unwrap_or_default();
        let db = self.db.clone();
        let started = Instant::now();
        let shown = {
            let mut parts = Vec::new();
            for k in [
                "source",
                "table",
                "schema",
                "sql",
                "limit",
                "statements",
                "reason",
                "proposal_id",
            ] {
                if let Some(v) = args.get(k) {
                    let v = v
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.to_string());
                    parts.push(format!("{k}={}", text::clip(&text::one_line(&v), 80)));
                }
            }
            parts.join(", ")
        };
        let (n, a) = (name.clone(), args.clone());
        let agent = self.agent.clone();
        let out = tokio::task::spawn_blocking(move || match agent {
            Some(run) => Self::agent_call(&run, &n, serde_json::Value::Object(a)),
            None => tools::call_by(db.as_ref(), &n, &a, &caller).map(|o| o.text),
        })
        .await
        .unwrap_or_else(|e| Err(format!("internal error: {e}").into()));
        let ms = started.elapsed().as_millis();
        match out {
            Ok(text) => {
                (self.log)(format!("mcp: {name}({shown}) · ok · {ms} ms"));
                Ok(CallToolResult::success(vec![ContentBlock::text(text)]).into())
            }
            Err(e) => {
                (self.log)(format!(
                    "mcp: {name}({shown}) · {} · {ms} ms",
                    text::clip(&text::one_line(&e.to_string()), 160)
                ));
                Ok(CallToolResult::error(vec![ContentBlock::text(e.to_string())]).into())
            }
        }
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        if self.agent.is_some() {
            return Ok(ListResourcesResult::with_all_items(Vec::new()));
        }
        Ok(ListResourcesResult::with_all_items(
            self.db
                .sources()
                .into_iter()
                // Review #4: no resource for a source whose AI privacy is
                // `nothing` (the read below refuses it too).
                .filter(|s| s.privacy != crate::workspace::AiPrivacy::Nothing)
                // X17 (P2): `on_request` / `hidden` sources are not listed.
                .filter(|s| s.see.listed())
                .map(|s| {
                    Resource::new(format!("schema://{}", s.name), format!("{} schema", s.name))
                        .with_description(format!(
                            "{} tables and columns of {} ({})",
                            s.engine, s.name, s.database
                        ))
                        .with_mime_type("text/plain")
                })
                .collect(),
        ))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let uri = request.uri.clone();
        if self.agent.is_some() {
            return Err(ErrorData::resource_not_found(
                format!("unknown resource {uri}"),
                None,
            ));
        }
        let Some(source) = uri.strip_prefix("schema://").map(str::to_owned) else {
            return Err(ErrorData::resource_not_found(
                format!("unknown resource {uri}"),
                None,
            ));
        };
        let db = self.db.clone();
        let s = source.clone();
        let text = tokio::task::spawn_blocking(move || tools::schema_resource(db.as_ref(), &s))
            .await
            .unwrap_or_else(|e| Err(e.to_string().into()))
            .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        (self.log)(format!("mcp: read {uri}"));
        Ok(ReadResourceResult::new(vec![ResourceContents::text(text, uri)]).into())
    }
}

/// `dbreak --mcp`: serve on stdin / stdout until the client hangs up, on
/// the process's one tokio runtime (`dbreak_driver::runtime()`). Tool calls
/// run on its blocking pool (`spawn_blocking`), so a slow query never holds
/// a worker that database sessions need.
pub fn run_stdio(db: Arc<dyn Db>, log: LogFn) -> McpResult<()> {
    crate::driver::runtime().block_on(async {
        // X15 (A3): idle sessions close on a timer, not at the next call.
        let sweeper = spawn_idle_sweeper(db.clone(), SWEEP_EVERY);
        let served = async {
            let running = Server::new(db, log)
                .serve(rmcp::transport::stdio())
                .await
                .map_err(|e| e.to_string())?;
            running.waiting().await.map_err(|e| e.to_string())?;
            Ok(())
        }
        .await;
        sweeper.abort();
        served
    })
}

/// X15 (A3): how often headless `dbreak --mcp` closes idle sessions.
pub const SWEEP_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

/// X15 (A3): every `every`, close the backend's idle sessions (on the
/// blocking pool: closing a session waits for its worker). Abort the task
/// to stop.
pub fn spawn_idle_sweeper(
    db: Arc<dyn Db>,
    every: std::time::Duration,
) -> tokio::task::JoinHandle<()> {
    crate::driver::runtime().spawn(async move {
        let mut tick = tokio::time::interval(every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            let db = db.clone();
            match tokio::task::spawn_blocking(move || db.close_idle()).await {
                Ok(n) if n > 0 => tracing::debug!("MCP: closed {n} idle sessions"),
                Ok(_) => {}
                Err(e) => tracing::warn!("MCP idle sweep: {e}"),
            }
        }
    })
}

/// The Streamable HTTP listener; dropping it (or [`HttpServer::stop`]) shuts it down.
pub struct HttpServer {
    pub port: u16,
    /// Ends the accept loop, every open connection and rmcp's sessions.
    stop: CancellationToken,
    /// Closed (sender dropped) once the accept loop and its connections are gone.
    done: Option<std::sync::mpsc::Receiver<()>>,
}

impl HttpServer {
    /// Listen on `127.0.0.1:port` (loopback only; `Host` checked against
    /// loopback names, browser `Origin`s refused).
    pub fn start(db: Arc<dyn Db>, port: u16, log: LogFn) -> McpResult<Self> {
        Self::serve(Server::new(db, log).via("http"), port, None)
    }

    /// X10: a server for one agent-CLI run, on a random loopback port,
    /// answering only requests that carry `Authorization: Bearer <secret>`
    /// (a fresh random secret, returned with the server). Only the agent
    /// tools, bound to `tools.source`; every full output goes to `tap`.
    /// Dropping the server ends it.
    pub fn start_agent(
        tools: Arc<super::agent::AgentTools>,
        tap: Sender<crate::ai::agent_cli::ToolRecord>,
        log: LogFn,
    ) -> McpResult<(Self, String)> {
        let bearer = new_bearer()?;
        let server = Server {
            db: tools.db.clone(),
            log,
            agent: Some(AgentRun {
                tools,
                tap: Arc::new(Mutex::new(tap)),
            }),
            // The agent tools audit themselves (`AgentTools.via`).
            via: "agent-cli",
        };
        Ok((Self::serve(server, 0, Some(bearer.clone()))?, bearer))
    }

    /// P1: the server runs as tasks on the shared runtime (no runtime of its
    /// own). What a runtime of its own gave is kept: handlers never block a
    /// worker (tool calls go to `spawn_blocking`), and stopping ends
    /// everything the server started — the accept loop, each connection
    /// (a `JoinSet`, aborted on stop) and rmcp's sessions (the config's
    /// cancellation token).
    fn serve(server: Server, port: u16, bearer: Option<String>) -> McpResult<Self> {
        use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
        use rmcp::transport::streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService,
        };

        let listener = std::net::TcpListener::bind(("127.0.0.1", port))
            .map_err(|e| format!("127.0.0.1:{port}: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let stop = CancellationToken::new();
        let (done_tx, done) = std::sync::mpsc::channel::<()>();
        let bearer = bearer.map(Arc::new);
        let config = StreamableHttpServerConfig::default()
            .enforce_origin_validation()
            .with_cancellation_token(stop.child_token());
        let cancelled = stop.clone();
        crate::driver::runtime().spawn(async move {
            // Dropped when this task ends: `stop` waits for that.
            let _done = done_tx;
            let listener = match tokio::net::TcpListener::from_std(listener) {
                Ok(l) => l,
                Err(e) => {
                    tracing::warn!("MCP HTTP listener: {e}");
                    return;
                }
            };
            let service = StreamableHttpService::new(
                move || Ok(server.clone()),
                Arc::new(LocalSessionManager::default()),
                config,
            );
            let mut conns = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    _ = cancelled.cancelled() => break,
                    // Reap finished connections so the set stays small.
                    Some(_) = conns.join_next(), if !conns.is_empty() => {}
                    r = listener.accept() => {
                        let Ok((stream, _)) = r else { continue };
                        let (service, bearer) = (service.clone(), bearer.clone());
                        let svc = hyper::service::service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                            let (service, bearer) = (service.clone(), bearer.clone());
                            async move {
                                // Review #11: our own Host / Origin check,
                                // not only rmcp's (DNS rebinding).
                                if !loopback_request(req.headers(), port) {
                                    return Ok::<_, Infallible>(forbidden());
                                }
                                if let Some(b) = bearer.as_deref()
                                    && !authorized(req.headers(), b)
                                {
                                    return Ok::<_, Infallible>(unauthorized());
                                }
                                Ok(service.handle(req).await)
                            }
                        });
                        conns.spawn(async move {
                            if let Err(e) = hyper::server::conn::http1::Builder::new()
                                .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                                .with_upgrades()
                                .await
                            {
                                tracing::debug!("MCP HTTP connection ended: {e}");
                            }
                        });
                    }
                }
            }
            // Aborts the open connections and waits until they are gone.
            conns.shutdown().await;
        });
        Ok(Self {
            port,
            stop,
            done: Some(done),
        })
    }

    pub fn stop(&mut self) {
        self.stop.cancel();
        if let Some(done) = self.done.take() {
            // The task drops its sender when it ends; a disconnect is the
            // normal answer. Bounded, so a stuck connection cannot hang the UI.
            if done.recv_timeout(STOP_WAIT) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                tracing::warn!("MCP HTTP server: still stopping after {STOP_WAIT:?}");
            }
        }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }
}

/// How long [`HttpServer::stop`] waits for the listener and connections.
const STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

/// 32 random bytes as hex.
fn new_bearer() -> McpResult<String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| format!("random: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// `Authorization: Bearer <secret>`, compared in constant time.
fn authorized(h: &hyper::HeaderMap, secret: &str) -> bool {
    let Some(got) = h
        .get(hyper::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    else {
        return false;
    };
    let (a, b) = (got.as_bytes(), secret.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A request meant for this loopback server: `Host` is `127.0.0.1`,
/// `localhost` or `[::1]` with our port, and an `Origin`, when a browser
/// sends one, is the same loopback address (a page elsewhere, or a
/// rebinding DNS name, is refused).
fn loopback_request(h: &hyper::HeaderMap, port: u16) -> bool {
    let ours = |v: &str| {
        let v = v.trim().to_ascii_lowercase();
        ["127.0.0.1", "localhost", "[::1]"]
            .iter()
            .any(|host| v == format!("{host}:{port}"))
    };
    let host_ok = h
        .get(hyper::header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(ours);
    let origin_ok = match h.get(hyper::header::ORIGIN) {
        None => true,
        Some(v) => v.to_str().ok().is_some_and(|o| {
            o.strip_prefix("http://")
                .or_else(|| o.strip_prefix("https://"))
                .is_some_and(ours)
        }),
    };
    host_ok && origin_ok
}

fn forbidden() -> hyper::Response<http_body_util::combinators::BoxBody<bytes::Bytes, Infallible>> {
    use http_body_util::BodyExt;
    let mut r = hyper::Response::new(
        http_body_util::Full::new(bytes::Bytes::from_static(b"forbidden host or origin\n")).boxed(),
    );
    *r.status_mut() = hyper::StatusCode::FORBIDDEN;
    r
}

fn unauthorized() -> hyper::Response<http_body_util::combinators::BoxBody<bytes::Bytes, Infallible>>
{
    use http_body_util::BodyExt;
    let mut r = hyper::Response::new(
        http_body_util::Full::new(bytes::Bytes::from_static(b"unauthorized\n")).boxed(),
    );
    *r.status_mut() = hyper::StatusCode::UNAUTHORIZED;
    r
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_is_marked_read_only() {
        let tools = Server::tools();
        assert_eq!(tools.len(), 8);
        for t in &tools {
            let a = t.annotations.as_ref().expect("annotations");
            assert_eq!(
                a.read_only_hint,
                Some(t.name != "propose_change"),
                "{}",
                t.name
            );
            assert_eq!(a.destructive_hint, Some(false), "{}", t.name);
            assert_eq!(t.input_schema["type"], "object");
        }
    }

    /// X10: one schema_only source with a table and two rows.
    struct OneSource;

    impl Db for OneSource {
        fn sources(&self) -> Vec<tools::SourceInfo> {
            vec![tools::SourceInfo {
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
                privacy: crate::workspace::AiPrivacy::SchemaOnly,
                see: crate::workspace::AgentSee::Listed,
                act: crate::workspace::AgentAct::ProposeDdl,
                shown: None,
            }]
        }
        fn dialect(&self, _s: &str) -> McpResult<&'static dyn crate::driver::Dialect> {
            Ok(crate::driver::dialect(crate::workspace::Kind::Postgres))
        }
        fn tables(&self, _s: &str) -> McpResult<Vec<crate::driver::TableInfo>> {
            Ok(vec![crate::driver::TableInfo {
                schema: "shop".into(),
                name: "orders".into(),
                kind: "TABLE".into(),
                ..Default::default()
            }])
        }
        fn query(&self, _s: &str, _sql: &str, limit: usize) -> McpResult<crate::driver::Page> {
            let d = crate::driver::dialect(crate::workspace::Kind::Postgres);
            let rows: Vec<Vec<Option<String>>> =
                vec![vec![Some("paid".into())], vec![Some("new".into())]];
            Ok(crate::driver::Page {
                columns: vec![crate::driver::Column::new("status", "text", d)],
                total: rows.len(),
                rows: rows.into(),
                offset: 0,
                page_size: limit,
                precise: true,
            })
        }
    }

    /// A raw HTTP/1.1 POST to the per-run server: (status, headers, body).
    fn post(
        port: u16,
        auth: Option<&str>,
        session: Option<&str>,
        body: &str,
    ) -> (u16, String, String) {
        use std::io::{Read, Write};
        let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        let mut req = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n",
            body.len()
        );
        if let Some(a) = auth {
            req.push_str(&format!("Authorization: Bearer {a}\r\n"));
        }
        if let Some(sid) = session {
            req.push_str(&format!(
                "Mcp-Session-Id: {sid}\r\nMcp-Protocol-Version: 2025-06-18\r\n"
            ));
        }
        req.push_str("\r\n");
        req.push_str(body);
        s.write_all(req.as_bytes()).unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).ok();
        let (head, rest) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
        let status = head
            .split_whitespace()
            .nth(1)
            .and_then(|c| c.parse().ok())
            .unwrap_or(0);
        (status, head.to_owned(), rest.to_owned())
    }

    fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
        head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
        })
    }

    #[test]
    fn agent_tools_have_no_source_argument() {
        let t = Server::agent_tools();
        let mut names: Vec<&str> = t.iter().map(|t| t.name.as_ref()).collect();
        let mut want = crate::mcp::agent::AGENT_TOOLS.to_vec();
        names.sort_unstable();
        want.sort_unstable();
        assert_eq!(names, want);
        for t in &t {
            assert!(
                t.input_schema
                    .get("properties")
                    .is_some_and(|p| p.get("source").is_none())
            );
        }
    }

    #[test]
    fn the_per_run_server_wants_its_bearer_and_taps_every_call() {
        let (tx, rx) = std::sync::mpsc::channel();
        let tools = Arc::new(crate::mcp::agent::AgentTools {
            db: Arc::new(OneSource),
            source: "shop".into(),
            share_rows: true,
            via: "agent-cli",
        });
        let (srv, bearer) = HttpServer::start_agent(tools, tx, Arc::new(|_| {})).unwrap();
        assert_eq!(bearer.len(), 64);
        // Review #11: another Host (DNS rebinding) or a page's Origin: 403,
        // even with the bearer.
        let raw = |extra: &str| {
            use std::io::{Read, Write};
            let mut s = std::net::TcpStream::connect(("127.0.0.1", srv.port)).unwrap();
            s.set_read_timeout(Some(std::time::Duration::from_secs(10)))
                .unwrap();
            let body = "{}";
            write!(
                s,
                "POST /mcp HTTP/1.1\r\n{extra}Authorization: Bearer {bearer}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).ok();
            out
        };
        let port = srv.port;
        assert!(raw(&format!("Host: evil.example:{port}\r\n")).starts_with("HTTP/1.1 403"));
        assert!(
            raw(&format!(
                "Host: 127.0.0.1:{port}\r\nOrigin: http://evil.example\r\n"
            ))
            .starts_with("HTTP/1.1 403")
        );
        assert!(raw("Host: 127.0.0.1:1\r\n").starts_with("HTTP/1.1 403"));
        assert!(srv.url().starts_with("http://127.0.0.1:"));
        let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;
        // No bearer, a wrong one: 401, nothing runs.
        assert_eq!(post(srv.port, None, None, init).0, 401);
        assert_eq!(post(srv.port, Some("nope"), None, init).0, 401);
        let (st, head, _) = post(srv.port, Some(&bearer), None, init);
        assert_eq!(st, 200, "{head}");
        let sid = header(&head, "mcp-session-id").map(str::to_owned);
        let sid = sid.as_deref();
        let (st, _, _) = post(
            srv.port,
            Some(&bearer),
            sid,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        );
        assert!(st == 202 || st == 200, "{st}");
        let (st, _, body) = post(
            srv.port,
            Some(&bearer),
            sid,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"select status from shop.orders","limit":5}}}"#,
        );
        assert_eq!(st, 200, "{body}");
        // schema_only: the CLI (the model) never sees the rows ...
        assert!(body.contains("rows_withheld"), "{body}");
        assert!(!body.contains("paid"), "{body}");
        // ... the chat's tool card does.
        let rec = rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        assert_eq!(rec.name, "run_query");
        assert!(rec.out.withheld);
        let shown = rec.out.shown.unwrap();
        assert_eq!(shown.rows[0][0].as_deref(), Some("paid"));
        // Writes are still refused at the tool layer.
        let (_, _, body) = post(
            srv.port,
            Some(&bearer),
            sid,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"run_query","arguments":{"sql":"delete from shop.orders"}}}"#,
        );
        assert!(
            body.contains("isError") || body.contains("refused"),
            "{body}"
        );
        let port = srv.port;
        drop(srv);
        // Gone with the run.
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
    }

    #[test]
    fn setup_snippets_name_the_workspace() {
        let s = crate::mcp::setup_snippets("dbreak", "shop", Some("http://127.0.0.1:7341/mcp"));
        assert_eq!(
            s[0].1,
            "claude mcp add dbreak -- dbreak --mcp --workspace shop"
        );
        assert!(
            s[1].1
                .contains("\"args\": [\"--mcp\", \"--workspace\", \"shop\"]")
        );
        assert!(s[2].1.ends_with("http://127.0.0.1:7341/mcp"));
        let d = crate::mcp::setup_snippets("dbreak", "default", None);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].1, "claude mcp add dbreak -- dbreak --mcp");
    }
}
