//! X9 (4): proposed changes. An MCP client (or the in-app agent) may
//! *propose* DDL / DML with `propose_change`; nothing runs. The proposal
//! waits in DBreak, where the user reviews each statement and clicks Apply
//! (through the prod guard and the confirmation) or Discard. External
//! agents can never apply; `get_proposal` only reads the status.
//!
//! The store keeps proposals in memory and, when it has a folder
//! (`<workspace>/proposals/`), one JSON file per proposal, so the headless
//! `dbreak --mcp` server and a running app see the same inbox.
//!
//! Decided proposals (applied, partially applied, discarded) are pruned:
//! gone after [`KEEP_DECIDED`] since their last change, and at most
//! [`MAX_DECIDED`] are kept (file and memory). Pending ones always stay.

use super::McpResult;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use dbreak_core::text;
use serde::{Deserialize, Serialize};

use crate::sql::{self, Effect};
use crate::workspace::AccessMode;

/// Statements per proposal.
pub const MAX_STATEMENTS: usize = 50;
/// Reviews #38 / #41: the most bytes of SQL + reason in one proposal.
pub const MAX_PROPOSAL_BYTES: usize = 64 * 1024;
/// Reviews #38 / #41: new proposals are refused while this many wait.
pub const MAX_PENDING: usize = 100;

