//! W3b: schema compare and the migration script (dev → prod). Pure and
//! tested; the Compare window / tab live in `app/compare.rs`.
//!
//! Two introspected schemas (or a W3a design against a schema) become two
//! [`Design`]s. Both are normalised first (a sequence default or an
//! identity / auto-increment / rowid integer is a `serial`), the source side
//! is ported to the target's engine when the engines differ (portable
//! types, `now()` = `current_timestamp`), and columns whose types or
//! defaults only differ in spelling take the target's text. What is left
//! are real differences: shown as a tree (table → column / key / index /
//! FK), and turned into a script by the W3a [`design::diff`] +
//! [`ddl_gen::ddl_for`] in the target's dialect, dependency ordered, drops
//! only when asked for, with a header comment.
//!
//! Tables and columns are matched by name (a rename shows as a drop + an
//! add); indexes and FKs by what they do (columns, target, rules).

use std::collections::BTreeSet;

use super::ddl_gen::{self, Statement};
use super::design::{self, Change, DColumn, DTable, Design, IndexDef, PType, TableRef};

use crate::model::{Engine, TableInfo};
use dbreak_core::text;

/// What the user ticked in the Compare window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    /// `A → B`: make the right side (B) like the left (A); the script runs
    /// on B. `false` = `B → A`.
    pub left_to_right: bool,
    /// DROP TABLE / DROP COLUMN / lone index, FK and key drops.
    pub include_drops: bool,
    pub ignore_comments: bool,
    /// Indexes match on columns + uniqueness only (engines invent names).
    pub ignore_index_names: bool,
    pub ignore_column_order: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            left_to_right: true,
            include_drops: false,
            ignore_comments: false,
            ignore_index_names: true,
            ignore_column_order: true,
        }
    }
}

/// One side of a comparison: where it comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SideInfo {
    /// Data source name (or `design <name>`).
    pub source: String,
    pub schema: String,
    pub engine: Engine,
}

impl SideInfo {
    pub fn label(&self) -> String {
        format!("{} / {}", self.source, self.schema)
    }
}

/// Where a table or an item exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    OnlyLeft,
    OnlyRight,
    Changed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    Column,
    PrimaryKey,
    Index,
    ForeignKey,
    Comment,
    ColumnOrder,
}

impl ItemKind {
    pub fn label(self) -> &'static str {
        match self {
            ItemKind::Column => "column",
            ItemKind::PrimaryKey => "primary key",
            ItemKind::Index => "index",
            ItemKind::ForeignKey => "foreign key",
            ItemKind::Comment => "comment",
            ItemKind::ColumnOrder => "column order",
        }
    }
}

/// A difference inside a table.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemDiff {
    pub kind: ItemKind,
    pub name: String,
    pub presence: Presence,
    /// What differs (`type integer vs bigint`); empty for only-left/right.
    pub what: Vec<String>,
    /// The definition on each side, for the side-by-side detail.
    pub left: Option<String>,
    pub right: Option<String>,
}

/// A table that is on one side only, or differs.
#[derive(Debug, Clone, PartialEq)]
pub struct TableDiff {
    pub name: String,
    pub presence: Presence,
    pub items: Vec<ItemDiff>,
    pub left: Option<String>,
    pub right: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Comparison {
    pub left: SideInfo,
    pub right: SideInfo,
    pub options: Options,
    /// Sorted by table name.
    pub tables: Vec<TableDiff>,
    /// The changes the script makes (drops filtered as asked).
    pub changes: Vec<Change>,
    pub stmts: Vec<Statement>,
    /// Drops in the diff that the script leaves out (`include_drops` off).
    pub drops_left_out: usize,
    /// Header + statements, ready for a console / file.
    pub script: String,
}

impl Comparison {
    /// The side the script runs on.
    pub fn target(&self) -> &SideInfo {
        if self.options.left_to_right {
            &self.right
        } else {
            &self.left
        }
    }

    pub fn source(&self) -> &SideInfo {
        if self.options.left_to_right {
            &self.left
        } else {
            &self.right
        }
    }

    /// Number of differences (tables on one side + items of changed ones).
    pub fn count(&self) -> usize {
        self.tables
            .iter()
            .map(|t| match t.presence {
                Presence::Changed => t.items.len(),
                _ => 1,
            })
            .sum()
    }

    pub fn runnable(&self) -> usize {
        self.stmts.iter().filter(|s| s.runnable).count()
    }
}

/// The tables of `schema` as a design (the input of [`compare`]).
pub fn side_design(engine: Engine, schema: &str, tables: &[TableInfo]) -> Design {
    Design::from_schema(schema, engine, schema, tables)
}

/// Compare `left` (A) with `right` (B). `generated` goes in the header
/// (the caller passes the local time; tests pass a fixed text).
pub fn compare(
    left: &SideInfo,
    left_d: &Design,
    right: &SideInfo,
    right_d: &Design,
    opt: &Options,
    generated: &str,
) -> Comparison {
    let (src_d, tgt_d) = if opt.left_to_right {
        (left_d, right_d)
    } else {
        (right_d, left_d)
    };
    let tgt_info = if opt.left_to_right { right } else { left };
    let engine = tgt_info.engine;
    let cross = src_d.engine != engine;
    let sqlite = cross && (src_d.engine == Engine::Sqlite || engine == Engine::Sqlite);

    let mut t = tgt_d.clone();
    normalize(&mut t);
    t.engine = engine;
    let mut s = src_d.clone();
    normalize(&mut s);
    let mut not_ported = Vec::new();
    if cross {
        not_ported = port(&mut s, engine);
    } else {
        rehome(&mut s, &t);
    }
    // The source moves into the target's schema; tables and columns match by name.
    s.schema = t.schema.clone();
    for st in &mut s.tables {
        st.schema = t.schema.clone();
        st.origin = None;
        for c in &mut st.columns {
            c.origin = None;
        }
    }
    s.own_all(&t);
    if opt.ignore_comments {
        for d in [&mut s, &mut t] {
            for tb in &mut d.tables {
                tb.comment = None;
                for c in &mut tb.columns {
                    c.comment = None;
                }
            }
        }
    }
    reconcile(&mut s, &t, engine, cross, sqlite);

    // ---- the tree, in left / right terms
    let (l, r) = if opt.left_to_right {
        (&s, &t)
    } else {
        (&t, &s)
    };
    let tables = tree(l, r, engine, cross, sqlite, opt);

    // ---- the script
    let mut changes = design::diff(&t, &s);
    replace_indexes(&s, &t, &mut changes, !opt.ignore_index_names);
    let mut kept_unique = 0;
    if !opt.include_drops {
        // Losing a UNIQUE is a drop too, though it is part of a column edit.
        changes.retain_mut(|c| {
            let Change::AlterColumn { old, new, .. } = c else {
                return true;
            };
            if !old.unique || new.unique {
                return true;
            }
            kept_unique += 1;
            new.unique = true;
            design::column_changed(engine, old, new)
        });
    }
    let all = changes.len();
    if !opt.include_drops {
        let keep: Vec<bool> = changes.iter().map(|c| !is_drop(c, &changes, &t)).collect();
        let mut i = 0;
        changes.retain(|_| {
            i += 1;
            keep[i - 1]
        });
    }
    let drops_left_out = all - changes.len() + kept_unique;
    let dialect = crate::dialect::dialect(engine);
    let mut stmts = ddl_gen::ddl_for(&changes, dialect);
    stmts.extend(notes(&s, &t, opt));
    stmts.extend(not_ported.into_iter().map(note));

    let mut cmp = Comparison {
        left: left.clone(),
        right: right.clone(),
        options: opt.clone(),
        tables,
        changes,
        stmts,
        drops_left_out,
        script: String::new(),
    };
    cmp.script = format!("{}\n{}", header(&cmp, generated), body(&cmp));
    cmp
}

// ------------------------------------------------------------ normalising

/// A sequence default or an auto-increment integer is a `serial`, so PG
/// `serial`, PG identity, MySQL `auto_increment` and SQLite's rowid key
/// all read the same.
fn normalize(d: &mut Design) {
    for t in &mut d.tables {
        for c in &mut t.columns {
            let seq = c
                .default
                .as_deref()
                .is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("nextval("));
            if seq {
                c.default = None;
                c.auto = true;
            }
            if c.is_auto() {
                let p = if c.raw.trim().is_empty() {
                    c.ty
                } else {
                    portable(&c.raw)
                };
                let to = match p {
                    PType::Integer | PType::Serial => Some(PType::Serial),
                    PType::BigInt | PType::BigSerial => Some(PType::BigSerial),
                    _ => None,
                };
                if let Some(to) = to {
                    c.ty = to;
                    c.raw.clear();
                    c.auto = false;
                }
            }
        }
    }
}

