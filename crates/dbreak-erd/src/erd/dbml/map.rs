//! X4: DBML syntax tree → design document, and where every design object
//! sits in the text ([`SourceMap`], used by the span-patching printer and
//! the code pane's cursor sync).
//!
//! Identity comes from the previous document: a table / column / FK / index
//! with the same name keeps its id (so selection, positions and the live
//! `origin` survive a re-parse); a table that disappeared while a new one
//! with ≥ 80 % of its column names appeared is a rename, the same for a
//! column that vanished while one of the same type appeared at its place.
//! That is what makes renaming in the code a RENAME in the DDL.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use super::ast::*;
use crate::erd::design::{
    DCheck, DColumn, DEnum, DEnumValue, DFk, DGroup, DIndex, DNote, DTable, Design, FkAction,
    PType, norm_type, singular,
};

/// Where a table's parts are in the text.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TableLoc {
    pub id: u32,
    /// The whole `Table … { … }` statement.
    pub span: Span,
    pub header: Span,
    /// The note was written as `[note: …]` in the header.
    pub note_in_header: bool,
    /// `Note: …` in the body.
    pub note: Option<Span>,
    /// Column id → its line (columns from a `TablePartial` have none).
    pub columns: Vec<(u32, Span)>,
    pub indexes: Option<Span>,
    pub checks: Option<Span>,
    pub close: Span,
}

/// Where an FK is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefAt {
    /// Its own `Ref` statement; `flipped` = written parent first (`<`).
    Standalone { span: Span, flipped: bool },
    /// `[ref: …]` on a column (its id); the span is the setting.
    Inline { column: u32, span: Span },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefLoc {
    pub table: u32,
    pub fk: u32,
    pub at: RefAt,
}

/// Design object → text location, for one parse.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SourceMap {
    pub tables: Vec<TableLoc>,
    pub refs: Vec<RefLoc>,
    /// Junction table id → its `a.x <> b.y` statement.
    pub junctions: Vec<(u32, Span)>,
    pub enums: Vec<(u32, Span)>,
    pub groups: Vec<(u32, Span)>,
    pub notes: Vec<(u32, Span)>,
}

impl SourceMap {
    pub fn table(&self, id: u32) -> Option<&TableLoc> {
        self.tables.iter().find(|t| t.id == id)
    }

    pub fn fk(&self, fk: u32) -> Option<&RefLoc> {
        self.refs.iter().find(|r| r.fk == fk)
    }

    /// The table whose statement holds byte `at` (cursor sync).
    pub fn table_at(&self, at: usize) -> Option<u32> {
        self.tables
            .iter()
            .find(|t| t.span.start <= at && at <= t.span.end)
            .map(|t| t.id)
            .or_else(|| {
                self.junctions
                    .iter()
                    .find(|(_, s)| s.start <= at && at <= s.end)
                    .map(|(id, _)| *id)
            })
    }

    /// The FK whose `Ref` statement / inline ref holds byte `at`.
    pub fn fk_at(&self, at: usize) -> Option<(u32, u32)> {
        self.refs
            .iter()
            .find(|r| {
                let s = match &r.at {
                    RefAt::Standalone { span, .. } | RefAt::Inline { span, .. } => span,
                };
                s.start <= at && at <= s.end
            })
            .map(|r| (r.table, r.fk))
    }
}

/// Result of [`to_design`].
#[derive(Debug, Clone)]
pub struct Mapped {
    pub design: Design,
    pub map: SourceMap,
    /// Name problems (unknown table / column …); syntax errors stay in the
    /// [`Document`].
    pub problems: Vec<Problem>,
}

/// Edit distance, for "did you mean".
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut cur = vec![i + 1];
        for (j, cb) in b.iter().enumerate() {
            let sub = prev[j] + usize::from(ca != *cb);
            cur.push(sub.min(prev[j + 1] + 1).min(cur[j] + 1));
        }
        prev = cur;
    }
    prev[b.len()]
}

/// A close name for an unknown one. Names longer than
/// [`MAX_EDIT_DISTANCE_LEN`](dbreak_core::limits::MAX_EDIT_DISTANCE_LEN)
/// bytes, and candidates whose length alone rules them out, are never
/// compared (S5b #28: the distance is quadratic in the name lengths).
fn did_you_mean<'a>(name: &str, options: impl Iterator<Item = &'a str>) -> String {
    use dbreak_core::limits::MAX_EDIT_DISTANCE_LEN;
    if name.len() > MAX_EDIT_DISTANCE_LEN {
        return String::new();
    }
    let n = name.chars().count();
    options
        .filter(|o| {
            o.len() <= MAX_EDIT_DISTANCE_LEN && n.abs_diff(o.chars().count()) <= 2.max(o.len() / 3)
        })
        .map(|o| (distance(name, o), o))
        .filter(|(d, o)| *d <= 2.max(o.len() / 3))
        .min()
        .map(|(_, o)| format!(" — did you mean `{o}`?"))
        .unwrap_or_default()
}