/// A decided proposal is deleted this long after its last change.
pub const KEEP_DECIDED: Duration = Duration::from_secs(7 * 24 * 3600);
/// Decided proposals kept at most (the oldest go first).
pub const MAX_DECIDED: usize = 200;
/// The folder is read again at least this often even when it looks
/// unchanged (a file rewritten within the clock's resolution).
const FORCE_READ: Duration = Duration::from_secs(10);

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
pub fn classify(
    d: &dyn crate::driver::Dialect,
    access: AccessMode,
    statements: &[String],
) -> McpResult<Vec<ProposedStatement>> {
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
            // Review #39: the source's own classifier, as in its consoles.
            let c = d.class_of(&st.text);
            let kind = match c.effect {
                Effect::Read | Effect::Lock => {
                    return Err(format!(
                        "refused: `{}` does not change anything; use run_query for reads",
                        text::clip(&text::one_line(&st.text), 60)
                    )
                    .into());
                }
                Effect::Dml => StmtKind::Dml,
                Effect::Ddl => StmtKind::Ddl,
            };
            if !access.allows(c) {
                return Err(format!(
                    "refused: `{}` is DDL and this data source is {} (DDL needs full access)",
                    text::clip(&text::one_line(&st.text), 60),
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

fn now() -> u64 {
    SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// What the folder looked like at the last read: its own mtime, the
/// number of `.json` files, the newest file mtime and their total size.
/// Writes go through a rename, which changes the folder's mtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DirSig {
    dir_mtime: Option<SystemTime>,
    files: usize,
    newest: Option<SystemTime>,
    bytes: u64,
}

fn dir_sig(dir: &std::path::Path) -> Option<DirSig> {
    let dir_mtime = std::fs::metadata(dir).ok()?.modified().ok();
    let mut sig = DirSig {
        dir_mtime,
        files: 0,
        newest: None,
        bytes: 0,
    };
    for e in std::fs::read_dir(dir).ok()?.filter_map(Result::ok) {
        if e.path().extension().is_none_or(|x| x != "json") {
            continue;
        }
        let Ok(m) = e.metadata() else { continue };
        sig.files += 1;
        sig.bytes += m.len();
        let t = m.modified().ok();
        if t > sig.newest {
            sig.newest = t;
        }
    }
    Some(sig)
}

/// When the folder was last read, and how it looked then.
#[derive(Default)]
struct ReadState {
    sig: Option<DirSig>,
    at: Option<Instant>,
}

/// Which decided proposals go: older than [`KEEP_DECIDED`] (by `changed`,
/// Unix seconds of the last change), then the oldest beyond
/// [`MAX_DECIDED`]. Returns the ids to delete; pending ones never are.
fn prune_ids(items: &[(&Proposal, u64)], now: u64) -> Vec<String> {
    let keep = KEEP_DECIDED.as_secs();
    let mut decided: Vec<(&Proposal, u64)> = items
        .iter()
        .copied()
        .filter(|(p, _)| p.status != Status::Pending)
        .collect();
    let mut out: Vec<String> = decided
        .iter()
        .filter(|(_, changed)| now.saturating_sub(*changed) > keep)
        .map(|(p, _)| p.id.clone())
        .collect();
    decided.retain(|(p, _)| !out.contains(&p.id));
    if decided.len() > MAX_DECIDED {
        decided.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.created.cmp(&b.0.created)));
        let extra = decided.len() - MAX_DECIDED;
        out.extend(decided[..extra].iter().map(|(p, _)| p.id.clone()));
    }
    out
}

fn unix(t: SystemTime) -> u64 {
    t.duration_since(std::time::UNIX_EPOCH)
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
    read: Mutex<ReadState>,
    /// Folder reads done (tests).
    reads: AtomicU64,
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
    /// files) when it changed since the last read, or [`FORCE_READ`] has
    /// passed; prune decided proposals. Returns true when something
    /// changed.
    pub fn refresh(&self) -> bool {
        let Some(dir) = &self.dir else {
            return self.prune_memory();
        };
        let sig = dir_sig(dir);
        {
            let Ok(mut st) = self.read.lock() else {
                return false;
            };
            let fresh = st.at.is_some_and(|t| t.elapsed() < FORCE_READ);
            if sig.is_some() && st.sig == sig && fresh {
                return false;
            }
            // The signature from before the read: a change made while
            // reading shows up as a difference next time.
            st.sig = sig;
            st.at = Some(Instant::now());
        }
        let Ok(rd) = std::fs::read_dir(dir) else {
            return false;
        };
        self.reads.fetch_add(1, Ordering::Relaxed);
        let mut found: Vec<(Proposal, u64)> = rd
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .filter_map(|e| {
                let p = serde_json::from_str::<Proposal>(&std::fs::read_to_string(e.path()).ok()?)
                    .ok()?;
                // Review #9: the id names the file it is written back to;
                // only ids DBreak makes, and only in their own file.
                if !(valid_id(&p.id) && e.path().file_stem()? == p.id.as_str()) {
                    return None;
                }
                let changed = e
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .map_or(p.created, |t| unix(t).max(p.created));
                Some((p, changed))
            })
            .collect();
        let gone = prune_ids(
            &found.iter().map(|(p, c)| (p, *c)).collect::<Vec<_>>(),
            now(),
        );
        if !gone.is_empty() {
            for id in &gone {
                // Another process sharing the folder may have deleted it.
                match std::fs::remove_file(dir.join(format!("{id}.json"))) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => tracing::warn!("proposal {id}: cannot delete: {e}"),
                }
            }
            found.retain(|(p, _)| !gone.contains(&p.id));
            if let Ok(mut st) = self.read.lock() {
                st.sig = dir_sig(dir);
            }
        }
        let mut found: Vec<Proposal> = found.into_iter().map(|(p, _)| p).collect();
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

    /// [`Self::refresh`] for a store without a folder: prune decided
    /// proposals by their creation time.
    fn prune_memory(&self) -> bool {
        let Ok(mut items) = self.items.lock() else {
            return false;
        };
        let gone = prune_ids(
            &items.iter().map(|p| (p, p.created)).collect::<Vec<_>>(),
            now(),
        );
        if gone.is_empty() {
            return false;
        }
        items.retain(|p| !gone.contains(&p.id));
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
        let bytes = reason.len() + statements.iter().map(|s| s.sql.len()).sum::<usize>();
        if bytes > MAX_PROPOSAL_BYTES {
            return Err(format!(
                "refused: the proposal is {bytes} bytes; at most {MAX_PROPOSAL_BYTES} (SQL + reason)"
            )
            .into());
        }
        self.refresh();
        if self.pending().len() >= MAX_PENDING {
            return Err(format!(
                "refused: {MAX_PENDING} proposals already wait for the user; ask them to review those first"
            )
            .into());
        }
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

    fn pg() -> &'static dyn crate::driver::Dialect {
        crate::driver::dialect(crate::workspace::Kind::Postgres)
    }

    /// Review #39: the source's dialect decides (DuckDB `LOAD` is DDL, a
    /// MySQL / MariaDB executable comment is read as code).
    #[test]
    fn the_source_dialect_classifies() {
        let duck = crate::driver::dialect(crate::workspace::Kind::Duckdb);
        let e = classify(duck, AccessMode::ReadWrite, &stmts(&["load httpfs"]))
            .unwrap_err()
            .to_string();
        assert!(e.contains("DDL"), "{e}");
        let my = crate::driver::dialect(crate::workspace::Kind::Mysql);
        let hidden = "/*M!100000 drop table t; */ update t set a = 1 where id = 1";
        let e = classify(my, AccessMode::ReadWrite, &stmts(&[hidden]))
            .unwrap_err()
            .to_string();
        assert!(e.contains("DDL"), "{e}");
        // The generic reading alone would have let it through as DML.
        assert!(classify(pg(), AccessMode::ReadWrite, &stmts(&[hidden])).is_ok());
    }

    fn stmts(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn read_only_sources_refuse_at_submit() {
        let e = classify(
            pg(),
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
            pg(),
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
            classify(pg(), AccessMode::Full, &stmts(&["select 1"]))
                .unwrap_err()
                .to_string()
                .contains("run_query")
        );
        assert!(
            classify(
                pg(),
                AccessMode::Full,
                &stmts(&["select * from t for update"])
            )
            .is_err()
        );
        assert!(classify(pg(), AccessMode::Full, &stmts(&["  ;  "])).is_err());
        // Read-write takes DML, refuses DDL.
        assert!(
            classify(
                pg(),
                AccessMode::ReadWrite,
                &stmts(&["insert into t values (1)"])
            )
            .is_ok()
        );
        let e = classify(pg(), AccessMode::ReadWrite, &stmts(&["drop table t"]))
            .unwrap_err()
            .to_string();
        assert!(e.contains("DDL"), "{e}");
        let many: Vec<String> = (0..=MAX_STATEMENTS)
            .map(|i| format!("delete from t where id = {i}"))
            .collect();
        assert!(classify(pg(), AccessMode::Full, &many).is_err());
    }

    /// Reviews #38 / #41: size and pending-count caps.
    #[test]
    fn big_proposals_and_a_full_inbox_are_refused() {
        let s = ProposalStore::memory();
        let huge = format!(
            "update t set a = '{}' where id = 1",
            "x".repeat(MAX_PROPOSAL_BYTES)
        );
        let st = classify(pg(), AccessMode::Full, &stmts(&[&huge])).unwrap();
        assert!(s.submit("shop", st, "why", "mcp").is_err());
        let st = classify(
            pg(),
            AccessMode::Full,
            &stmts(&["delete from t where id = 1"]),
        )
        .unwrap();
        assert!(
            s.submit(
                "shop",
                st.clone(),
                &"r".repeat(MAX_PROPOSAL_BYTES + 1),
                "mcp"
            )
            .is_err()
        );
        for _ in 0..MAX_PENDING {
            s.submit("shop", st.clone(), "ok", "mcp").unwrap();
        }
        let e = s
            .submit("shop", st, "one more", "mcp")
            .unwrap_err()
            .to_string();
        assert!(e.contains("already wait"), "{e}");
    }

    #[test]
    fn status_transitions() {
        let s = ProposalStore::memory();
        let st = classify(
            pg(),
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
                classify(
                    pg(),
                    AccessMode::Full,
                    &stmts(&["delete from t where id = 3"]),
                )
                .unwrap(),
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

    fn on_disk(dir: &std::path::Path, id: &str, status: Status, created: u64, age_days: u64) {
        let p = Proposal {
            id: id.into(),
            source: "shop".into(),
            statements: Vec::new(),
            reason: String::new(),
            status,
            from: "mcp".into(),
            created,
            error: None,
        };
        let path = dir.join(format!("{id}.json"));
        std::fs::write(&path, serde_json::to_string(&p).unwrap()).unwrap();
        let t = SystemTime::now() - Duration::from_secs(age_days * 24 * 3600);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(t)
            .unwrap();
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dbreak-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Decided proposals unchanged for 7 days go (file and memory); pending
    /// ones stay however old; at most 200 decided ones are kept.
    #[test]
    fn decided_proposals_are_pruned() {
        let dir = temp_dir("proposals-prune");
        let old = now() - 30 * 24 * 3600;
        on_disk(&dir, "old_pending", Status::Pending, old, 30);
        on_disk(&dir, "old_applied", Status::Applied, old, 8);
        on_disk(&dir, "old_discarded", Status::Discarded, old, 8);
        // Created long ago, decided yesterday: kept.
        on_disk(&dir, "late_decision", Status::PartiallyApplied, old, 1);
        let s = ProposalStore::with_dir(dir.clone());
        let mut ids: Vec<String> = s.all().into_iter().map(|p| p.id).collect();
        ids.sort();
        assert_eq!(ids, ["late_decision", "old_pending"]);
        assert!(!dir.join("old_applied.json").exists());
        assert!(!dir.join("old_discarded.json").exists());
        assert!(dir.join("old_pending.json").exists());

        // The cap: with the one above, 206 recent decided proposals; the 6
        // changed longest ago go.
        for i in 0..205u64 {
            on_disk(&dir, &format!("d{i:03}"), Status::Discarded, old, 0);
            // Older changes for the first five.
            if i < 5 {
                let path = dir.join(format!("d{i:03}.json"));
                std::fs::File::options()
                    .write(true)
                    .open(&path)
                    .unwrap()
                    .set_modified(SystemTime::now() - Duration::from_secs(3600 * (6 - i)))
                    .unwrap();
            }
        }
        assert!(s.refresh());
        let all = s.all();
        let decided = all.iter().filter(|p| p.status != Status::Pending).count();
        assert_eq!(decided, MAX_DECIDED);
        assert!(all.iter().any(|p| p.id == "old_pending"));
        assert!(!dir.join("late_decision.json").exists());
        for i in 0..5 {
            assert!(!dir.join(format!("d{i:03}.json")).exists(), "d{i:03}");
        }
        assert!(dir.join("d005.json").exists());
        std::fs::remove_dir_all(&dir).unwrap();

        // A memory store prunes by creation time.
        let m = ProposalStore::memory();
        m.items.lock().unwrap().push(Proposal {
            id: "m1".into(),
            source: "shop".into(),
            statements: Vec::new(),
            reason: String::new(),
            status: Status::Applied,
            from: "mcp".into(),
            created: old,
            error: None,
        });
        assert!(m.refresh());
        assert!(m.all().is_empty());
    }

    /// The folder is read again only when it changed (or 10 s passed).
    #[test]
    fn refresh_skips_an_unchanged_folder() {
        let dir = temp_dir("proposals-skip");
        let app = ProposalStore::with_dir(dir.clone());
        let server = ProposalStore::with_dir(dir.clone());
        let reads = |s: &ProposalStore| s.reads.load(Ordering::Relaxed);
        assert_eq!(reads(&app), 1);
        assert!(!app.refresh());
        assert!(!app.refresh());
        assert_eq!(reads(&app), 1, "unchanged folder: not read");
        server
            .submit(
                "shop",
                classify(
                    pg(),
                    AccessMode::Full,
                    &stmts(&["delete from t where id = 3"]),
                )
                .unwrap(),
                "",
                "mcp",
            )
            .unwrap();
        assert!(app.refresh());
        assert_eq!(reads(&app), 2);
        assert!(!app.refresh());
        assert_eq!(reads(&app), 2);
        // After FORCE_READ it reads anyway.
        app.read.lock().unwrap().at = Some(Instant::now() - FORCE_READ);
        assert!(!app.refresh());
        assert_eq!(reads(&app), 3);
        std::fs::remove_dir_all(&dir).unwrap();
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
                classify(
                    pg(),
                    AccessMode::Full,
                    &stmts(&["delete from t where id = 3"]),
                )
                .unwrap(),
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
