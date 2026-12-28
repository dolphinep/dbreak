//! The rmcp side: a [`ServerHandler`] over the tool layer, the stdio
//! transport (`dbreak --mcp`) and the Streamable HTTP listener on
//! `127.0.0.1:<port>` that the app can switch on.

use super::McpResult;
use super::scope::ClientAuth;
use dbreak_config::mcp_clients::McpClient;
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

/// X17 (P3): the named client whose token a request carried (put in the
/// request's extensions by the HTTP layer, read back from rmcp's context).
fn client_of(context: &RequestContext<RoleServer>) -> Option<Arc<McpClient>> {
    context
        .extensions
        .get::<hyper::http::request::Parts>()
        .and_then(|p| p.extensions.get::<Arc<McpClient>>())
        .cloned()
}

/// X17 (P3): the backend as `client` may see it.
fn scoped(db: &Arc<dyn Db>, client: Option<Arc<McpClient>>) -> Arc<dyn Db> {
    match client {
        Some(client) => Arc::new(super::scope::ScopedDb {
            inner: db.clone(),
            client,
        }),
        None => db.clone(),
    }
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
        // X17 (P3): a token names the client better than its handshake.
        let token_client = client_of(&context);
        let caller = crate::mcp::audit::Caller {
            via: self.via,
            client: token_client
                .as_ref()
                .map(|c| format!("{} (token)", text::clip(&c.name, 60)))
                .or_else(|| {
                    context.peer.peer_info().map(|p| {
                        let name = text::clip(&p.client_info.name, 60);
                        // Over HTTP the handshake name is only the client's claim.
                        if self.via == "http" {
                            format!("{name} (no token)")
                        } else {
                            name.to_string()
                        }
                    })
                }),
        };
        let args = request.arguments.unwrap_or_default();
        let db = scoped(&self.db, token_client);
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
                    let v = crate::sql::redact_secrets(&v);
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
                    text::clip(
                        &text::one_line(&crate::sql::redact_secrets(&e.to_string())),
                        160
                    )
                ));
                Ok(CallToolResult::error(vec![ContentBlock::text(e.to_string())]).into())
            }
        }
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        if self.agent.is_some() {
            return Ok(ListResourcesResult::with_all_items(Vec::new()));
        }
        Ok(ListResourcesResult::with_all_items(
            scoped(&self.db, client_of(&context))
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
        context: RequestContext<RoleServer>,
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
        let db = scoped(&self.db, client_of(&context));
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
    /// X17 (P3): with `auth`, a request's bearer token picks a named
    /// client (scoped to its sources and Act ceiling); a token that is no
    /// client's is refused with 401, and so is no token once required.
    pub fn start(
        db: Arc<dyn Db>,
        port: u16,
        log: LogFn,
        auth: Option<Arc<ClientAuth>>,
    ) -> McpResult<Self> {
        Self::serve(Server::new(db, log).via("http"), port, Gate::Clients(auth))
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
        Ok((
            Self::serve(server, 0, Gate::Bearer(Arc::new(bearer.clone())))?,
            bearer,
        ))
    }

    /// P1: the server runs as tasks on the shared runtime (no runtime of its
    /// own). What a runtime of its own gave is kept: handlers never block a
    /// worker (tool calls go to `spawn_blocking`), and stopping ends
    /// everything the server started — the accept loop, each connection
    /// (a `JoinSet`, aborted on stop) and rmcp's sessions (the config's
    /// cancellation token).
    fn serve(server: Server, port: u16, gate: Gate) -> McpResult<Self> {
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
                        // Review G-17: a client that only opens connections
                        // cannot use up the app's file handles.
                        if conns.len() >= MAX_CONNS {
                            tracing::warn!("MCP HTTP: over {MAX_CONNS} connections, one refused");
                            continue;
                        }
                        let (service, gate) = (service.clone(), gate.clone());
                        let svc = hyper::service::service_fn(move |req: hyper::Request<hyper::body::Incoming>| {
                            let (service, gate) = (service.clone(), gate.clone());
                            async move {
                                let mut req = req.map(|b| http_body_util::Limited::new(b, MAX_BODY));
                                // Review #11: our own Host / Origin check,
                                // not only rmcp's (DNS rebinding).
                                if !loopback_request(req.headers(), port) {
                                    return Ok::<_, Infallible>(forbidden());
                                }
                                match &gate {
                                    Gate::Bearer(b) => {
                                        if !authorized(req.headers(), b) {
                                            return Ok::<_, Infallible>(unauthorized());
                                        }
                                    }
                                    Gate::Clients(Some(auth)) => {
                                        let header = req
                                            .headers()
                                            .get(hyper::header::AUTHORIZATION)
                                            .map(hyper::http::HeaderValue::as_bytes);
                                        let Ok(client) = auth.check(header) else {
                                            return Ok::<_, Infallible>(unauthorized());
                                        };
                                        // A session stays with the token that opened it.
                                        let sid = req
                                            .headers()
                                            .get("mcp-session-id")
                                            .and_then(|v| v.to_str().ok())
                                            .map(str::to_owned);
                                        // Review G-17: only sessions this
                                        // server opened, by whoever opened them.
                                        match sid.as_deref().map(|s| auth.session(s, client.as_deref())) {
                                            Some(super::scope::SessionIs::Unknown) => {
                                                return Ok::<_, Infallible>(no_session());
                                            }
                                            Some(super::scope::SessionIs::Another) => {
                                                return Ok::<_, Infallible>(unauthorized());
                                            }
                                            Some(super::scope::SessionIs::Yours) | None => {}
                                        }
                                        let ends = req.method() == hyper::Method::DELETE;
                                        if let Some(c) = &client {
                                            req.extensions_mut().insert(c.clone());
                                        }
                                        let resp = service.handle(req).await;
                                        if ends && let Some(sid) = &sid {
                                            auth.end_session(sid);
                                        } else if let Some(new) = resp
                                                .headers()
                                                .get("mcp-session-id")
                                                .and_then(|v| v.to_str().ok())
                                        {
                                            auth.bind_session(new, client.as_deref());
                                        }
                                        return Ok(resp);
                                    }
                                    Gate::Clients(None) => {}
                                }
                                Ok(service.handle(req).await)
                            }
                        });
                        conns.spawn(async move {
                            if let Err(e) = hyper::server::conn::http1::Builder::new()
                                .timer(hyper_util::rt::TokioTimer::new())
                                .header_read_timeout(HEADER_WAIT)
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

/// Who may call an HTTP server.
#[derive(Clone)]
enum Gate {
    /// X10: one agent-CLI run's random secret.
    Bearer(Arc<String>),
    /// X17 (P3): the workspace's named clients (none = anyone on loopback).
    Clients(Option<Arc<ClientAuth>>),
}

/// The largest request body read (a tool call's SQL is far below it).
const MAX_BODY: usize = 4 * 1024 * 1024;
/// Open connections at once.
const MAX_CONNS: usize = 64;
/// How long a client may take to send a request's headers.
const HEADER_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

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

/// 404: the client starts a new session (MCP's answer to a lost one).
fn no_session() -> hyper::Response<http_body_util::combinators::BoxBody<bytes::Bytes, Infallible>> {
    use http_body_util::BodyExt;
    let mut r = hyper::Response::new(
        http_body_util::Full::new(bytes::Bytes::from_static(b"no such session\n")).boxed(),
    );
    *r.status_mut() = hyper::StatusCode::NOT_FOUND;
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
                granted: None,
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

    /// X17 (P3): two listed sources for the client tests.
    struct TwoSources;

    impl Db for TwoSources {
        fn sources(&self) -> Vec<tools::SourceInfo> {
            ["shop", "hr"]
                .into_iter()
                .map(|n| {
                    let mut i = OneSource.sources().remove(0);
                    i.name = n.into();
                    i.id = n.into();
                    i
                })
                .collect()
        }
        fn dialect(&self, s: &str) -> McpResult<&'static dyn crate::driver::Dialect> {
            OneSource.dialect(s)
        }
        fn tables(&self, s: &str) -> McpResult<Vec<crate::driver::TableInfo>> {
            OneSource.tables(s)
        }
        fn query(&self, s: &str, sql: &str, limit: usize) -> McpResult<crate::driver::Page> {
            OneSource.query(s, sql, limit)
        }
    }

    /// X17 (P3): a named client's token scopes it; an unknown or revoked
    /// token is 401; no token is 401 once tokens are required.
    #[test]
    fn http_clients_are_scoped_by_their_token() {
        use dbreak_config::mcp_clients::McpClients;
        let dir = std::env::temp_dir().join(format!("dbreak-p3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut clients = McpClients::default();
        let a = clients.add("A", Some(vec!["shop".into()]), None).unwrap();
        let b = clients.add("B", Some(vec!["hr".into()]), None).unwrap();
        clients.save(&dir).unwrap();
        let auth = Arc::new(ClientAuth::new(dir.clone(), false));
        let srv = HttpServer::start(
            Arc::new(TwoSources),
            0,
            Arc::new(|_| {}),
            Some(auth.clone()),
        )
        .unwrap();
        let port = srv.port;
        let init = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;
        let has = |body: &str, n: &str| body.contains(&format!(r#"\"name\": \"{n}\""#));
        // A session for `token`, then one tool call: (status, body).
        let call = |token: Option<&str>, tool: &str, args: &str| {
            let (st, head, body) = post(port, token, None, init);
            if st != 200 {
                return (st, body);
            }
            let sid = header(&head, "mcp-session-id").map(str::to_owned);
            post(
                port,
                token,
                sid.as_deref(),
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            );
            let (st, _, body) = post(
                port,
                token,
                sid.as_deref(),
                &format!(
                    r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"{tool}","arguments":{args}}}}}"#
                ),
            );
            (st, body)
        };
        // Tokens not required yet: no token = every source.
        let (st, body) = call(None, "list_sources", "{}");
        assert_eq!(st, 200, "{body}");
        assert!(has(&body, "shop") && has(&body, "hr"), "{body}");
        // A sees shop only, and hr answers like a missing source.
        let (_, body) = call(Some(&a), "list_sources", "{}");
        assert!(has(&body, "shop") && !has(&body, "hr"), "{body}");
        let (_, body) = call(Some(&a), "list_tables", r#"{"source":"hr"}"#);
        assert!(body.contains("no data source"), "{body}");
        let (_, body) = call(Some(&b), "list_sources", "{}");
        assert!(has(&body, "hr") && !has(&body, "shop"), "{body}");
        // A session stays with the token that opened it: B, or no token,
        // on A's session is 401.
        let (st, head, _) = post(port, Some(&a), None, init);
        assert_eq!(st, 200);
        let sid = header(&head, "mcp-session-id").unwrap().to_owned();
        let list = r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"list_sources","arguments":{}}}"#;
        assert_eq!(post(port, Some(&b), Some(&sid), list).0, 401);
        assert_eq!(post(port, None, Some(&sid), list).0, 401);
        // Unknown token: 401.
        assert_eq!(call(Some("dbk_nope"), "list_sources", "{}").0, 401);
        // Required: no token is 401, a client's still works.
        auth.set_require(true);
        assert_eq!(call(None, "list_sources", "{}").0, 401);
        assert_eq!(call(Some(&a), "list_sources", "{}").0, 200);
        // Revoked (the file changes under the running server): 401.
        std::thread::sleep(std::time::Duration::from_millis(20));
        clients.clients[0].revoked = true;
        clients.save(&dir).unwrap();
        assert_eq!(call(Some(&a), "list_sources", "{}").0, 401);
        assert_eq!(call(Some(&b), "list_sources", "{}").0, 200);
        // The tokens are in no file the server or the app wrote.
        for e in std::fs::read_dir(&dir).unwrap() {
            let text = std::fs::read_to_string(e.unwrap().path()).unwrap_or_default();
            assert!(!text.contains(&a[4..]) && !text.contains(&b[4..]));
        }
        drop(srv);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// X17 (P3): a client scoped to `shop` by id, with a `read` ceiling.
    #[test]
    fn scoped_db_hides_other_sources_and_caps_act() {
        use crate::workspace::{AgentAct, AgentSee};
        let mut c = dbreak_config::mcp_clients::McpClients::default();
        c.add("A", Some(vec!["shop".into()]), Some(AgentAct::Read))
            .unwrap();
        let db = super::super::scope::ScopedDb {
            inner: Arc::new(TwoSources),
            client: Arc::new(c.clients.remove(0)),
        };
        let all = db.sources();
        let shop = all.iter().find(|i| i.id == "shop").unwrap();
        let hr = all.iter().find(|i| i.id == "hr").unwrap();
        assert_eq!(shop.see, AgentSee::Listed);
        assert_eq!(shop.act, AgentAct::Read);
        assert_eq!(hr.see, AgentSee::Hidden);
        // Hidden and unknown sources both answer like a missing source.
        for s in ["hr", "nope"] {
            let e = db.tables(s).unwrap_err().to_string();
            assert!(e.contains("no data source"), "{s}: {e}");
            assert!(e.contains("(have: shop)"), "hr is never offered: {e}");
        }
        assert!(db.tables("shop").is_ok());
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