/// A DBML default as an SQL expression.
fn default_sql(v: &Value) -> String {
    match v {
        Value::Str(s) => format!("'{}'", s.replace('\'', "''")),
        Value::Number(n) => n.clone(),
        Value::Expr(e) => e.clone(),
        Value::Color(c) => format!("'{c}'"),
        Value::Word(w) => w.to_ascii_lowercase(),
    }
}

fn action(v: Option<&Setting>) -> FkAction {
    match v
        .and_then(|s| s.value.as_ref())
        .map(|v| v.text().to_ascii_lowercase())
        .as_deref()
    {
        Some("cascade") => FkAction::Cascade,
        Some("restrict") => FkAction::Restrict,
        Some("set null") => FkAction::SetNull,
        Some("set default") => FkAction::SetDefault,
        _ => FkAction::NoAction,
    }
}

fn str_setting(s: &[Setting], key: &str) -> Option<String> {
    setting(s, key)
        .and_then(|s| s.value.as_ref())
        .map(|v| v.text().to_owned())
}

/// The DBML / PostgreSQL default name of an FK.
pub fn default_fk_name(table: &str, cols: &[String]) -> String {
    format!("{table}_{}_fkey", cols.join("_"))
}

/// A table after `~partial` injection: columns with their spans (when
/// written in the table itself).
struct Flat<'a> {
    ast: &'a Table,
    item: Span,
    columns: Vec<(&'a Column, bool)>,
    indexes: Vec<&'a Index>,
    settings: Vec<&'a Setting>,
}

/// `~partial` injection for one table. Linear: a later partial's column
/// replaces an earlier one's through a name map. What partials add (columns,
/// indexes, one per use) is charged to a per-table cap and to the design's
/// `budget`; past either the remaining partials are skipped and `true` comes
/// back so the caller reports it (S5b #29: a small file could expand into
/// millions of columns).
fn flatten<'a>(
    t: &'a Table,
    item: Span,
    partials: &HashMap<String, &'a Table>,
    budget: &mut usize,
) -> (Flat<'a>, bool) {
    use dbreak_core::limits::MAX_PARTIAL_COLUMNS;
    let mut cols: Vec<Option<(&Column, bool)>> = Vec::new();
    let mut indexes: Vec<&Index> = Vec::new();
    let mut settings: Vec<&Setting> = t.settings.iter().collect();
    let mut injected: HashMap<&str, usize> = HashMap::new();
    let mut used = 0usize;
    let mut capped = false;
    let mut k = 0;
    let mut push_partial = |name: &str, cols: &mut Vec<Option<(&'a Column, bool)>>| {
        if capped {
            return;
        }
        if let Some(p) = partials.get(name) {
            let cost = 1 + p.columns.len() + p.indexes.len();
            if used + cost > MAX_PARTIAL_COLUMNS || cost > *budget {
                capped = true;
                return;
            }
            used += cost;
            *budget -= cost;
            for c in &p.columns {
                // Later partials win over earlier ones.
                if let Some(old) = injected.insert(c.name.as_str(), cols.len()) {
                    cols[old] = None;
                }
                cols.push(Some((c, false)));
            }
            indexes.extend(p.indexes.iter());
            for s in &p.settings {
                if !settings.iter().any(|x| x.key == s.key) {
                    settings.push(s);
                }
            }
        }
    };
    for (name, at, _) in &t.partials {
        while k < *at {
            cols.push(Some((&t.columns[k], true)));
            k += 1;
        }
        push_partial(name, &mut cols);
    }
    while k < t.columns.len() {
        cols.push(Some((&t.columns[k], true)));
        k += 1;
    }
    let mut cols: Vec<(&Column, bool)> = cols.into_iter().flatten().collect();
    // Local definitions override the partials'.
    let local: BTreeSet<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
    cols.retain(|(c, l)| *l || !local.contains(c.name.as_str()));
    indexes.extend(t.indexes.iter());
    (
        Flat {
            ast: t,
            item,
            columns: cols,
            indexes,
            settings,
        },
        capped,
    )
}

/// One relation to make, collected from inline and standalone refs.
struct Rel {
    name: Option<String>,
    child: ColRef,
    op: RelOp,
    parent: ColRef,
    on_delete: FkAction,
    on_update: FkAction,
    at: Locate,
}