/// [`PType::parse`] plus MySQL's boolean (`tinyint(1)`).
fn portable(raw: &str) -> PType {
    let t = design::norm_type(raw);
    if t == "tinyint(1)" || t == "bit(1)" {
        return PType::Boolean;
    }
    PType::parse(raw)
}

/// The source's own schema name in types, casts and expressions becomes the
/// target's: comparing `dev` with `prod` must not tie `prod.orders.status`
/// to the enum `dev.order_status`. PostgreSQL prints the name of a type in
/// `public` bare, so a type only the source spells with its schema is read
/// the way the target prints it.
fn rehome(s: &mut Design, t: &Design) {
    if s.schema == t.schema || s.schema.is_empty() || t.schema.is_empty() {
        return;
    }
    let from = [
        format!("{}.", s.schema),
        format!("\"{}\".", s.schema.replace('"', "\"\"")),
    ];
    let to = if t.schema == "public" {
        String::new()
    } else {
        format!(
            "{}.",
            crate::dialect::dialect(t.engine).quote_name(&t.schema)
        )
    };
    let fix = |x: &mut String| *x = replace_prefix(x, &from, &to);
    for st in &mut s.tables {
        let tt = t.tables.iter().find(|x| x.name == st.name);
        for c in &mut st.columns {
            fix(&mut c.raw);
            // `mood` of `public` against the target's own `prod.mood`.
            if s.schema == "public"
                && let Some(tc) = tt.and_then(|t| t.columns.iter().find(|x| x.name == c.name))
                && PType::parse(&c.raw) == PType::Custom
                && tc.raw == format!("{to}{}", c.raw)
            {
                c.raw = tc.raw.clone();
            }
            c.default.iter_mut().for_each(fix);
            c.generated.iter_mut().for_each(fix);
        }
        st.checks.iter_mut().for_each(|k| fix(&mut k.expr));
        st.indexes
            .iter_mut()
            .filter_map(|i| i.tail.as_mut())
            .for_each(fix);
    }
}

/// `text` with every `from` at the start of a name (outside `'…'`) as `to`.
fn replace_prefix(text: &str, from: &[String], to: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut quoted = false;
    let mut before = ' ';
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        let name_goes_on = before.is_alphanumeric() || matches!(before, '_' | '$' | '.' | '"');
        if !quoted
            && !name_goes_on
            && let Some(f) = from.iter().find(|f| rest.starts_with(f.as_str()))
        {
            out.push_str(to);
            rest = &rest[f.len()..];
            before = ' ';
            continue;
        }
        if ch == '\'' {
            quoted = !quoted;
        }
        out.push(ch);
        before = ch;
        rest = &rest[ch.len_utf8()..];
    }
    out
}

/// Rewrite a design of another engine for `to`: portable types (types the
/// portable set does not know stay as written), defaults without casts.
/// Expressions (CHECKs, generated columns, partial / expression indexes)
/// are the source engine's own language: left out, with a line for each.
fn port(d: &mut Design, to: Engine) -> Vec<String> {
    let mut lost = Vec::new();
    let methods = super::pickers::index_methods(to);
    for t in &mut d.tables {
        for k in t.checks.drain(..) {
            lost.push(format!("{}: CHECK ({}) is not ported", t.name, k.expr));
        }
        let tname = t.name.clone();
        t.indexes.retain(|i| {
            let known = i
                .method
                .as_ref()
                .is_none_or(|m| methods.iter().any(|x| x.eq_ignore_ascii_case(m)));
            if i.tail.is_none() && known {
                return true;
            }
            lost.push(format!(
                "{tname}: index {} ({}) is not ported",
                i.name,
                i.tail
                    .as_ref()
                    .or(i.method.as_ref())
                    .cloned()
                    .unwrap_or_default()
            ));
            false
        });
        for c in &mut t.columns {
            c.attrs.clear();
            if let Some(g) = c.generated.take() {
                lost.push(format!(
                    "{tname}.{}: generated always as {g} is not ported (a plain column)",
                    c.name
                ));
            }
            if !c.raw.trim().is_empty() {
                let p = portable(&c.raw);
                if p != PType::Custom {
                    c.ty = p;
                    c.raw.clear();
                }
            }
            if let Some(v) = c.default.take() {
                c.default = Some(port_default(&v)).filter(|v| !v.is_empty());
            }
        }
    }
    d.engine = to;
    lost
}

/// A default without `::casts` and outer parentheses (case kept), with the
/// current-time spellings unified.
fn port_default(v: &str) -> String {
    let mut t = v.trim().to_owned();
    loop {
        let before = t.clone();
        if t.starts_with('(') && t.ends_with(')') && t.matches('(').count() == 1 {
            t = t[1..t.len() - 1].trim().to_owned();
        }
        if let Some(i) = t.rfind("::")
            && !t[i..].contains('\'')
        {
            t = t[..i].trim().to_owned();
        }
        if t == before {
            break;
        }
    }
    match t.to_ascii_lowercase().as_str() {
        "now()" | "current_timestamp()" | "current_timestamp" | "localtimestamp" => {
            "CURRENT_TIMESTAMP".into()
        }
        _ => t,
    }
}

/// A type for comparing: exact (normalised) within one engine, by family
/// across engines (`timestamptz` = `datetime`, `jsonb` = `json`; with
/// SQLite every integer is `integer` and every float `real`).
fn type_key(c: &DColumn, e: Engine, cross: bool, sqlite: bool) -> String {
    let (t, _) = design::effective(e, c);
    if !cross {
        return t;
    }
    // The target keeps its own spelling (`tinyint(1)`): read it portably.
    let t = match portable(&c.raw) {
        p if c.raw.trim().is_empty() || p == PType::Custom => t,
        p => design::norm_type(&p.sql(e)),
    };
    let base = t.split('(').next().unwrap_or("").trim().to_owned();
    match base.as_str() {
        "timestamptz" | "datetime" | "timestamp" => "timestamp".to_owned(),
        "jsonb" | "json" => "json".to_owned(),
        "integer" | "bigint" | "smallint" | "int" if sqlite => "integer".to_owned(),
        "real" | "double" | "float" if sqlite => "real".to_owned(),
        _ => t.clone(),
    }
}

fn default_key(c: &DColumn, e: Engine, cross: bool) -> Option<String> {
    let (_, d) = design::effective(e, c);
    let d = d?;
    let d = design::norm_default(&port_default(&d));
    Some(if cross {
        match d.as_str() {
            "true" => "1".into(),
            "false" => "0".into(),
            _ => d,
        }
    } else {
        d
    })
}

/// Source columns whose type / default equal the target's in all but
/// spelling take the target's text (no churn in the diff).
fn reconcile(s: &mut Design, t: &Design, e: Engine, cross: bool, sqlite: bool) {
    for st in &mut s.tables {
        let Some(tt) = t.tables.iter().find(|x| x.name == st.name) else {
            continue;
        };
        for sc in &mut st.columns {
            let Some(tc) = tt.columns.iter().find(|x| x.name == sc.name) else {
                continue;
            };
            if sc.is_auto() == tc.is_auto()
                && type_key(sc, e, cross, sqlite) == type_key(tc, e, cross, sqlite)
            {
                sc.ty = tc.ty;
                sc.raw = tc.raw.clone();
                sc.auto = tc.auto;
            }
            if default_key(sc, e, cross) == default_key(tc, e, cross) {
                sc.default = tc.default.clone();
            }
        }
    }
}

