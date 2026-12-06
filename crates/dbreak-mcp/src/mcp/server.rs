//! The rmcp side: a [`ServerHandler`] over the tool layer, the stdio
//! transport (`dbreak --mcp`) and the Streamable HTTP listener on
//! `127.0.0.1:<port>` that the app can switch on.

use std::sync::Arc;
use std::time::Instant;

use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListResourcesResult, ListToolsResult, PaginatedRequestParams, ReadResourceRequestParams,
    ReadResourceResponse, ReadResourceResult, Resource, ResourceContents, ServerCapabilities,
    ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, ServiceExt};

use super::tools::{self, Db};

/// Where each call is reported (the Output panel, or stderr when headless).
pub type LogFn = Arc<dyn Fn(String) + Send + Sync>;

#[derive(Clone)]
pub struct Server {
    db: Arc<dyn Db>,
    log: LogFn,
}

const INSTRUCTIONS: &str = "DBreak database IDE. Read-only access to the user's data sources: \
call list_sources first, then list_tables / describe_table / get_erd to learn the schema, and \
run_query or explain with one SELECT-style statement at a time. Writes are refused: to change \
something, call propose_change; the user reviews and applies it in DBreak, and get_proposal \
tells you the outcome.";

fn clip(s: &str, n: usize) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= n {
        one
    } else {
        format!("{}…", one.chars().take(n).collect::<String>())
    }
}

impl Server {
    pub fn new(db: Arc<dyn Db>, log: LogFn) -> Self {
        Self { db, log }
    }

    pub fn tools() -> Vec<Tool> {
        tools::tool_defs()
            .into_iter()
            .map(|d| {
                let schema = match d.schema {
                    serde_json::Value::Object(m) => m,
                    _ => Default::default(),
                };
                // propose_change writes nothing to a database, but it does
                // change state (the inbox), so it is not marked read-only.
                let read_only = d.name != "propose_change";
                Tool::new(d.name, d.description, Arc::new(schema)).with_annotations(
                    ToolAnnotations::from_raw(
                        Some(d.title.into()),
                        Some(read_only),
                        Some(false),
                        Some(true),
                        Some(false),
                    ),
                )
            })
            .collect()
    }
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
        Ok(ListToolsResult::with_all_items(Self::tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = request.name.to_string();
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
                    parts.push(format!("{k}={}", clip(&v, 80)));
                }
            }
            parts.join(", ")
        };
        let (n, a) = (name.clone(), args.clone());
        let out = tokio::task::spawn_blocking(move || tools::call(db.as_ref(), &n, &a))
            .await
            .unwrap_or_else(|e| Err(format!("internal error: {e}")));
        let ms = started.elapsed().as_millis();
        match out {
            Ok(text) => {
                (self.log)(format!("mcp: {name}({shown}) · ok · {ms} ms"));
                Ok(CallToolResult::success(vec![ContentBlock::text(text)]).into())
            }
            Err(e) => {
                (self.log)(format!(
                    "mcp: {name}({shown}) · {} · {ms} ms",
                    clip(&e, 160)
                ));
                Ok(CallToolResult::error(vec![ContentBlock::text(e)]).into())
            }
        }
    }

    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(ListResourcesResult::with_all_items(
            self.db
                .sources()
                .into_iter()
                // Review #4: no resource for a source whose AI privacy is
                // `nothing` (the read below refuses it too).
                .filter(|s| s.privacy != crate::workspace::AiPrivacy::Nothing)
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
            .unwrap_or_else(|e| Err(e.to_string()))
            .map_err(|e| ErrorData::internal_error(e, None))?;
        (self.log)(format!("mcp: read {uri}"));
        Ok(ReadResourceResult::new(vec![ResourceContents::text(text, uri)]).into())
    }
}

/// `dbreak --mcp`: serve on stdin / stdout until the client hangs up.
pub fn run_stdio(db: Arc<dyn Db>, log: LogFn) -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async {
        let running = Server::new(db, log)
            .serve(rmcp::transport::stdio())
            .await
            .map_err(|e| e.to_string())?;
        running.waiting().await.map_err(|e| e.to_string())?;
        Ok(())
    })
}

/// The Streamable HTTP listener; dropping it (or [`HttpServer::stop`]) shuts it down.
pub struct HttpServer {
    pub port: u16,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl HttpServer {
    /// Listen on `127.0.0.1:port` (loopback only; `Host` checked against
    /// loopback names, browser `Origin`s refused).
    pub fn start(db: Arc<dyn Db>, port: u16, log: LogFn) -> Result<Self, String> {
        use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
        use rmcp::transport::streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService,
        };

        let listener = std::net::TcpListener::bind(("127.0.0.1", port))
            .map_err(|e| format!("127.0.0.1:{port}: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("dbreak-mcp".into())
            .spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                else {
                    return;
                };
                rt.block_on(async move {
                    let Ok(listener) = tokio::net::TcpListener::from_std(listener) else {
                        return;
                    };
                    let (db, log2) = (db.clone(), log.clone());
                    let service = StreamableHttpService::new(
                        move || Ok(Server::new(db.clone(), log2.clone())),
                        Arc::new(LocalSessionManager::default()),
                        StreamableHttpServerConfig::default().enforce_origin_validation(),
                    );
                    loop {
                        tokio::select! {
                            _ = &mut stop_rx => break,
                            r = listener.accept() => {
                                let Ok((stream, _)) = r else { continue };
                                let svc = hyper_util::service::TowerToHyperService::new(service.clone());
                                tokio::spawn(async move {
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
                });
                // Dropping the runtime ends the open sessions.
                rt.shutdown_background();
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            port,
            stop: Some(stop_tx),
            thread: Some(thread),
        })
    }

    pub fn stop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }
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