enum Locate {
    Standalone {
        span: Span,
        flipped: bool,
    },
    Inline {
        table: usize,
        column: String,
        span: Span,
    },
}

/// Turn a parsed file into a design. `prev` gives the name, engine,
/// default schema, positions and ids to keep.
pub fn to_design(doc: &Document, prev: &Design) -> Mapped {
    let mut d = Design::new(&prev.name, prev.engine, &prev.schema);
    d.next_id = prev.next_id.max(1);
    d.tracked = prev.tracked.clone();
    let mut map = SourceMap::default();
    let mut problems = Vec::new();
    let schema_of = |n: &Name| n.schema.clone().unwrap_or_else(|| prev.schema.clone());

    let partials: HashMap<String, &Table> = doc
        .items
        .iter()
        .filter_map(|i| match &i.kind {
            ItemKind::TablePartial(t) => Some((t.name.name.clone(), t)),
            _ => None,
        })
        .collect();
    let mut flats: Vec<Flat> = Vec::new();
    let mut partial_budget = dbreak_core::limits::MAX_INJECTED_COLUMNS;
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for it in &doc.items {
        if let ItemKind::Table(t) = &it.kind {
            let q = format!("{}.{}", schema_of(&t.name), t.name.name);
            if !seen.insert(q.clone()) {
                problems.push(Problem::error(
                    t.name.span.clone(),
                    format!("table `{}` is defined twice", t.name.text()),
                ));
                continue;
            }
            for (p, _, span) in &t.partials {
                if !partials.contains_key(p) {
                    problems.push(Problem::error(
                        span.clone(),
                        format!("no TablePartial `{p}`"),
                    ));
                }
            }
            let (flat, capped) = flatten(t, it.span.clone(), &partials, &mut partial_budget);
            if capped {
                problems.push(Problem::error(
                    t.name.span.clone(),
                    format!(
                        "table `{}`: TablePartials add more than {} columns and indexes; the rest are skipped",
                        t.name.text(),
                        dbreak_core::limits::MAX_PARTIAL_COLUMNS
                    ),
                ));
            }
            flats.push(flat);
        }
    }

    // ---- table identity: same name, else a rename (≥ 80 % same columns)
    let mut tid: Vec<Option<u32>> = vec![None; flats.len()];
    let mut used: BTreeSet<u32> = BTreeSet::new();
    for (k, f) in flats.iter().enumerate() {
        let q = format!("{}.{}", schema_of(&f.ast.name), f.ast.name.name);
        if let Some(p) = prev.tables.iter().find(|p| p.qualified() == q && !p.nm) {
            tid[k] = Some(p.id);
            used.insert(p.id);
        }
    }
    for (k, f) in flats.iter().enumerate() {
        if tid[k].is_some() {
            continue;
        }
        let names: BTreeSet<&str> = f.columns.iter().map(|(c, _)| c.name.as_str()).collect();
        let best = prev
            .tables
            .iter()
            .filter(|p| !used.contains(&p.id) && !p.nm && p.schema == schema_of(&f.ast.name))
            .filter_map(|p| {
                let pn: BTreeSet<&str> = p.columns.iter().map(|c| c.name.as_str()).collect();
                let common = names.intersection(&pn).count();
                let score = common as f32 / names.len().max(pn.len()).max(1) as f32;
                (score >= 0.8).then_some((p.id, score))
            })
            .max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((id, _)) = best {
            tid[k] = Some(id);
            used.insert(id);
        }
    }

    // ---- enums first (columns may name them)
    for it in &doc.items {
        if let ItemKind::Enum(e) = &it.kind {
            let schema = schema_of(&e.name);
            let old = prev
                .enums
                .iter()
                .find(|x| x.schema == schema && x.name == e.name.name);
            let id = old.map(|o| o.id).unwrap_or_else(|| d.fresh_id());
            d.enums.push(DEnum {
                id,
                schema,
                name: e.name.name.clone(),
                values: e
                    .values
                    .iter()
                    .map(|v| DEnumValue {
                        name: v.name.clone(),
                        note: v.note.clone(),
                    })
                    .collect(),
                pos: old.map(|o| o.pos).unwrap_or([f32::NAN, f32::NAN]),
            });
            map.enums.push((id, it.span.clone()));
        }
    }

    // ---- tables and columns
    let mut aliases: HashMap<String, usize> = HashMap::new();
    for (k, f) in flats.iter().enumerate() {
        let schema = schema_of(&f.ast.name);
        let old = tid[k].and_then(|id| prev.table(id));
        let id = tid[k].unwrap_or_else(|| d.fresh_id());
        if let Some(a) = &f.ast.alias {
            aliases.insert(a.clone(), k);
        }
        let header_note = f
            .settings
            .iter()
            .find(|s| s.key == "note")
            .and_then(|s| s.value.as_ref())
            .map(|v| v.text().to_owned());
        let body_note = f.ast.note.as_ref().map(|n| n.0.clone());
        let mut t = DTable {
            id,
            origin: old.and_then(|o| o.origin.clone()),
            known: old.and_then(|o| o.known.clone()),
            schema,
            name: f.ast.name.name.clone(),
            comment: body_note.clone().or(header_note.clone()),
            pos: old.map(|o| o.pos).unwrap_or([f32::NAN, f32::NAN]),
            pk_name: old.and_then(|o| o.pk_name.clone()),
            color: f
                .settings
                .iter()
                .find(|s| s.key == "headercolor")
                .and_then(|s| s.value.as_ref())
                .map(|v| v.text().to_owned()),
            checks: f
                .ast
                .checks
                .iter()
                .map(|c| DCheck {
                    name: c.name.clone(),
                    expr: c.expr.clone(),
                })
                .collect(),
            ..Default::default()
        };
        let mut loc = TableLoc {
            id,
            span: f.item.clone(),
            header: f.ast.header.clone(),
            note_in_header: body_note.is_none() && header_note.is_some(),
            note: f.ast.note.as_ref().map(|n| n.1.clone()),
            indexes: f.ast.indexes_span.clone(),
            checks: f.ast.checks_span.clone(),
            close: f.ast.close.clone(),
            ..Default::default()
        };
        // Column identity: by name, then a vanished column of the same type
        // (or at the same place) is a rename.
        let mut col_ids: Vec<Option<u32>> = vec![None; f.columns.len()];
        let mut cused: BTreeSet<u32> = BTreeSet::new();
        if let Some(o) = old {
            for (j, (c, _)) in f.columns.iter().enumerate() {
                if let Some(p) = o.columns.iter().find(|p| p.name == c.name) {
                    col_ids[j] = Some(p.id);
                    cused.insert(p.id);
                }
            }
            for (j, (col, _)) in f.columns.iter().enumerate() {
                if col_ids[j].is_some() {
                    continue;
                }
                let ty = norm_type(&col.ty);
                let free: Vec<(usize, &DColumn)> = o
                    .columns
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| {
                        !cused.contains(&p.id) && !f.columns.iter().any(|(c, _)| c.name == p.name)
                    })
                    .collect();
                let pick = free
                    .iter()
                    .find(|(i, _)| *i == j)
                    .or_else(|| {
                        free.iter()
                            .find(|(_, p)| norm_type(&p.type_sql(prev.engine)) == ty)
                    })
                    .map(|(_, p)| p.id);
                if let Some(pid) = pick {
                    col_ids[j] = Some(pid);
                    cused.insert(pid);
                }
            }
        }
        for (j, (c, local)) in f.columns.iter().enumerate() {
            let cid = col_ids[j].unwrap_or_else(|| d.fresh_id());
            let prev_col = old.and_then(|o| o.col(cid));
            let mut col = column(c);
            col.id = cid;
            if let Some(p) = prev_col {
                col.origin = p.origin.clone();
                col.unique_name = p.unique_name.clone();
                col.generated = p.generated.clone();
                col.attrs = p.attrs.clone();
                // Same type in another spelling: keep the old spelling.
                let same = norm_type(&p.type_sql(prev.engine))
                    == norm_type(&col.type_sql(prev.engine))
                    || (p.is_auto()
                        && col.is_auto()
                        && norm_type(&c.ty) == norm_type(&p.type_sql(prev.engine)));
                if same {
                    col.ty = p.ty;
                    col.raw = p.raw.clone();
                }
                if col.auto
                    && col.default.is_none()
                    && p.default
                        .as_deref()
                        .is_some_and(|x| x.starts_with("nextval("))
                {
                    col.default = p.default.clone();
                    col.auto = p.auto;
                }
            }
            for s in &c.settings {
                if s.key == "check"
                    && let Some(v) = &s.value
                {
                    t.checks.push(DCheck {
                        name: None,
                        expr: v.text().to_owned(),
                    });
                }
            }
            if *local {
                loc.columns.push((cid, c.span.clone()));
            }
            t.columns.push(col);
        }
        // Indexes (`(a, b) [pk]` = composite primary key).
        for ix in &f.indexes {
            let mut cols = Vec::new();
            let mut exprs = false;
            for (p, _) in &ix.parts {
                match p {
                    IndexPart::Column(n) => match t.columns.iter().find(|c| &c.name == n) {
                        Some(c) => cols.push(c.id),
                        None => problems.push(Problem::error(
                            ix.span.clone(),
                            format!(
                                "no column `{n}` in `{}`{}",
                                t.name,
                                did_you_mean(n, t.columns.iter().map(|c| c.name.as_str()))
                            ),
                        )),
                    },
                    IndexPart::Expr(_) => exprs = true,
                }
            }
            if exprs {
                problems.push(Problem::warning(
                    ix.span.clone(),
                    "expression indexes stay in the code but are not part of the design (no DDL)",
                ));
                continue;
            }
            if cols.len() != ix.parts.len() || cols.is_empty() {
                continue;
            }
            if setting(&ix.settings, "pk").is_some()
                || setting(&ix.settings, "primary key").is_some()
            {
                for c in &mut t.columns {
                    if cols.contains(&c.id) {
                        c.pk = true;
                        c.nullable = false;
                    }
                }
                continue;
            }
            let unique = setting(&ix.settings, "unique").is_some();
            let names: Vec<String> = cols
                .iter()
                .filter_map(|c| t.col(*c).map(|c| c.name.clone()))
                .collect();
            // The same index before: by name, else by what it does.
            let given = str_setting(&ix.settings, "name");
            let free = |i: &&DIndex| !t.indexes.iter().any(|x| x.id == i.id);
            let old_ix = old.and_then(|o| {
                let same = |i: &&DIndex| {
                    i.unique == unique
                        && i.columns
                            .iter()
                            .filter_map(|c| o.col(*c).map(|c| c.name.clone()))
                            .collect::<Vec<_>>()
                            == names
                };
                o.indexes
                    .iter()
                    .filter(free)
                    .find(|i| given.as_deref() == Some(i.name.as_str()) && same(i))
                    .or_else(|| {
                        o.indexes
                            .iter()
                            .filter(free)
                            .find(|i| given.is_none() && same(i))
                    })
            });
            let name = given
                .clone()
                .or_else(|| old_ix.map(|i| i.name.clone()))
                .unwrap_or_else(|| {
                    format!(
                        "{}_{}_{}",
                        t.name,
                        names.join("_"),
                        if unique { "key" } else { "idx" }
                    )
                });
            let id = old_ix.map(|i| i.id).unwrap_or_else(|| d.fresh_id());
            t.indexes.push(DIndex {
                id,
                name,
                columns: cols,
                unique,
                method: old_ix.and_then(|i| i.method.clone()),
                tail: old_ix.and_then(|i| i.tail.clone()),
                constraint: old_ix.is_some_and(|i| i.constraint),
            });
        }
        // An expression index has no DBML form here: it stays as it is.
        for i in old.map(|o| o.indexes.as_slice()).unwrap_or_default() {
            if i.columns.is_empty() && i.tail.is_some() {
                t.indexes.push(i.clone());
            }
        }
        d.tables.push(t);
        map.tables.push(loc);
    }

    // ---- relations
    let mut rels: Vec<Rel> = Vec::new();
    for (k, f) in flats.iter().enumerate() {
        for (c, _) in &f.columns {
            for r in &c.refs {
                let me = ColRef {
                    table: f.ast.name.clone(),
                    columns: vec![c.name.clone()],
                    span: c.span.clone(),
                };
                let (child, parent, op) = match r.op {
                    RelOp::Lt => (r.target.clone(), me, RelOp::Gt),
                    op => (me, r.target.clone(), op),
                };
                rels.push(Rel {
                    name: None,
                    child,
                    op,
                    parent,
                    on_delete: FkAction::NoAction,
                    on_update: FkAction::NoAction,
                    at: Locate::Inline {
                        table: k,
                        column: c.name.clone(),
                        span: r.span.clone(),
                    },
                });
            }
        }
    }
    for it in &doc.items {
        if let ItemKind::Ref(r) = &it.kind {
            let flipped = r.op == RelOp::Lt;
            let (child, parent, op) = if flipped {
                (r.right.clone(), r.left.clone(), RelOp::Gt)
            } else {
                (r.left.clone(), r.right.clone(), r.op)
            };
            rels.push(Rel {
                name: r.name.clone(),
                child,
                op,
                parent,
                on_delete: action(setting(&r.settings, "delete")),
                on_update: action(setting(&r.settings, "update")),
                at: Locate::Standalone {
                    span: it.span.clone(),
                    flipped,
                },
            });
        }
    }
    // Resolve `table` (alias, schema.table, table in the default schema,
    // else a unique name in any schema) → index into d.tables.
    let resolve = |d: &Design, n: &Name| -> Result<usize, Problem> {
        if n.schema.is_none()
            && let Some(&k) = aliases.get(&n.name)
        {
            return Ok(k);
        }
        let q = format!("{}.{}", schema_of(n), n.name);
        if let Some(k) = d.tables.iter().position(|t| t.qualified() == q) {
            return Ok(k);
        }
        if n.schema.is_none() {
            let any: Vec<usize> = (0..d.tables.len())
                .filter(|&k| d.tables[k].name == n.name)
                .collect();
            if let [k] = any.as_slice() {
                return Ok(*k);
            }
        }
        Err(Problem::error(
            n.span.clone(),
            format!(
                "unknown table `{}`{}",
                n.text(),
                did_you_mean(&n.name, d.tables.iter().map(|t| t.name.as_str()))
            ),
        ))
    };
    let cols_of = |d: &Design, k: usize, r: &ColRef| -> Result<Vec<u32>, Problem> {
        let t = &d.tables[k];
        r.columns
            .iter()
            .map(|n| {
                t.columns
                    .iter()
                    .find(|c| &c.name == n)
                    .map(|c| c.id)
                    .ok_or_else(|| {
                        Problem::error(
                            r.span.clone(),
                            format!(
                                "no column `{n}` in `{}`{}",
                                t.name,
                                did_you_mean(n, t.columns.iter().map(|c| c.name.as_str()))
                            ),
                        )
                    })
            })
            .collect()
    };
    let mut one_to_one: Vec<(usize, Vec<u32>)> = Vec::new();
    for r in rels {
        let res = (|| -> Result<(), Problem> {
            let ck = resolve(&d, &r.child.table)?;
            let pk = resolve(&d, &r.parent.table)?;
            let ccols = cols_of(&d, ck, &r.child)?;
            let pcols = cols_of(&d, pk, &r.parent)?;
            if ccols.len() != pcols.len() {
                return Err(Problem::error(
                    // `a.(x, y) < b.(z)`: the parent is written first.
                    r.child.span.start.min(r.parent.span.start)
                        ..r.child.span.end.max(r.parent.span.end),
                    "both sides need the same number of columns",
                ));
            }
            if r.op == RelOp::ManyToMany {
                let span = match &r.at {
                    Locate::Standalone { span, .. } | Locate::Inline { span, .. } => span.clone(),
                };
                let j = junction(&mut d, prev, ck, &ccols, pk, &pcols);
                map.junctions.push((j, span));
                return Ok(());
            }
            let child_id = d.tables[ck].id;
            let parent_id = d.tables[pk].id;
            let cnames: Vec<String> = r.child.columns.clone();
            let old = prev.table(child_id).and_then(|o| {
                o.fks.iter().find(|f| {
                    f.ref_table == parent_id
                        && f.columns
                            .iter()
                            .filter_map(|c| o.col(*c).map(|c| c.name.clone()))
                            .collect::<Vec<_>>()
                            == cnames
                })
            });
            if d.tables[ck]
                .fks
                .iter()
                .any(|f| f.columns == ccols && f.ref_table == parent_id && f.ref_columns == pcols)
            {
                let span = match &r.at {
                    Locate::Standalone { span, .. } | Locate::Inline { span, .. } => span.clone(),
                };
                return Err(Problem::warning(span, "this relation is already defined"));
            }
            let id = old
                .map(|f| f.id)
                .filter(|i| d.tables.iter().all(|t| t.fks.iter().all(|f| f.id != *i)))
                .unwrap_or_else(|| d.fresh_id());
            let name = r
                .name
                .clone()
                .or_else(|| old.map(|f| f.name.clone()))
                .unwrap_or_else(|| default_fk_name(&d.tables[ck].name, &cnames));
            d.tables[ck].fks.push(DFk {
                id,
                name,
                columns: ccols.clone(),
                ref_table: parent_id,
                ref_columns: pcols,
                on_delete: r.on_delete,
                on_update: r.on_update,
                child_required: old.is_some_and(|f| f.child_required),
                ..Default::default()
            });
            if r.op == RelOp::OneToOne {
                one_to_one.push((ck, ccols));
            }
            let at = match r.at {
                Locate::Standalone { span, flipped } => RefAt::Standalone { span, flipped },
                Locate::Inline {
                    table,
                    column,
                    span,
                } => {
                    let cid = d.tables[table]
                        .columns
                        .iter()
                        .find(|c| c.name == column)
                        .map(|c| c.id)
                        .unwrap_or_default();
                    RefAt::Inline { column: cid, span }
                }
            };
            map.refs.push(RefLoc {
                table: child_id,
                fk: id,
                at,
            });
            Ok(())
        })();
        if let Err(p) = res {
            problems.push(p);
        }
    }
    for (k, cols) in one_to_one {
        let t = &mut d.tables[k];
        if cols.len() == 1 {
            if let Some(c) = t.col_mut(cols[0])
                && !c.pk
            {
                c.unique = true;
            }
        } else {
            let pk: Vec<u32> = t.columns.iter().filter(|c| c.pk).map(|c| c.id).collect();
            let has = pk == cols || t.indexes.iter().any(|i| i.unique && i.columns == cols);
            if !has {
                let id = d.next_id;
                d.next_id += 1;
                let names: Vec<String> = cols
                    .iter()
                    .filter_map(|c| t.col(*c).map(|c| c.name.clone()))
                    .collect();
                t.indexes.push(DIndex {
                    id,
                    name: format!("{}_{}_key", t.name, names.join("_")),
                    columns: cols,
                    unique: true,
                    ..Default::default()
                });
            }
        }
    }

    // ---- groups, sticky notes
    for it in &doc.items {
        match &it.kind {
            ItemKind::TableGroup(g) => {
                let mut tables = Vec::new();
                for n in &g.tables {
                    match resolve(&d, n) {
                        Ok(k) => tables.push(d.tables[k].id),
                        Err(p) => problems.push(p),
                    }
                }
                let id = prev
                    .groups
                    .iter()
                    .find(|x| x.name == g.name)
                    .map(|x| x.id)
                    .unwrap_or_else(|| d.fresh_id());
                d.groups.push(DGroup {
                    id,
                    name: g.name.clone(),
                    tables,
                    color: str_setting(&g.settings, "color"),
                    note: g.note.clone().or_else(|| str_setting(&g.settings, "note")),
                });
                map.groups.push((id, it.span.clone()));
            }
            ItemKind::Note(n) => {
                let old = prev.notes.iter().find(|x| x.name == n.name);
                let id = old.map(|x| x.id).unwrap_or_else(|| d.fresh_id());
                d.notes.push(DNote {
                    id,
                    name: n.name.clone(),
                    text: n.text.clone(),
                    color: str_setting(&n.settings, "color"),
                    pos: old.map(|x| x.pos).unwrap_or([f32::NAN, f32::NAN]),
                });
                map.notes.push((id, it.span.clone()));
            }
            _ => {}
        }
    }
    place_new(&mut d);
    d.sync_fks();
    Mapped {
        design: d,
        map,
        problems,
    }
}