// ------------------------------------------------------------------- tree

fn tree(
    l: &Design,
    r: &Design,
    e: Engine,
    cross: bool,
    sqlite: bool,
    opt: &Options,
) -> Vec<TableDiff> {
    let names: BTreeSet<&str> = l
        .tables
        .iter()
        .chain(&r.tables)
        .map(|t| t.name.as_str())
        .collect();
    let cx = Pair {
        l,
        r,
        e,
        cross,
        sqlite,
        opt,
    };
    let mut out = Vec::new();
    for name in names {
        let lt = l.table_named(name);
        let rt = r.table_named(name);
        match (lt, rt) {
            (Some(a), None) => out.push(TableDiff {
                name: name.into(),
                presence: Presence::OnlyLeft,
                items: Vec::new(),
                left: Some(table_text(l, a)),
                right: None,
            }),
            (None, Some(b)) => out.push(TableDiff {
                name: name.into(),
                presence: Presence::OnlyRight,
                items: Vec::new(),
                left: None,
                right: Some(table_text(r, b)),
            }),
            (Some(a), Some(b)) => {
                let items = table_items(&cx, a, b);
                if !items.is_empty() {
                    out.push(TableDiff {
                        name: name.into(),
                        presence: Presence::Changed,
                        items,
                        left: Some(table_text(l, a)),
                        right: Some(table_text(r, b)),
                    });
                }
            }
            (None, None) => {}
        }
    }
    out
}

/// The two designs being compared and how ([`tree`] → [`table_items`]).
struct Pair<'a> {
    l: &'a Design,
    r: &'a Design,
    e: Engine,
    cross: bool,
    sqlite: bool,
    opt: &'a Options,
}

fn table_items(cx: &Pair<'_>, a: &DTable, b: &DTable) -> Vec<ItemDiff> {
    let Pair {
        l: ld,
        r: rd,
        e,
        cross,
        sqlite,
        opt,
    } = *cx;
    let mut items = Vec::new();
    // Columns: left order, then right-only ones.
    for c in &a.columns {
        match b.columns.iter().find(|x| x.name == c.name) {
            None => items.push(item(
                ItemKind::Column,
                &c.name,
                Presence::OnlyLeft,
                Vec::new(),
                Some(column_text(ld.engine, c)),
                None,
            )),
            Some(d) => {
                let what = column_whats(e, c, d, cross, sqlite);
                if !what.is_empty() {
                    items.push(item(
                        ItemKind::Column,
                        &c.name,
                        Presence::Changed,
                        what,
                        Some(column_text(ld.engine, c)),
                        Some(column_text(rd.engine, d)),
                    ));
                }
            }
        }
    }
    for d in b
        .columns
        .iter()
        .filter(|d| a.columns.iter().all(|c| c.name != d.name))
    {
        items.push(item(
            ItemKind::Column,
            &d.name,
            Presence::OnlyRight,
            Vec::new(),
            None,
            Some(column_text(rd.engine, d)),
        ));
    }

    // Primary key.
    let (pa, pb) = (a.pk(), b.pk());
    if pa != pb {
        let show = |p: &Vec<String>| {
            if p.is_empty() {
                "(none)".to_owned()
            } else {
                format!("primary key ({})", p.join(", "))
            }
        };
        let presence = match (pa.is_empty(), pb.is_empty()) {
            (false, true) => Presence::OnlyLeft,
            (true, false) => Presence::OnlyRight,
            _ => Presence::Changed,
        };
        items.push(item(
            ItemKind::PrimaryKey,
            "primary key",
            presence,
            if presence == Presence::Changed {
                vec![format!("({}) vs ({})", pa.join(", "), pb.join(", "))]
            } else {
                Vec::new()
            },
            Some(show(&pa)),
            Some(show(&pb)),
        ));
    }

    // Indexes: by columns + uniqueness (+ name unless ignored).
    let idx_cols = |t: &DTable, i: &design::DIndex| t_names(t, &i.columns);
    let mut used: BTreeSet<u32> = BTreeSet::new();
    for i in &a.indexes {
        let cols = idx_cols(a, i);
        let m = b
            .indexes
            .iter()
            .find(|j| !used.contains(&j.id) && j.unique == i.unique && idx_cols(b, j) == cols);
        // The one that is the same index, before one on the same columns.
        let m = b
            .indexes
            .iter()
            .find(|j| {
                !used.contains(&j.id)
                    && j.unique == i.unique
                    && idx_cols(b, j) == cols
                    && !index_differs(i, j)
            })
            .or(m);
        match m {
            Some(j) => {
                used.insert(j.id);
                let mut what = Vec::new();
                if !opt.ignore_index_names && j.name != i.name {
                    what.push(format!("name {} vs {}", i.name, j.name));
                }
                if index_differs(i, j) {
                    what.push("definition".to_owned());
                }
                if !what.is_empty() {
                    items.push(item(
                        ItemKind::Index,
                        &i.name,
                        Presence::Changed,
                        what,
                        Some(index_text(a, i)),
                        Some(index_text(b, j)),
                    ));
                }
            }
            None => items.push(item(
                ItemKind::Index,
                &i.name,
                Presence::OnlyLeft,
                Vec::new(),
                Some(index_text(a, i)),
                None,
            )),
        }
    }
    for j in b.indexes.iter().filter(|j| !used.contains(&j.id)) {
        items.push(item(
            ItemKind::Index,
            &j.name,
            Presence::OnlyRight,
            Vec::new(),
            None,
            Some(index_text(b, j)),
        ));
    }

    // Foreign keys: same meaning = equal; same columns = changed.
    let sig = |d: &Design, t: &DTable, f: &design::DFk| {
        (
            t_names(t, &f.columns),
            d.table(f.ref_table).map(|x| x.name.clone()),
            d.table(f.ref_table)
                .map(|x| t_names(x, &f.ref_columns))
                .unwrap_or_default(),
            f.on_delete,
            f.on_update,
        )
    };
    let mut used: BTreeSet<u32> = BTreeSet::new();
    let mut left_over = Vec::new();
    for f in &a.fks {
        let s = sig(ld, a, f);
        match b
            .fks
            .iter()
            .find(|g| !used.contains(&g.id) && sig(rd, b, g) == s)
        {
            Some(g) => {
                used.insert(g.id);
            }
            None => left_over.push(f),
        }
    }
    for f in left_over {
        let s = sig(ld, a, f);
        let pair = b
            .fks
            .iter()
            .find(|g| !used.contains(&g.id) && sig(rd, b, g).0 == s.0);
        match pair {
            Some(g) => {
                used.insert(g.id);
                let o = sig(rd, b, g);
                let mut what = Vec::new();
                if (&s.1, &s.2) != (&o.1, &o.2) {
                    what.push(format!(
                        "target {}({}) vs {}({})",
                        s.1.clone().unwrap_or_default(),
                        s.2.join(", "),
                        o.1.clone().unwrap_or_default(),
                        o.2.join(", ")
                    ));
                }
                if s.3 != o.3 {
                    what.push(format!("on delete {} vs {}", s.3.sql(), o.3.sql()));
                }
                if s.4 != o.4 {
                    what.push(format!("on update {} vs {}", s.4.sql(), o.4.sql()));
                }
                items.push(item(
                    ItemKind::ForeignKey,
                    &f.name,
                    Presence::Changed,
                    what,
                    Some(fk_text(ld, a, f)),
                    Some(fk_text(rd, b, g)),
                ));
            }
            None => items.push(item(
                ItemKind::ForeignKey,
                &f.name,
                Presence::OnlyLeft,
                Vec::new(),
                Some(fk_text(ld, a, f)),
                None,
            )),
        }
    }
    for g in b.fks.iter().filter(|g| !used.contains(&g.id)) {
        items.push(item(
            ItemKind::ForeignKey,
            &g.name,
            Presence::OnlyRight,
            Vec::new(),
            None,
            Some(fk_text(rd, b, g)),
        ));
    }

    // Table comment.
    let norm = |s: &Option<String>| {
        s.as_ref()
            .map(|x| x.trim().to_owned())
            .filter(|x| !x.is_empty())
    };
    if !opt.ignore_comments && norm(&a.comment) != norm(&b.comment) {
        items.push(item(
            ItemKind::Comment,
            "comment",
            Presence::Changed,
            vec!["table comment".into()],
            norm(&a.comment).or(Some("(none)".into())),
            norm(&b.comment).or(Some("(none)".into())),
        ));
    }

    // Column order of the columns both have.
    if !opt.ignore_column_order {
        let common = |x: &DTable, y: &DTable| -> Vec<String> {
            x.columns
                .iter()
                .filter(|c| y.columns.iter().any(|d| d.name == c.name))
                .map(|c| c.name.clone())
                .collect()
        };
        let (oa, ob) = (common(a, b), common(b, a));
        if oa != ob {
            items.push(item(
                ItemKind::ColumnOrder,
                "column order",
                Presence::Changed,
                vec!["same columns, other order".into()],
                Some(oa.join(", ")),
                Some(ob.join(", ")),
            ));
        }
    }
    items
}

