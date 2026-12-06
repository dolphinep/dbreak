//! X5: a migration folder applied step by step, in memory: one design
//! snapshot per migration, what each step changed (for the highlights),
//! and whether each `down` really undoes its `up` (apply up, then down →
//! must equal the snapshot before).

use std::collections::{BTreeMap, BTreeSet};

use super::layouts::{Migration, Tool};
use super::{Report, Severity, Warning, apply_sql, arrange};
use crate::driver::Engine;
use crate::erd::design::{self, DColumn, DTable, Design};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Applied,
    /// Applied, but something was left out or the down check failed.
    Warnings,
    /// A statement could not be parsed / applied.
    Failed,
    /// The user skipped it: the snapshot is the one before.
    Skipped,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Status::Applied => "applied",
            Status::Warnings => "warnings",
            Status::Failed => "failed",
            Status::Skipped => "skipped",
        }
    }
}

/// What one step changed, by design ids.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Changed {
    pub added_tables: BTreeSet<u32>,
    pub changed_tables: BTreeSet<u32>,
    pub added_cols: BTreeSet<u32>,
    pub changed_cols: BTreeSet<u32>,
    /// Tables the step dropped: (name, card position).
    pub dropped: Vec<(String, [f32; 2])>,
}

impl Changed {
    pub fn is_empty(&self) -> bool {
        self.added_tables.is_empty() && self.changed_tables.is_empty() && self.dropped.is_empty()
    }

    /// `+2 tables · ~1 table · −1 table`.
    pub fn summary(&self) -> String {
        let mut p = Vec::new();
        if !self.added_tables.is_empty() {
            p.push(format!("+{}", self.added_tables.len()));
        }
        if !self.changed_tables.is_empty() {
            p.push(format!("~{}", self.changed_tables.len()));
        }
        if !self.dropped.is_empty() {
            p.push(format!("−{}", self.dropped.len()));
        }
        p.join(" ")
    }
}

#[derive(Debug, Clone)]
pub struct Step {
    pub migration: Migration,
    pub status: Status,
    pub report: Report,
    /// The design after this step.
    pub snapshot: Design,
    pub changed: Changed,
    /// `None`: no down migration (or not checked). `Some(empty)`: the down
    /// reverts the up. Otherwise what is left over.
    pub down_check: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct Timeline {
    pub tool: Tool,
    pub engine: Engine,
    /// The empty design before the first step.
    pub base: Design,
    pub steps: Vec<Step>,
}

impl Timeline {
    /// The design after `n` steps (0 = before the first).
    pub fn at(&self, n: usize) -> &Design {
        match n.checked_sub(1).and_then(|i| self.steps.get(i)) {
            Some(s) => &s.snapshot,
            None => &self.base,
        }
    }

    pub fn head(&self) -> &Design {
        self.at(self.steps.len())
    }

    pub fn failed(&self) -> usize {
        self.steps
            .iter()
            .filter(|s| s.status == Status::Failed)
            .count()
    }