/// One DBML column → a design column (id 0).
fn column(c: &Column) -> DColumn {
    let s = &c.settings;
    let has = |k: &str| setting(s, k).is_some();
    let pk = has("pk") || has("primary key");
    let t = norm_type(&c.ty);
    let (ty, raw) = match t.as_str() {
        "serial" => (PType::Serial, String::new()),
        "bigserial" => (PType::BigSerial, String::new()),
        _ => (PType::parse(&c.ty), c.ty.clone()),
    };
    DColumn {
        id: 0,
        origin: None,
        name: c.name.clone(),
        ty,
        raw,
        nullable: !pk && !has("not null"),
        default: setting(s, "default")
            .and_then(|x| x.value.as_ref())
            .map(default_sql),
        pk,
        unique: has("unique"),
        auto: has("increment"),
        comment: str_setting(s, "note"),
        ..Default::default()
    }
}

/// `a <> b`: a junction table `a_b` (kept from `prev` when it is there).
fn junction(
    d: &mut Design,
    prev: &Design,
    ak: usize,
    acols: &[u32],
    bk: usize,
    bcols: &[u32],
) -> u32 {
    let (a, b) = (d.tables[ak].clone(), d.tables[bk].clone());
    let name = format!("{}_{}", a.name, b.name);
    let old = prev
        .tables
        .iter()
        .find(|t| t.nm && t.name == name && t.schema == a.schema);
    let mut cols = Vec::new();
    let mut fks = Vec::new();
    for (side, (t, keys)) in [(&a, acols), (&b, bcols)].into_iter().enumerate() {
        let mut ids = Vec::new();
        for k in keys {
            let Some(key) = t.col(*k) else { continue };
            let mut cname = format!("{}_{}", singular(&t.name), key.name);
            if a.name == b.name {
                cname = format!("{cname}_{}", if side == 0 { "a" } else { "b" });
            }
            let (ty, raw) = match (key.ty, key.raw.trim()) {
                (PType::Serial, "") => (PType::Integer, String::new()),
                (PType::BigSerial, "") => (PType::BigInt, String::new()),
                (ty, raw) => match norm_type(raw).as_str() {
                    "serial" => (PType::Integer, "integer".to_owned()),
                    "bigserial" => (PType::BigInt, "bigint".to_owned()),
                    _ => (ty, raw.to_owned()),
                },
            };
            let id = old
                .and_then(|o| o.columns.iter().find(|c| c.name == cname))
                .map(|c| c.id)
                .unwrap_or_else(|| d.fresh_id());
            ids.push(id);
            cols.push(DColumn {
                id,
                origin: old.and_then(|o| o.col(id)).and_then(|c| c.origin.clone()),
                name: cname,
                ty,
                raw,
                nullable: false,
                pk: true,
                ..Default::default()
            });
        }
        let fid = old
            .and_then(|o| o.fks.iter().find(|f| f.ref_table == t.id))
            .map(|f| f.id)
            .unwrap_or_else(|| d.fresh_id());
        let names: Vec<String> = cols
            .iter()
            .filter(|c| ids.contains(&c.id))
            .map(|c| c.name.clone())
            .collect();
        fks.push(DFk {
            id: fid,
            name: default_fk_name(&name, &names),
            columns: ids,
            ref_table: t.id,
            ref_columns: keys.to_vec(),
            on_delete: FkAction::Cascade,
            ..Default::default()
        });
    }
    let id = old.map(|o| o.id).unwrap_or_else(|| d.fresh_id());
    d.tables.push(DTable {
        id,
        origin: old.and_then(|o| o.origin.clone()),
        known: old.and_then(|o| o.known.clone()),
        schema: a.schema.clone(),
        name,
        columns: cols,
        fks,
        pos: old.map(|o| o.pos).unwrap_or([f32::NAN, f32::NAN]),
        nm: true,
        ..Default::default()
    });
    id
}