fn item(
    kind: ItemKind,
    name: &str,
    presence: Presence,
    what: Vec<String>,
    left: Option<String>,
    right: Option<String>,
) -> ItemDiff {
    ItemDiff {
        kind,
        name: name.to_owned(),
        presence,
        what,
        left,
        right,
    }
}

fn t_names(t: &DTable, ids: &[u32]) -> Vec<String> {
    ids.iter()
        .filter_map(|i| t.col(*i).map(|c| c.name.clone()))
        .collect()
}

/// What differs between two columns of the same name (after reconcile).
fn column_whats(e: Engine, a: &DColumn, b: &DColumn, cross: bool, sqlite: bool) -> Vec<String> {
    let mut w = Vec::new();
    if type_key(a, e, cross, sqlite) != type_key(b, e, cross, sqlite) {
        w.push(format!("type {} vs {}", a.type_sql(e), b.type_sql(e)));
    }
    if a.nullable != b.nullable {
        let n = |x: bool| if x { "null" } else { "not null" };
        w.push(format!("{} vs {}", n(a.nullable), n(b.nullable)));
    }
    let (da, db) = (default_key(a, e, cross), default_key(b, e, cross));
    if da != db {
        let show = |c: &DColumn, k: &Option<String>| match k {
            Some(_) => c.default.clone().unwrap_or_default(),
            None => "none".to_owned(),
        };
        w.push(format!("default {} vs {}", show(a, &da), show(b, &db)));
    }
    if a.unique != b.unique {
        let u = |x: bool| if x { "unique" } else { "not unique" };
        w.push(format!("{} vs {}", u(a.unique), u(b.unique)));
    }
    if a.is_auto() != b.is_auto() {
        let u = |x: bool| {
            if x {
                "auto-increment"
            } else {
                "no auto-increment"
            }
        };
        w.push(format!("{} vs {}", u(a.is_auto()), u(b.is_auto())));
    }
    let norm = |s: &Option<String>| {
        s.as_ref()
            .map(|x| x.trim().to_owned())
            .filter(|x| !x.is_empty())
    };
    if norm(&a.comment) != norm(&b.comment) {
        w.push("comment".into());
    }
    w
}

// ------------------------------------------------------------- text bits

fn column_text(e: Engine, c: &DColumn) -> String {
    let mut s = format!("{} {}", c.name, c.type_sql(e));
    if !c.nullable {
        s.push_str(" not null");
    }
    if let Some(d) = c.default.as_ref().filter(|d| !d.trim().is_empty()) {
        s.push_str(&format!(" default {}", d.trim()));
    }
    if c.pk {
        s.push_str(" pk");
    }
    if c.unique {
        s.push_str(" unique");
    }
    if c.is_auto() && !(c.raw.is_empty() && c.ty.auto() && e == Engine::Postgres) {
        s.push_str(" auto");
    }
    if let Some(cm) = c.comment.as_ref().filter(|x| !x.trim().is_empty()) {
        s.push_str(&format!("  -- {cm}"));
    }
    s
}

/// Same columns, but another method or another text behind them.
fn index_differs(a: &design::DIndex, b: &design::DIndex) -> bool {
    let method = |i: &design::DIndex| i.method.as_ref().map(|m| m.to_ascii_lowercase());
    let tail = |i: &design::DIndex| i.tail.as_ref().map(|t| design::norm_default(t));
    method(a) != method(b) || tail(a) != tail(b)
}

fn index_text(t: &DTable, i: &design::DIndex) -> String {
    if let Some(tail) = &i.tail {
        return format!(
            "{}index {} {tail}",
            if i.unique { "unique " } else { "" },
            i.name
        );
    }
    let using = i
        .method
        .as_ref()
        .map(|m| format!(" using {m}"))
        .unwrap_or_default();
    format!(
        "{}index {} ({}){using}",
        if i.unique { "unique " } else { "" },
        i.name,
        t_names(t, &i.columns).join(", ")
    )
}

fn fk_text(d: &Design, t: &DTable, f: &design::DFk) -> String {
    let rt = d.table(f.ref_table);
    let mut s = format!(
        "fk {} ({}) → {} ({})",
        f.name,
        t_names(t, &f.columns).join(", "),
        rt.map(|x| x.name.clone()).unwrap_or_default(),
        rt.map(|x| t_names(x, &f.ref_columns).join(", "))
            .unwrap_or_default()
    );
    if f.on_delete != design::FkAction::NoAction {
        s.push_str(&format!(" on delete {}", f.on_delete.sql()));
    }
    if f.on_update != design::FkAction::NoAction {
        s.push_str(&format!(" on update {}", f.on_update.sql()));
    }
    s
}

/// A table's definition for the side-by-side detail.
fn table_text(d: &Design, t: &DTable) -> String {
    let mut lines = vec![format!("table {}", t.name)];
    for c in &t.columns {
        lines.push(format!("  {}", column_text(d.engine, c)));
    }
    let pk = t.pk();
    if pk.len() > 1 {
        lines.push(format!("  primary key ({})", pk.join(", ")));
    }
    for i in &t.indexes {
        lines.push(format!("  {}", index_text(t, i)));
    }
    for f in &t.fks {
        lines.push(format!("  {}", fk_text(d, t, f)));
    }
    if let Some(c) = t.comment.as_ref().filter(|x| !x.trim().is_empty()) {
        lines.push(format!("  -- {c}"));
    }
    lines.join("\n")
}

// ----------------------------------------------------------------- script