    pub fn warned(&self) -> usize {
        self.steps
            .iter()
            .filter(|s| s.status == Status::Warnings)
            .count()
    }
}

/// Apply `migrations` in order (skipping the indices in `skip`), keep a
/// snapshot per step, check downs, lay the cards out once for every table
/// that ever existed (cards keep their place while scrubbing).
pub fn build(
    name: &str,
    engine: Engine,
    schema: &str,
    tool: Tool,
    migrations: &[Migration],
    skip: &BTreeSet<usize>,
) -> Timeline {
    let base = Design::new(name, engine, schema);
    let mut steps: Vec<Step> = Vec::with_capacity(migrations.len());
    let mut cur = base.clone();
    for (i, m) in migrations.iter().enumerate() {
        let prev = cur.clone();
        if skip.contains(&i) {
            steps.push(Step {
                migration: m.clone(),
                status: Status::Skipped,
                report: Report::default(),
                snapshot: prev,
                changed: Changed::default(),
                down_check: None,
            });
            continue;
        }
        let report = apply_sql(&mut cur, engine, &m.up);
        let down_check = m
            .down
            .as_ref()
            .map(|down| check_down(&prev, &cur, engine, down));
        let status = if report.errors() > 0 {
            Status::Failed
        } else if !report.warnings.is_empty() || down_check.as_ref().is_some_and(|d| !d.is_empty())
        {
            Status::Warnings
        } else {
            Status::Applied
        };
        steps.push(Step {
            migration: m.clone(),
            status,
            report,
            changed: changed(&prev, &cur),
            snapshot: cur.clone(),
            down_check,
        });
    }
    let mut t = Timeline {
        tool,
        engine,
        base,
        steps,
    };
    place(&mut t);
    t
}

/// Apply `down` to `after` and say what still differs from `before`.
fn check_down(before: &Design, after: &Design, engine: Engine, down: &str) -> Vec<String> {
    let mut d = after.clone();
    let rep = apply_sql(&mut d, engine, down);
    let mut out: Vec<String> = rep
        .warnings
        .iter()
        .filter(|w| w.severity == Severity::Error)
        .map(|w| format!("down {}", w.label()))
        .collect();
    // Match by name only (the down may rename things back).
    let plain = |x: &Design| {
        let mut x = x.clone();
        for t in &mut x.tables {
            t.origin = None;
            for c in &mut t.columns {
                c.origin = None;
            }
        }
        x
    };
    let mut cur = plain(&d);
    let mut want = plain(before);
    cur.tracked = cur.tables.iter().map(DTable::qualified).collect();
    want.tracked = cur.tracked.clone();
    // A dropped enum shows as a type nobody needs any more.
    for e in &cur.enums {
        if !want.enums.iter().any(|w| w.qualified() == e.qualified()) {
            out.push(format!("enum {} remains", e.name));
        }
    }
    for c in design::diff(&cur, &want) {
        if matches!(
            c,
            design::Change::CreateEnum { .. } | design::Change::AddEnumValue { .. }
        ) {
            out.push(format!(
                "enum {} is gone",
                c.label().trim_start_matches("+ enum ")
            ));
            continue;
        }
        out.push(left_over(&c));
    }
    out
}

/// A change that would still be needed after up + down, as what is wrong.
fn left_over(c: &design::Change) -> String {
    use design::Change as C;
    match c {
        C::DropTable(t) => format!("table {} remains", t.name),
        C::CreateTable(n) => format!("table {} is gone", n.table.name),
        C::DropColumn { table, column } => format!("column {}.{column} remains", table.name),
        C::AddColumn { table, column } => format!("column {}.{} is gone", table.name, column.name),
        C::RenameColumn { table, from, to } => {
            format!("column {}.{to} is still called {from}", table.name)
        }
        C::RenameTable { table, to } => format!("table {to} is still called {}", table.name),
        other => format!("differs: {}", other.label()),
    }
}

/// What `cur` changed compared with `prev`.
pub fn changed(prev: &Design, cur: &Design) -> Changed {
    let mut ch = Changed::default();
    let old: BTreeMap<u32, &DTable> = prev.tables.iter().map(|t| (t.id, t)).collect();
    for t in &cur.tables {
        let Some(o) = old.get(&t.id) else {
            ch.added_tables.insert(t.id);
            ch.added_cols.extend(t.columns.iter().map(|c| c.id));
            continue;
        };
        let mut touched = false;
        for c in &t.columns {
            match o.col(c.id) {
                None => {
                    ch.added_cols.insert(c.id);
                    touched = true;
                }
                Some(oc) if !same_col(oc, c) => {
                    ch.changed_cols.insert(c.id);
                    touched = true;
                }
                Some(_) => {}
            }
        }
        if touched
            || o.columns.len() != t.columns.len()
            || o.name != t.name
            || o.schema != t.schema
            || o.comment != t.comment
            || o.fks != t.fks
            || o.indexes != t.indexes
            || o.checks != t.checks
        {
            ch.changed_tables.insert(t.id);
        }
    }
    for o in &prev.tables {
        if cur.table(o.id).is_none() {
            ch.dropped.push((o.name.clone(), o.pos));
        }
    }
    ch
}

fn same_col(a: &DColumn, b: &DColumn) -> bool {
    a.name == b.name
        && a.ty == b.ty
        && a.raw == b.raw
        && a.nullable == b.nullable
        && a.default == b.default
        && a.pk == b.pk
        && a.unique == b.unique
        && a.auto == b.auto
        && a.comment == b.comment
}

/// One layout for every table any snapshot has (by id), applied to all
/// snapshots; dropped-table ghosts get their last position.
fn place(t: &mut Timeline) {
    let mut union = t.base.clone();
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    for s in t.steps.iter().rev() {
        for tb in &s.snapshot.tables {
            if seen.insert(tb.id) {
                union.tables.push(tb.clone());
            }
        }
    }
    // FKs to tables of other snapshots stay valid: ids are global.
    arrange(&mut union);
    let pos: BTreeMap<u32, [f32; 2]> = union.tables.iter().map(|x| (x.id, x.pos)).collect();
    let enum_x = union.tables.iter().map(|x| x.pos[0]).fold(0.0f32, f32::max) + 340.0;
    for s in &mut t.steps {
        for tb in &mut s.snapshot.tables {
            if let Some(p) = pos.get(&tb.id) {
                tb.pos = *p;
            }
        }
        for (k, e) in s.snapshot.enums.iter_mut().enumerate() {
            e.pos = [enum_x, k as f32 * 160.0];
        }
    }
    let names: BTreeMap<u32, String> = union
        .tables
        .iter()
        .map(|x| (x.id, x.name.clone()))
        .collect();
    for i in 0..t.steps.len() {
        let prev_ids: Vec<u32> = if i == 0 {
            Vec::new()
        } else {
            t.steps[i - 1]
                .snapshot
                .tables
                .iter()
                .map(|x| x.id)
                .collect()
        };
        let cur_ids: BTreeSet<u32> = t.steps[i].snapshot.tables.iter().map(|x| x.id).collect();
        t.steps[i].changed.dropped = prev_ids
            .into_iter()
            .filter(|id| !cur_ids.contains(id))
            .map(|id| {
                (
                    names.get(&id).cloned().unwrap_or_default(),
                    pos.get(&id).copied().unwrap_or_default(),
                )
            })
            .collect();
    }
}

/// The warnings of a step for the list (down check included).
pub fn step_warnings(s: &Step) -> Vec<Warning> {
    let mut out = s.report.warnings.clone();
    if let Some(d) = &s.down_check {
        for msg in d {
            out.push(Warning {
                stmt: 0,
                line: 0,
                span: 0..0,
                severity: Severity::Warn,
                reason: format!("down does not revert: {msg}"),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::layouts::{load, read_folder};
    use super::*;

    fn demo() -> Timeline {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../demo/migrations/golang-migrate");
        let f = load(&read_folder(&root).unwrap(), None).unwrap();
        build(
            "demo",
            Engine::Postgres,
            "public",
            f.tool,
            &f.migrations,
            &BTreeSet::new(),
        )
    }

    #[test]
    fn snapshot_n_is_the_first_n_files_applied() {
        let t = demo();
        assert_eq!(t.steps.len(), 6);
        for n in 0..=6 {
            let mut d = Design::new("demo", Engine::Postgres, "public");
            for s in &t.steps[..n] {
                apply_sql(&mut d, Engine::Postgres, &s.migration.up);
            }
            let names = |x: &Design| x.tables.iter().map(DTable::qualified).collect::<Vec<_>>();
            assert_eq!(names(t.at(n)), names(&d), "step {n}");
            assert!(design::diff(t.at(n), &d).is_empty(), "step {n}");
        }
        assert_eq!(t.head().tables.len(), 8);
        assert_eq!(t.failed(), 0);
    }

    #[test]
    fn the_broken_down_is_reported_and_the_rest_revert() {
        let t = demo();
        let checks: Vec<Vec<String>> = t
            .steps
            .iter()
            .map(|s| s.down_check.clone().unwrap())
            .collect();
        assert_eq!(checks[3], ["column orders.note remains"]);
        for (i, c) in checks.iter().enumerate() {
            if i != 3 {
                assert!(c.is_empty(), "step {i}: {c:?}");
            }
        }
        assert_eq!(t.steps[3].status, Status::Warnings);
        assert_eq!(t.steps[0].status, Status::Applied);
        // Step 5 has an INSERT: counted, not a warning.
        assert_eq!(t.steps[4].report.data, 1);
        assert_eq!(t.warned(), 1);
    }

    #[test]
    fn highlights_follow_ids_and_cards_stay_put() {
        let t = demo();
        let s4 = &t.steps[3];
        let orders = t.at(4).tables.iter().find(|x| x.name == "orders").unwrap();
        let products = t
            .at(4)
            .tables
            .iter()
            .find(|x| x.name == "products")
            .unwrap();
        assert!(s4.changed.added_tables.is_empty());
        assert_eq!(
            s4.changed.changed_tables,
            [orders.id, products.id].into_iter().collect()
        );
        let added: Vec<&str> = orders
            .columns
            .iter()
            .filter(|c| s4.changed.added_cols.contains(&c.id))
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(added, ["status", "note"]);
        // A rename is a change of the same column, not an add.
        let s6 = &t.steps[5];
        let cust = t
            .head()
            .tables
            .iter()
            .find(|x| x.name == "customers")
            .unwrap();
        let dn = cust
            .columns
            .iter()
            .find(|c| c.name == "display_name")
            .unwrap();
        assert!(s6.changed.changed_cols.contains(&dn.id));
        // Same card position in every snapshot.
        let first = t.at(1).tables[0].pos;
        assert_eq!(t.head().table(t.at(1).tables[0].id).unwrap().pos, first);
    }

    #[test]
    fn skipping_and_failing_steps() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../demo/migrations/golang-migrate");
        let f = load(&read_folder(&root).unwrap(), None).unwrap();
        // Skip step 3 (orders): step 4 alters orders and fails.
        let t = build(
            "d",
            Engine::Postgres,
            "public",
            f.tool,
            &f.migrations,
            &[2].into(),
        );
        assert_eq!(t.steps[2].status, Status::Skipped);
        assert_eq!(t.at(3).tables.len(), t.at(2).tables.len());
        assert_eq!(t.steps[3].status, Status::Failed);
        assert!(
            t.steps[3].report.warnings[0]
                .reason
                .contains("no table orders")
        );
        assert_eq!(t.steps[3].report.warnings[0].line, 3);
    }

    /// Timing for the devlog: 200 migrations (`cargo test --release
    /// timeline_200 -- --ignored --nocapture`).
    #[test]
    #[ignore = "timing only"]
    fn timeline_200_migrations_timing() {
        let mut ms = Vec::new();
        for i in 0..200 {
            let up = if i % 4 == 0 {
                format!(
                    "create table t{i} (id serial primary key, name text not null, created_at timestamptz default now());"
                )
            } else {
                let t = i / 4 * 4;
                format!(
                    "alter table t{t} add column c{i} integer; create index t{t}_c{i}_idx on t{t} (c{i});"
                )
            };
            ms.push(Migration {
                version: format!("{i:06}"),
                key: vec![i as u64],
                name: format!("step_{i}"),
                file: format!("{i:06}_step.up.sql"),
                up,
                down: Some(if i % 4 == 0 {
                    format!("drop table t{i};")
                } else {
                    format!("alter table t{} drop column c{i};", i / 4 * 4)
                }),
                down_file: None,
                date: None,
            });
        }
        let start = std::time::Instant::now();
        let t = build(
            "x",
            Engine::Postgres,
            "public",
            Tool::GolangMigrate,
            &ms,
            &BTreeSet::new(),
        );
        let took = start.elapsed();
        assert_eq!(t.head().tables.len(), 50);
        eprintln!("200 migrations, 50 tables: {took:?}");
    }
}