/// Give new tables / enums / notes a place: a layered layout when nothing
/// had one yet (an imported file), else a column right of the others.
fn place_new(d: &mut Design) {
    let placed = |p: &[f32; 2]| !p[0].is_nan();
    let any_placed = d.tables.iter().any(|t| placed(&t.pos));
    if !any_placed && !d.tables.is_empty() {
        let rects = crate::erd::layout::layout(&d.to_model(), &Default::default());
        for (k, t) in d.tables.iter_mut().enumerate() {
            let r = rects.get(&t.qualified());
            t.pos = r
                .map(|r| [r.min.x.round(), r.min.y.round()])
                .unwrap_or([(k % 4) as f32 * 300.0, (k / 4) as f32 * 260.0]);
        }
    } else {
        let right = d
            .tables
            .iter()
            .filter(|t| placed(&t.pos))
            .map(|t| t.pos[0])
            .fold(f32::MIN, f32::max);
        let mut y = 0.0;
        for t in d.tables.iter_mut().filter(|t| !placed(&t.pos)) {
            t.pos = [right + 320.0, y];
            y += 260.0;
        }
    }
    let bottom = d
        .tables
        .iter()
        .map(|t| t.pos[1] + 240.0)
        .fold(0.0_f32, f32::max);
    let mut x = 0.0;
    for e in d.enums.iter_mut().filter(|e| !placed(&e.pos)) {
        e.pos = [x, bottom + 60.0];
        x += 220.0;
    }
    for n in d.notes.iter_mut().filter(|n| !placed(&n.pos)) {
        n.pos = [x, bottom + 60.0];
        x += 240.0;
    }
}

/// Column names of `ids` in `t` (for printing).
pub(super) fn names(t: &DTable, ids: &[u32]) -> Vec<String> {
    ids.iter()
        .filter_map(|i| t.col(*i).map(|c| c.name.clone()))
        .collect()
}

/// Is `t` a junction that prints as one `<>` line?
pub(super) fn nm_pair(t: &DTable) -> Option<(&DFk, &DFk)> {
    if !t.nm {
        return None;
    }
    let [a, b] = t.fks.as_slice() else {
        return None;
    };
    let own: BTreeMap<u32, ()> = t.columns.iter().map(|c| (c.id, ())).collect();
    let covered: BTreeSet<u32> = a.columns.iter().chain(&b.columns).copied().collect();
    (covered.len() == own.len()).then_some((a, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn did_you_mean_skips_huge_names_quickly() {
        let big = "a".repeat(500_000);
        let other = format!("{big}b");
        let t = std::time::Instant::now();
        assert_eq!(did_you_mean(&big, [other.as_str()].into_iter()), "");
        assert_eq!(
            did_you_mean("ordrs", ["orders", other.as_str()].into_iter()),
            " — did you mean `orders`?"
        );
        assert!(t.elapsed().as_secs() < 1);
    }
}