/// An index the diff takes for the same one (same columns) but whose
/// definition differs, or, with index names counting, its name: dropped and
/// made again as the source has it.
fn replace_indexes(s: &Design, t: &Design, changes: &mut Vec<Change>, names: bool) {
    // What the diff already drops / adds is not done twice.
    let dropped: BTreeSet<(String, String)> = changes
        .iter()
        .filter_map(|c| match c {
            Change::DropIndex { table, name, .. } => Some((table.name.clone(), name.clone())),
            _ => None,
        })
        .collect();
    let added: BTreeSet<(String, String)> = changes
        .iter()
        .filter_map(|c| match c {
            Change::AddIndex { table, index } => Some((table.name.clone(), index.name.clone())),
            _ => None,
        })
        .collect();
    let mut drops = Vec::new();
    let mut adds = Vec::new();
    for st in &s.tables {
        let Some(tt) = t.tables.iter().find(|x| x.name == st.name) else {
            continue;
        };
        let mut used: BTreeSet<u32> = BTreeSet::new();
        for i in &st.indexes {
            if added.contains(&(st.name.clone(), i.name.clone())) {
                continue;
            }
            let cols = t_names(st, &i.columns);
            let same = |j: &&design::DIndex| {
                !used.contains(&j.id)
                    && !dropped.contains(&(tt.name.clone(), j.name.clone()))
                    && j.unique == i.unique
                    && t_names(tt, &j.columns) == cols
            };
            let Some(j) = tt
                .indexes
                .iter()
                .filter(same)
                .find(|j| !index_differs(i, j))
                .or_else(|| tt.indexes.iter().find(same))
            else {
                continue;
            };
            used.insert(j.id);
            if !index_differs(i, j) && (j.name == i.name || !names) {
                continue;
            }
            let table = TableRef {
                schema: tt.schema.clone(),
                name: tt.name.clone(),
            };
            drops.push(Change::DropIndex {
                table: table.clone(),
                name: j.name.clone(),
                constraint: j.constraint,
            });
            adds.push(Change::AddIndex {
                table,
                index: IndexDef::of(st, i),
            });
        }
    }
    if drops.is_empty() {
        return;
    }
    let at = changes
        .iter()
        .position(|c| matches!(c, Change::AddFk { .. }))
        .unwrap_or(changes.len());
    for (k, a) in adds.into_iter().enumerate() {
        changes.insert(at + k, a);
    }
    for (k, d) in drops.into_iter().enumerate() {
        changes.insert(k, d);
    }
}

/// A change that removes something on the target without putting a
/// replacement back (a changed FK is a drop + an add: that drop stays).
fn is_drop(c: &Change, all: &[Change], t: &Design) -> bool {
    let cols_of = |table: &TableRef, f: &dyn Fn(&DTable) -> Option<Vec<String>>| {
        t.tables
            .iter()
            .find(|x| x.name == table.name)
            .and_then(f)
            .unwrap_or_default()
    };
    match c {
        Change::DropTable(_) | Change::DropColumn { .. } => true,
        Change::SetPrimaryKey { new, .. } => new.is_empty(),
        Change::DropIndex { table, name, .. } => {
            let cols = cols_of(table, &|x: &DTable| {
                x.indexes
                    .iter()
                    .find(|i| &i.name == name)
                    .map(|i| t_names(x, &i.columns))
            });
            !all.iter().any(|o| {
                matches!(o, Change::AddIndex { table: ot, index }
                    if ot.name == table.name && index.columns == cols)
            })
        }
        Change::DropFk { table, name } => {
            let cols = cols_of(table, &|x: &DTable| {
                x.fks
                    .iter()
                    .find(|f| &f.name == name)
                    .map(|f| t_names(x, &f.columns))
            });
            !all.iter().any(|o| {
                matches!(o, Change::AddFk { table: ot, fk }
                    if ot.name == table.name && fk.columns == cols)
            })
        }
        _ => false,
    }
}

/// Differences the script does not change: auto-increment, column order.
fn notes(s: &Design, t: &Design, opt: &Options) -> Vec<Statement> {
    let mut out = Vec::new();
    for st in &s.tables {
        let Some(tt) = t.tables.iter().find(|x| x.name == st.name) else {
            continue;
        };
        for sc in &st.columns {
            let Some(tc) = tt.columns.iter().find(|x| x.name == sc.name) else {
                continue;
            };
            if sc.generated.is_none()
                && let Some(g) = &tc.generated
            {
                out.push(note(format!(
                    "{}.{}: generated always as {g} on the target only; not changed by this script",
                    st.name, sc.name
                )));
            }
            if t.engine == Engine::Sqlite && sc.is_auto() != tc.is_auto() {
                out.push(note(format!(
                    "{}.{}: auto-increment differs (source {}, target {}); not changed by this script",
                    st.name,
                    sc.name,
                    if sc.is_auto() { "yes" } else { "no" },
                    if tc.is_auto() { "yes" } else { "no" },
                )));
            }
            if s.engine == t.engine && sc.attrs != tc.attrs {
                let show = |a: &[String]| {
                    if a.is_empty() {
                        "none".to_owned()
                    } else {
                        a.join(" ")
                    }
                };
                out.push(note(format!(
                    "{}.{}: column attributes differ (source {}, target {}); not changed by this script",
                    st.name,
                    sc.name,
                    show(&sc.attrs),
                    show(&tc.attrs)
                )));
            }
        }
        let checks = |x: &DTable| -> BTreeSet<String> {
            x.checks
                .iter()
                .map(|k| design::norm_default(&k.expr))
                .collect()
        };
        if !st.checks.is_empty() && checks(st) != checks(tt) {
            let missing: Vec<String> = checks(st).difference(&checks(tt)).cloned().collect();
            let extra = checks(tt).difference(&checks(st)).count();
            out.push(note(format!(
                "{}: CHECK constraints differ (missing on the target: {}; only on the target: \
                 {extra}); not changed by this script",
                st.name,
                if missing.is_empty() {
                    "none".to_owned()
                } else {
                    missing.join("; ")
                }
            )));
        }
        if !opt.ignore_column_order {
            let common = |x: &DTable, y: &DTable| -> Vec<String> {
                x.columns
                    .iter()
                    .filter(|c| y.columns.iter().any(|d| d.name == c.name))
                    .map(|c| c.name.clone())
                    .collect()
            };
            if common(st, tt) != common(tt, st) {
                out.push(note(format!(
                    "{}: column order differs; not changed by this script",
                    st.name
                )));
            }
        }
    }
    out
}

/// One comment line; a line break in a catalog name never ends it.
fn note(line: String) -> Statement {
    Statement {
        sql: text::sql_comment(&line),
        runnable: false,
    }
}

