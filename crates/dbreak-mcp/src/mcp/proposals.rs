//! X9 (4): proposed changes. An MCP client (or the in-app agent) may
//! *propose* DDL / DML with `propose_change`; nothing runs. The proposal
//! waits in DBreak, where the user reviews each statement and clicks Apply
//! (through the prod guard and the confirmation) or Discard. External
//! agents can never apply; `get_proposal` only reads the status.
//!
//! The store keeps proposals in memory and, when it has a folder
//! (`<workspace>/proposals/`), one JSON file per proposal, so the headless
//! `dbreak --mcp` server and a running app see the same inbox.

use super::McpResult;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::sql::{self, Effect};
use crate::workspace::AccessMode;

/// Statements per proposal.
pub const MAX_STATEMENTS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StmtKind {
    /// Schema changes: shown under "Pending DDL".
    Ddl,
    /// Row changes: shown under "Proposed changes" with a row estimate.
    Dml,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProposedStatement {
    pub sql: String,
    pub kind: StmtKind,
    #[serde(default)]
    pub destructive: bool,
    /// Applied by a click in the app.
    #[serde(default)]
    pub applied: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Pending,
    Applied,
    PartiallyApplied,
    Discarded,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Pending => "pending",
            Status::Applied => "applied",
            Status::PartiallyApplied => "partially_applied",
            Status::Discarded => "discarded",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    pub id: String,
    /// Data source name as MCP clients see it.
    pub source: String,
    pub statements: Vec<ProposedStatement>,
    pub reason: String,
    pub status: Status,
    /// `mcp`, `assistant`, `index advice`.
    pub from: String,
    /// Unix seconds.
    pub created: u64,
    /// The last failed Apply (everything rolled back where it could be).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Proposal {
    pub fn count(&self, k: StmtKind) -> usize {
        self.statements.iter().filter(|s| s.kind == k).count()
    }

    /// The JSON `get_proposal` returns.
    pub fn status_json(&self) -> serde_json::Value {
        serde_json::json!({
            "proposal_id": self.id,
            "source": self.source,
            "status": self.status.label(),
            "reason": self.reason,
            "statements": self.statements.iter().map(|s| serde_json::json!({
                "sql": s.sql,
                "kind": s.kind,
                "applied": s.applied,
            })).collect::<Vec<_>>(),
            "error": self.error,
        })
    }
}

/// Check and classify `statements` for a source in `access` mode. Nothing
/// is ever executed here. Errors are what the caller sees.
pub fn classify(access: AccessMode, statements: &[String]) -> McpResult<Vec<ProposedStatement>> {
    if access == AccessMode::ReadOnly {
        return Err(
            "refused: this data source is read-only in DBreak; proposals need read-write or full access (the user changes that in the source settings)"
                .into(),
        );
    }
    let mut out = Vec::new();
    for text in statements {
        for st in sql::split(text) {
            if sql::words(&st.text).is_empty() {
                continue;
            }
            let c = sql::class_of(&st.text);
            let kind = match c.effect {
                Effect::Read | Effect::Lock => {
                    return Err(format!(
                        "refused: `{}` does not change anything; use run_query for reads",
                        clip(&st.text)
                    )
                    .into());
                }
                Effect::Dml => StmtKind::Dml,
                Effect::Ddl => StmtKind::Ddl,
            };
            if !access.allows(c) {
                return Err(format!(
                    "refused: `{}` is DDL and this data source is {} (DDL needs full access)",
                    clip(&st.text),
                    access.label()
                )
                .into());
            }
            out.push(ProposedStatement {
                sql: st.text.trim().to_owned(),
                kind,
                destructive: c.destructive,
                applied: false,
            });
        }
    }
    if out.is_empty() {
        return Err("no statements to propose".into());
    }
    if out.len() > MAX_STATEMENTS {
        return Err(format!("at most {MAX_STATEMENTS} statements per proposal").into());
    }
    Ok(out)
}

/// A proposal id as [`ProposalStore::submit`] makes it: letters, digits,
/// `-` and `_` only (never a path).
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn clip(s: &str) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= 60 {
        one
    } else {
        format!("{}…", one.chars().take(60).collect::<String>())
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The inbox. Thread-safe; shared by the MCP server, the agent and the app.
#[derive(Default)]
pub struct ProposalStore {
    items: Mutex<Vec<Proposal>>,
    dir: Option<PathBuf>,
    next: AtomicU64,
    /// Bumped on every change (the app redraws its list when it moves).
    generation: AtomicU64,
}

impl ProposalStore {
    /// Memory only (demos, tests).
    pub fn memory() -> Self {
        Self::default()
    }

    /// Backed by `dir` (created on first write); loads what is there.
    pub fn with_dir(dir: PathBuf) -> Self {
        let s = Self {
            dir: Some(dir),
            ..Default::default()
        };
        s.refresh();
        s
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    fn bump(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }

    /// Re-read the folder (another process may have added or changed
    /// files). Returns true when something changed.
    pub fn refresh(&self) -> bool {
        let Some(dir) = &self.dir else {
            return false;
        };
        let Ok(rd) = std::fs::read_dir(dir) else {
            return false;
        };
        let mut found: Vec<Proposal> = rd
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| {
                let p = serde_json::from_str::<Proposal>(&std::fs::read_to_string(e.path()).ok()?)
                    .ok()?;
                // Review #9: the id names the file it is written back to;
                // only ids DBreak makes, and only in their own file.
                (valid_id(&p.id) && e.path().file_stem()? == p.id.as_str()).then_some(p)
            })
            .collect();
        found.sort_by(|a, b| a.created.cmp(&b.created).then(a.id.cmp(&b.id)));
        let Ok(mut items) = self.items.lock() else {
            return false;
        };
        if *items == found {
            return false;
        }
        *items = found;
        drop(items);
        self.bump();
        true
    }

    fn write(&self, p: &Proposal) -> McpResult<()> {
        let Some(dir) = &self.dir else {
            return Ok(());
        };
        std::fs::create_dir_all(dir).map_err(|e| format!("proposals folder: {e}"))?;
        let text = serde_json::to_string_pretty(p).map_err(|e| e.to_string())?;
        // Write then rename: a reader never sees half a file.
        let tmp = dir.join(format!(".{}.json.partial", p.id));
        std::fs::write(&tmp, text).map_err(|e| format!("proposal file: {e}"))?;
        std::fs::rename(&tmp, dir.join(format!("{}.json", p.id)))
            .map_err(|e| format!("proposal file: {e}").into())
    }

    /// Add a pending proposal; returns it (with its id).
    pub fn submit(
        &self,
        source: &str,
        statements: Vec<ProposedStatement>,
        reason: &str,
        from: &str,
    ) -> McpResult<Proposal> {
        let n = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let created = now();
        let p = Proposal {
            // Unique across the app and a headless server sharing a folder.
            id: format!("p{created:x}-{}-{n}", std::process::id()),
            source: source.to_owned(),
            statements,
            reason: reason.trim().to_owned(),
            status: Status::Pending,
            from: from.to_owned(),
            created,
            error: None,
        };
        self.write(&p)?;
        self.items
            .lock()
            .map_err(|_| "proposal store poisoned")?
            .push(p.clone());
        self.bump();
        Ok(p)
    }

    pub fn get(&self, id: &str) -> Option<Proposal> {
        self.refresh();
        self.items.lock().ok()?.iter().find(|p| p.id == id).cloned()
    }

    pub fn all(&self) -> Vec<Proposal> {
        self.items.lock().map(|v| v.clone()).unwrap_or_default()
    }

    pub fn pending(&self) -> Vec<Proposal> {
        self.all()
            .into_iter()
            .filter(|p| p.status == Status::Pending)
            .collect()
    }

    /// Change a proposal (app only: Apply / Discard outcomes).
    pub fn update(&self, id: &str, f: impl FnOnce(&mut Proposal)) -> McpResult<Proposal> {
        let p = {
            let mut items = self.items.lock().map_err(|_| "proposal store poisoned")?;
            let p = items
                .iter_mut()
                .find(|p| p.id == id)
                .ok_or_else(|| format!("no proposal `{id}`"))?;
            f(p);
            p.clone()
        };
        self.write(&p)?;
        self.bump();
        Ok(p)
    }

    /// Statements `applied` (indices) were applied; the rest were not.
    pub fn mark_applied(&self, id: &str, applied: &[usize]) -> McpResult<Proposal> {
        self.update(id, |p| {
            for &i in applied {
                if let Some(s) = p.statements.get_mut(i) {
                    s.applied = true;
                }
            }
            p.error = None;
            let done = p.statements.iter().filter(|s| s.applied).count();
            p.status = if done == p.statements.len() {
                Status::Applied
            } else if done > 0 {
                Status::PartiallyApplied
            } else {
                Status::Pending
            };
        })
    }

    pub fn discard(&self, id: &str) -> McpResult<Proposal> {
        self.update(id, |p| {
            if p.status == Status::Pending {
                p.status = Status::Discarded;
            }
        })
    }

    pub fn fail(&self, id: &str, error: String) -> McpResult<Proposal> {
        self.update(id, |p| p.error = Some(error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stmts(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn read_only_sources_refuse_at_submit() {
        let e = classify(
            AccessMode::ReadOnly,
            &stmts(&["update t set a = 1 where id = 2"]),
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("read-only"), "{e}");
    }

    #[test]
    fn ddl_and_dml_are_routed_and_reads_refused() {
        let v = classify(
            AccessMode::Full,
            &stmts(&[
                "create index orders_status_idx on shop.orders (status);",
                "update shop.orders set status = 'paid' where id = 7; delete from shop.notes where id = 1",
            ]),
        )
        .unwrap();
        let kinds: Vec<StmtKind> = v.iter().map(|s| s.kind).collect();
        assert_eq!(kinds, [StmtKind::Ddl, StmtKind::Dml, StmtKind::Dml]);
        assert_eq!(
            v[1].sql,
            "update shop.orders set status = 'paid' where id = 7"
        );
        assert!(
            classify(AccessMode::Full, &stmts(&["select 1"]))
                .unwrap_err()
                .to_string()
                .contains("run_query")
        );
        assert!(classify(AccessMode::Full, &stmts(&["select * from t for update"])).is_err());
        assert!(classify(AccessMode::Full, &stmts(&["  ;  "])).is_err());
        // Read-write takes DML, refuses DDL.
        assert!(classify(AccessMode::ReadWrite, &stmts(&["insert into t values (1)"])).is_ok());
        let e = classify(AccessMode::ReadWrite, &stmts(&["drop table t"]))
            .unwrap_err()
            .to_string();
        assert!(e.contains("DDL"), "{e}");
        let many: Vec<String> = (0..=MAX_STATEMENTS)
            .map(|i| format!("delete from t where id = {i}"))
            .collect();
        assert!(classify(AccessMode::Full, &many).is_err());
    }

    #[test]
    fn status_transitions() {
        let s = ProposalStore::memory();
        let st = classify(
            AccessMode::Full,
            &stmts(&[
                "update t set a = 1 where id = 1",
                "update t set a = 2 where id = 2",
            ]),
        )
        .unwrap();
        let p = s.submit("shop", st, "fix two rows", "mcp").unwrap();
        assert_eq!(p.status, Status::Pending);
        assert_eq!(s.pending().len(), 1);
        let g0 = s.generation();
        let p2 = s.mark_applied(&p.id, &[1]).unwrap();
        assert_eq!(p2.status, Status::PartiallyApplied);
        assert!(s.generation() > g0);
        assert_eq!(
            s.get(&p.id).unwrap().status_json()["status"],
            "partially_applied"
        );
        assert_eq!(s.mark_applied(&p.id, &[0]).unwrap().status, Status::Applied);
        // Discard only moves a pending proposal.
        assert_eq!(s.discard(&p.id).unwrap().status, Status::Applied);
        let q = s
            .submit(
                "shop",
                classify(AccessMode::Full, &stmts(&["delete from t where id = 3"])).unwrap(),
                "",
                "assistant",
            )
            .unwrap();
        assert_eq!(
            s.fail(&q.id, "boom".into()).unwrap().status,
            Status::Pending
        );
        assert_eq!(s.discard(&q.id).unwrap().status, Status::Discarded);
        assert!(s.pending().is_empty());
        assert!(s.discard("nope").is_err());
    }

    #[test]
    fn a_folder_store_is_shared_between_processes() {
        let dir =
            std::env::temp_dir().join(format!("dbreak-proposals-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let server = ProposalStore::with_dir(dir.clone());
        let app = ProposalStore::with_dir(dir.clone());
        let p = server
            .submit(
                "shop",
                classify(AccessMode::Full, &stmts(&["delete from t where id = 3"])).unwrap(),
                "cleanup",
                "mcp",
            )
            .unwrap();
        assert!(app.refresh());
        assert_eq!(app.pending()[0].id, p.id);
        app.discard(&p.id).unwrap();
        // The server sees the click made in the app.
        assert_eq!(server.get(&p.id).unwrap().status, Status::Discarded);
        assert!(!app.refresh(), "nothing new");
        // Review #9: a file whose id is a path (or not its own name) is
        // ignored, so an update never writes outside the folder.
        let mut evil = p.clone();
        evil.id = "../../escaped".into();
        std::fs::write(dir.join("evil.json"), serde_json::to_string(&evil).unwrap()).unwrap();
        evil.id = "other".into();
        std::fs::write(
            dir.join("renamed.json"),
            serde_json::to_string(&evil).unwrap(),
        )
        .unwrap();
        app.refresh();
        assert_eq!(app.all().len(), 1, "{:?}", app.all());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