fn header(c: &Comparison, generated: &str) -> String {
    let (src, tgt) = (c.source(), c.target());
    let (from, to) = if c.options.left_to_right {
        ("A", "B")
    } else {
        ("B", "A")
    };
    let n = c.count();
    let runnable = c.runnable();
    let mut lines = vec![
        "DBreak schema compare: migration script".to_owned(),
        format!("A: {} ({})", c.left.label(), c.left.engine.label()),
        format!("B: {} ({})", c.right.label(), c.right.engine.label()),
        format!(
            "direction: {from} → {to}: makes {} match {}; run it on {}",
            tgt.label(),
            src.label(),
            tgt.source
        ),
        format!("generated: {generated}"),
        format!(
            "{n} difference{} in {} table{}, {runnable} statement{} ({} dialect)",
            plural(n),
            c.tables.len(),
            plural(c.tables.len()),
            plural(runnable),
            tgt.engine.label()
        ),
    ];
    if c.drops_left_out > 0 {
        lines.push(format!(
            "{} drop{} left out (tick \"include drops\" to add them)",
            c.drops_left_out,
            plural(c.drops_left_out)
        ));
    }
    // Labels and source names come from the catalog / workspace: each line
    // goes through `sql_comment` so a line break in one stays commented.
    lines
        .iter()
        .map(|l| text::sql_comment(l))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

fn body(c: &Comparison) -> String {
    if c.stmts.is_empty() {
        return "-- nothing to change\n".to_owned();
    }
    ddl_gen::script(&c.stmts)
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ColumnInfo, ConstraintInfo, IndexInfo};
    use dbreak_core::model::ConstraintKind;

    struct C {
        name: String,
        ty: String,
        null: bool,
        pk: bool,
        default: Option<String>,
        identity: &'static str,
    }

    fn c(name: &str, ty: &str) -> C {
        C {
            name: name.into(),
            ty: ty.into(),
            null: false,
            pk: false,
            default: None,
            identity: "",
        }
    }

    impl C {
        fn pk(mut self) -> Self {
            self.pk = true;
            self
        }
        fn null(mut self) -> Self {
            self.null = true;
            self
        }
        fn def(mut self, d: &str) -> Self {
            self.default = Some(d.into());
            self
        }
        fn auto(mut self) -> Self {
            self.identity = "d";
            self
        }
    }

    fn table(schema: &str, name: &str, cols: Vec<C>) -> TableInfo {
        let pk: Vec<String> = cols
            .iter()
            .filter(|c| c.pk)
            .map(|c| c.name.to_owned())
            .collect();
        let mut t = TableInfo {
            schema: schema.into(),
            name: name.into(),
            kind: "TABLE".into(),
            columns: cols
                .iter()
                .map(|c| ColumnInfo {
                    name: c.name.clone(),
                    data_type: c.ty.clone(),
                    nullable: c.null,
                    is_pk: c.pk,
                    has_default: c.default.is_some(),
                    default: c.default.clone(),
                    identity: c.identity.into(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        if !pk.is_empty() {
            t.constraints.push(ConstraintInfo {
                name: format!("{name}_pkey"),
                kind: ConstraintKind::Primary,
                columns: pk.clone(),
                ..Default::default()
            });
            t.indexes.push(IndexInfo {
                name: format!("{name}_pkey"),
                primary: true,
                unique: true,
                columns: pk,
                ..Default::default()
            });
        }
        t
    }

    fn fk(t: &mut TableInfo, name: &str, col: &str, to: &str, on_delete: &str) {
        t.constraints.push(ConstraintInfo {
            name: name.into(),
            kind: ConstraintKind::Foreign,
            columns: vec![col.into()],
            ref_table: Some((t.schema.clone(), to.into())),
            ref_columns: vec!["id".into()],
            on_delete: on_delete.into(),
            on_update: "a".into(),
            ..Default::default()
        });
    }

    fn index(t: &mut TableInfo, name: &str, cols: &[&str]) {
        t.indexes.push(IndexInfo {
            name: name.into(),
            columns: cols.iter().map(|c| (*c).to_owned()).collect(),
            ..Default::default()
        });
    }

    /// PostgreSQL `shop`-like schema: customers ← orders.
    fn pg(schema: &str) -> Vec<TableInfo> {
        let customers = table(
            schema,
            "customers",
            vec![
                c("id", "integer")
                    .pk()
                    .def(&format!("nextval('{schema}.customers_id_seq'::regclass)")),
                c("email", "text"),
                c("created_at", "timestamp with time zone").def("now()"),
            ],
        );
        let mut orders = table(
            schema,
            "orders",
            vec![
                c("id", "int4")
                    .pk()
                    .def("nextval('orders_id_seq'::regclass)"),
                c("customer_id", "integer"),
                c("status", "text").def("'new'::text"),
            ],
        );
        fk(
            &mut orders,
            "orders_customer_id_fkey",
            "customer_id",
            "customers",
            "r",
        );
        index(&mut orders, "orders_customer_idx", &["customer_id"]);
        vec![customers, orders]
    }

    fn info(source: &str, schema: &str, engine: Engine) -> SideInfo {
        SideInfo {
            source: source.into(),
            schema: schema.into(),
            engine,
        }
    }

    fn run(
        l: (&str, Engine, Vec<TableInfo>),
        r: (&str, Engine, Vec<TableInfo>),
        opt: &Options,
    ) -> Comparison {
        let ld = side_design(l.1, l.0, &l.2);
        let rd = side_design(r.1, r.0, &r.2);
        compare(
            &info("dev", l.0, l.1),
            &ld,
            &info("prod", r.0, r.1),
            &rd,
            opt,
            "2026-12-06 10:00",
        )
    }

    fn sql(c: &Comparison) -> Vec<String> {
        c.stmts
            .iter()
            .filter(|s| s.runnable)
            .map(|s| s.sql.clone())
            .collect()
    }

    fn opts() -> Options {
        Options::default()
    }

    #[test]
    fn identical_schemas_have_no_differences() {
        let c = run(
            ("shop", Engine::Postgres, pg("shop")),
            ("w3_compare", Engine::Postgres, pg("w3_compare")),
            &opts(),
        );
        assert!(c.tables.is_empty(), "{:#?}", c.tables);
        assert!(c.changes.is_empty(), "{:#?}", c.changes);
        assert!(c.stmts.is_empty());
        assert!(c.script.contains("-- nothing to change"));
    }

    #[test]
    fn tables_only_on_one_side() {
        let mut left = pg("a");
        left.push(table("a", "coupons", vec![c("id", "integer").pk()]));
        let mut right = pg("b");
        right.push(table("b", "legacy", vec![c("id", "integer").pk()]));
        let mut o = opts();
        o.include_drops = true;
        let c = run(
            ("a", Engine::Postgres, left),
            ("b", Engine::Postgres, right),
            &o,
        );
        let t: Vec<(&str, Presence)> = c
            .tables
            .iter()
            .map(|t| (t.name.as_str(), t.presence))
            .collect();
        assert_eq!(
            t,
            [
                ("coupons", Presence::OnlyLeft),
                ("legacy", Presence::OnlyRight)
            ]
        );
        let s = sql(&c);
        assert_eq!(s[0], "drop table b.legacy");
        assert!(s[1].starts_with("create table b.coupons"));
        assert!(c.tables[0].left.as_deref().unwrap().contains("id integer"));
    }

    #[test]
    fn column_added_removed_and_changed() {
        let left = pg("a");
        let mut right = pg("b");
        // Right: email is varchar(80) and null, status default differs,
        // created_at gone, an extra column.
        let cust = &mut right[0];
        cust.columns[1].data_type = "character varying(80)".into();
        cust.columns[1].nullable = true;
        cust.columns.retain(|c| c.name != "created_at");
        cust.columns.push(ColumnInfo {
            name: "phone".into(),
            data_type: "text".into(),
            nullable: true,
            ..Default::default()
        });
        right[1].columns[2].default = Some("'draft'::text".into());
        let mut o = opts();
        o.include_drops = true;
        let c = run(
            ("a", Engine::Postgres, left),
            ("b", Engine::Postgres, right),
            &o,
        );
        let cust = c.tables.iter().find(|t| t.name == "customers").unwrap();
        let items: Vec<(&str, Presence)> = cust
            .items
            .iter()
            .map(|i| (i.name.as_str(), i.presence))
            .collect();
        assert_eq!(
            items,
            [
                ("email", Presence::Changed),
                ("created_at", Presence::OnlyLeft),
                ("phone", Presence::OnlyRight)
            ]
        );
        assert_eq!(
            cust.items[0].what,
            ["type text vs character varying(80)", "not null vs null"]
        );
        let orders = c.tables.iter().find(|t| t.name == "orders").unwrap();
        assert_eq!(
            orders.items[0].what,
            ["default 'new'::text vs 'draft'::text"]
        );
        let s = sql(&c);
        assert!(s.contains(&"alter table b.customers drop column phone".to_owned()));
        assert!(s.iter().any(|x| x.starts_with(
            "alter table b.customers add column created_at timestamp with time zone not null default now()"
        )));
        assert!(s.iter().any(|x| x.contains("alter column email type text")
            && x.contains("alter column email set not null")));
        assert!(
            s.iter()
                .any(|x| x.contains("alter column status set default 'new'::text"))
        );
    }

    #[test]
    fn keys_indexes_and_fks() {
        let mut left = pg("a");
        index(&mut left[1], "orders_status_idx", &["status"]);
        let mut right = pg("b");
        // FK rule differs; the right lost its customer index.
        right[1].constraints[1].on_delete = "c".into();
        right[1].indexes.retain(|i| i.name != "orders_customer_idx");
        // Different PK on customers (email).
        right[0].columns[0].is_pk = false;
        right[0].columns[1].is_pk = true;
        right[0].constraints[0].columns = vec!["email".into()];
        let c = run(
            ("a", Engine::Postgres, left),
            ("b", Engine::Postgres, right),
            &opts(),
        );
        let kinds: Vec<(ItemKind, Presence)> = c
            .tables
            .iter()
            .flat_map(|t| t.items.iter().map(|i| (i.kind, i.presence)))
            .collect();
        assert!(kinds.contains(&(ItemKind::PrimaryKey, Presence::Changed)));
        assert!(kinds.contains(&(ItemKind::Index, Presence::OnlyLeft)));
        assert!(kinds.contains(&(ItemKind::ForeignKey, Presence::Changed)));
        let fk = c
            .tables
            .iter()
            .flat_map(|t| &t.items)
            .find(|i| i.kind == ItemKind::ForeignKey)
            .unwrap();
        assert_eq!(fk.what, ["on delete restrict vs cascade"]);
        let s = sql(&c);
        // Changed FK: drop + add (kept with drops off), new indexes, PK.
        assert!(s[0].contains("drop constraint orders_customer_id_fkey"));
        assert!(s.iter().any(|x| x.contains("add primary key (id)")));
        assert!(
            s.contains(&"create index orders_customer_idx on b.orders (customer_id)".to_owned())
        );
        assert!(s.contains(&"create index orders_status_idx on b.orders (status)".to_owned()));
        assert!(
            s.last()
                .unwrap()
                .contains("add constraint orders_customer_id_fkey foreign key (customer_id) references b.customers (id) on delete restrict")
        );
    }

    #[test]
    fn index_names_count_only_when_asked() {
        let left = pg("a");
        let mut right = pg("b");
        right[1].indexes[1].name = "idx_orders_customer".into();
        let c = run(
            ("a", Engine::Postgres, left.clone()),
            ("b", Engine::Postgres, right.clone()),
            &opts(),
        );
        assert!(c.tables.is_empty());
        let mut o = opts();
        o.ignore_index_names = false;
        let c = run(
            ("a", Engine::Postgres, left),
            ("b", Engine::Postgres, right),
            &o,
        );
        assert_eq!(
            c.tables[0].items[0].what,
            ["name orders_customer_idx vs idx_orders_customer"]
        );
        assert_eq!(
            sql(&c),
            [
                "drop index b.idx_orders_customer",
                "create index orders_customer_idx on b.orders (customer_id)"
            ]
        );
    }

    #[test]
    fn comments_and_column_order_are_optional() {
        let left = pg("a");
        let mut right = pg("b");
        right[0].comment = Some("people".into());
        right[0].columns.swap(1, 2);
        let c = run(
            ("a", Engine::Postgres, left.clone()),
            ("b", Engine::Postgres, right.clone()),
            &opts(),
        );
        let kinds: Vec<ItemKind> = c.tables[0].items.iter().map(|i| i.kind).collect();
        assert_eq!(kinds, [ItemKind::Comment]);
        assert_eq!(sql(&c), ["comment on table b.customers is null"]);
        let mut o = opts();
        o.ignore_comments = true;
        o.ignore_column_order = false;
        let c = run(
            ("a", Engine::Postgres, left),
            ("b", Engine::Postgres, right),
            &o,
        );
        let kinds: Vec<ItemKind> = c.tables[0].items.iter().map(|i| i.kind).collect();
        assert_eq!(kinds, [ItemKind::ColumnOrder]);
        assert!(sql(&c).is_empty());
        assert!(c.script.contains("-- customers: column order differs"));
    }

    #[test]
    fn type_spellings_and_id_keys_are_equal_across_engines() {
        // PG serial + timestamptz + now() ...
        let pg_side = vec![table(
            "shop",
            "customers",
            vec![
                c("id", "int4")
                    .pk()
                    .def("nextval('customers_id_seq'::regclass)"),
                c("email", "character varying(80)"),
                c("active", "boolean").def("true"),
                c("created_at", "timestamp with time zone").def("now()"),
                c("doc", "jsonb").null(),
            ],
        )];
        // ... MySQL int auto_increment + datetime + CURRENT_TIMESTAMP ...
        let my_side = vec![table(
            "shop",
            "customers",
            vec![
                c("id", "INT").pk().auto(),
                c("email", "varchar(80)"),
                c("active", "tinyint(1)").def("1"),
                c("created_at", "datetime").def("CURRENT_TIMESTAMP"),
                c("doc", "json").null(),
            ],
        )];
        // ... SQLite integer primary key (autoincrement) + datetime.
        let lite_side = vec![table(
            "main",
            "customers",
            vec![
                c("id", "integer").pk().auto(),
                c("email", "varchar(80)"),
                c("active", "boolean").def("1"),
                c("created_at", "datetime").def("current_timestamp"),
                c("doc", "json").null(),
            ],
        )];
        for (a, b) in [
            (
                ("shop", Engine::Postgres, pg_side.clone()),
                ("shop", Engine::Mysql, my_side.clone()),
            ),
            (
                ("shop", Engine::Mysql, my_side.clone()),
                ("main", Engine::Sqlite, lite_side.clone()),
            ),
            (
                ("main", Engine::Sqlite, lite_side.clone()),
                ("shop", Engine::Postgres, pg_side.clone()),
            ),
        ] {
            let (ea, eb) = (a.1, b.1);
            let c = run(a, b, &opts());
            assert!(c.tables.is_empty(), "{ea:?} vs {eb:?}: {:#?}", c.tables);
            assert!(c.stmts.is_empty(), "{ea:?} vs {eb:?}: {:#?}", c.stmts);
        }
    }

    #[test]
    fn cross_engine_script_uses_the_target_dialect() {
        let pg_side = pg("shop");
        // MySQL prod is missing orders.status and the customers table.
        let my_side = vec![{
            let mut t = table(
                "shop",
                "orders",
                vec![c("id", "int").pk().auto(), c("customer_id", "int")],
            );
            index(&mut t, "orders_customer_idx", &["customer_id"]);
            t
        }];
        let c = run(
            ("shop", Engine::Postgres, pg_side),
            ("shop", Engine::Mysql, my_side),
            &opts(),
        );
        let s = sql(&c);
        assert!(
            s[0].contains("alter table shop.orders add column status text not null default 'new'"),
            "{s:#?}"
        );
        assert!(s[1].starts_with("create table shop.customers"), "{s:#?}");
        assert!(s[1].contains("id int not null auto_increment"), "{s:#?}");
        assert!(
            s[1].contains("created_at timestamp not null default CURRENT_TIMESTAMP"),
            "{s:#?}"
        );
        assert!(s[2].contains("add constraint orders_customer_id_fkey foreign key (customer_id) references shop.customers (id) on delete restrict"));
    }

    #[test]
    fn direction_flips_source_and_target() {
        let mut left = pg("a");
        left.push(table("a", "coupons", vec![c("id", "integer").pk()]));
        let right = pg("b");
        let c = run(
            ("a", Engine::Postgres, left.clone()),
            ("b", Engine::Postgres, right.clone()),
            &opts(),
        );
        assert!(sql(&c)[0].starts_with("create table b.coupons"));
        assert_eq!(c.target().schema, "b");
        // B → A: coupons only exists on A, so A would lose it (a drop).
        let mut o = opts();
        o.left_to_right = false;
        let c = run(
            ("a", Engine::Postgres, left.clone()),
            ("b", Engine::Postgres, right.clone()),
            &o,
        );
        assert_eq!(c.target().schema, "a");
        assert_eq!(c.tables[0].presence, Presence::OnlyLeft);
        assert!(sql(&c).is_empty());
        assert_eq!(c.drops_left_out, 1);
        o.include_drops = true;
        let c = run(
            ("a", Engine::Postgres, left),
            ("b", Engine::Postgres, right),
            &o,
        );
        assert_eq!(sql(&c), ["drop table a.coupons"]);
    }

    #[test]
    fn drops_are_opt_in() {
        let left = pg("a");
        let mut right = pg("b");
        right[0].columns.push(ColumnInfo {
            name: "legacy".into(),
            data_type: "text".into(),
            nullable: true,
            ..Default::default()
        });
        index(&mut right[0], "customers_legacy_idx", &["legacy"]);
        right.push(table("b", "old_logs", vec![c("id", "integer").pk()]));
        let c = run(
            ("a", Engine::Postgres, left.clone()),
            ("b", Engine::Postgres, right.clone()),
            &opts(),
        );
        assert!(sql(&c).is_empty());
        assert_eq!(c.drops_left_out, 3);
        assert!(c.script.contains("-- 3 drops left out"));
        assert_eq!(c.count(), 3);
        let mut o = opts();
        o.include_drops = true;
        let c = run(
            ("a", Engine::Postgres, left),
            ("b", Engine::Postgres, right),
            &o,
        );
        assert_eq!(
            sql(&c),
            [
                "drop index b.customers_legacy_idx",
                "drop table b.old_logs",
                "alter table b.customers drop column legacy"
            ]
        );
        assert_eq!(c.drops_left_out, 0);
    }

    #[test]
    fn header_names_sides_direction_date_and_count() {
        let mut left = pg("shop");
        left[0].columns.push(ColumnInfo {
            name: "phone".into(),
            data_type: "text".into(),
            nullable: true,
            ..Default::default()
        });
        let c = run(
            ("shop", Engine::Postgres, left),
            ("w3_compare", Engine::Postgres, pg("w3_compare")),
            &opts(),
        );
        let head: Vec<&str> = c.script.lines().take(6).collect();
        assert_eq!(
            head,
            [
                "-- DBreak schema compare: migration script",
                "-- A: dev / shop (PostgreSQL)",
                "-- B: prod / w3_compare (PostgreSQL)",
                "-- direction: A → B: makes prod / w3_compare match dev / shop; run it on prod",
                "-- generated: 2026-12-06 10:00",
                "-- 1 difference in 1 table, 1 statement (PostgreSQL dialect)",
            ]
        );
        assert!(
            c.script
                .ends_with("alter table w3_compare.customers add column phone text;\n")
        );
    }

    #[test]
    fn auto_increment_difference_is_a_note() {
        let left = vec![table("a", "t", vec![c("id", "integer").pk().auto()])];
        let right = vec![table("b", "t", vec![c("id", "integer").pk()])];
        let lite = run(
            ("a", Engine::Sqlite, left),
            ("b", Engine::Sqlite, right),
            &opts(),
        );
        assert_eq!(
            lite.tables[0].items[0].what,
            ["auto-increment vs no auto-increment"]
        );
        assert!(sql(&lite).is_empty());
        assert!(
            lite.script
                .contains("-- t.id: auto-increment differs (source yes, target no)")
        );
        // PostgreSQL can do it.
        let pg = run(
            (
                "a",
                Engine::Postgres,
                vec![table("a", "t", vec![c("id", "integer").pk().auto()])],
            ),
            (
                "b",
                Engine::Postgres,
                vec![table("b", "t", vec![c("id", "integer").pk()])],
            ),
            &opts(),
        );
        assert!(sql(&pg)[0].contains("add generated by default as identity"));
    }

    #[test]
    fn hostile_catalog_names_stay_inside_comments() {
        let evil = "t\ndelete from users;\r\u{2028}x";
        let left = vec![table(
            "a\ndrop table s;",
            evil,
            vec![c("id", "integer").pk().auto()],
        )];
        let right = vec![table(
            "b\rdrop table s;",
            evil,
            vec![c("id", "integer").pk()],
        )];
        let c = run(
            ("a\ndrop table s;", Engine::Sqlite, left),
            ("b\rdrop table s;", Engine::Sqlite, right),
            &opts(),
        );
        assert!(sql(&c).is_empty());
        assert!(
            c.script
                .lines()
                .all(|l| l.is_empty() || l.starts_with("-- ")),
            "{:?}",
            c.script
        );
        assert!(!c.script.contains('\r') && !c.script.contains('\u{2028}'));
    }

    // ------------------------------------------------------------ acceptance

    use crate::driver::{ConnectionInfo, DbHandle, Request, Response};

    fn wait(h: &DbHandle) -> Response {
        for _ in 0..3000 {
            if let Some(r) = h.try_recv() {
                return r;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("no response")
    }

    fn apply(h: &DbHandle, statements: Vec<String>) {
        h.send(Request::ApplyDdl {
            id: 9,
            statements,
            transactional: true,
        });
        match wait(h) {
            Response::DdlApplied { failed: None, .. } => {}
            other => panic!("apply: {other:?}"),
        }
    }

    fn load(h: &DbHandle) -> Vec<TableInfo> {
        h.send(Request::LoadSchema);
        match wait(h) {
            Response::Schema(t) => t,
            other => panic!("schema: {other:?}"),
        }
    }

    /// W3b acceptance against the demo PostgreSQL (`demo/up.sh`, then
    /// `DBREAK_TEST_PG=postgres://breakfast:breakfast@127.0.0.1:55439/breakfast
    /// cargo test pg_live_compare -- --ignored`). Copies `shop` into the
    /// scratch schema `w3_cmp_live` with the compare script itself (nothing
    /// left to compare), adds one column there, and expects exactly one
    /// ADD COLUMN for `shop`. Drops the scratch schema afterwards; `shop`
    /// is only read.
    #[test]
    #[ignore = "needs DBREAK_TEST_PG (demo/up.sh)"]
    fn pg_live_compare_finds_one_added_column() {
        let Some(url) = crate::env::live_var("TEST_PG") else {
            return;
        };
        let u = crate::workspace::parse_url(&url).expect("DBREAK_TEST_PG");
        let h = DbHandle::spawn(|| {});
        h.send(Request::Connect(ConnectionInfo {
            host: u.host.unwrap_or_else(|| "127.0.0.1".into()),
            port: u.port.unwrap_or(5432),
            user: u.user.unwrap_or_default(),
            password: u.password.unwrap_or_default(),
            database: u.database.unwrap_or_default(),
            ssl: crate::workspace::SslMode::Disable,
            ..Default::default()
        }));
        assert!(matches!(wait(&h), Response::Connected(_)));
        let side = |s: &str| info("demo", s, Engine::Postgres);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            apply(
                &h,
                vec![
                    "drop schema if exists w3_cmp_live cascade".into(),
                    "create schema w3_cmp_live".into(),
                ],
            );
            let all = load(&h);
            let shop = side_design(Engine::Postgres, "shop", &all);
            assert!(shop.tables.len() >= 10, "demo/seed-erd.sql loaded?");
            let empty = side_design(Engine::Postgres, "w3_cmp_live", &all);
            let copy = compare(
                &side("shop"),
                &shop,
                &side("w3_cmp_live"),
                &empty,
                &Options::default(),
                "",
            );
            apply(&h, sql(&copy));

            // The copy compares equal to shop.
            let all = load(&h);
            let live = side_design(Engine::Postgres, "w3_cmp_live", &all);
            let again = compare(
                &side("shop"),
                &shop,
                &side("w3_cmp_live"),
                &live,
                &Options::default(),
                "",
            );
            assert!(again.tables.is_empty(), "{:#?}", again.tables);

            // One column more on the scratch side: shop needs one ADD COLUMN.
            apply(
                &h,
                vec!["alter table w3_cmp_live.customers add column nickname varchar(40)".into()],
            );
            let all = load(&h);
            let live = side_design(Engine::Postgres, "w3_cmp_live", &all);
            let c = compare(
                &side("w3_cmp_live"),
                &live,
                &side("shop"),
                &shop,
                &Options::default(),
                "",
            );
            assert_eq!(
                sql(&c),
                ["alter table shop.customers add column nickname character varying(40)"]
            );
            assert_eq!(c.count(), 1);
        }));
        apply(&h, vec!["drop schema if exists w3_cmp_live cascade".into()]);
        if let Err(e) = result {
            std::panic::resume_unwind(e);
        }
    }
}
