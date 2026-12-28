//! Context-aware SQL suggestions (pure: no egui, no I/O).
//!
//! Given a script, a caret and the catalog, [`suggest`] works out which
//! clause the caret is in by walking tokens back from it at the same paren
//! depth, collects the tables and aliases in scope (catalog tables, CTEs and
//! subqueries in FROM), and proposes what fits there:
//!
//! - tables after FROM / JOIN, with whole join clauses from foreign keys;
//! - join conditions after ON, foreign keys first (`o.customer_id = c.id`);
//! - columns in scope, operators after a column, real values after an
//!   operator (enum labels, booleans, the column's most common values);
//! - `col = ` items after SET, the missing columns in `INSERT INTO t (…)` and
//!   the value for the current position in `VALUES (…)`;
//! - postfix templates at the start of a statement: `orders.sel`,
//!   `orders.cnt` / `.count`, `orders.join`, `orders.ins`, `orders.desc`;
//!   on a column in scope: `status.in`, `status.null`, `status.like`.
//!
//! Candidates are ranked by a small fuzzy scorer (prefix > word boundary >
//! substring > subsequence), then by kind (column in scope > table >
//! keyword), with a bonus for recently chosen labels.

use std::collections::HashMap;

use crate::format::{self, Flavor};
use crate::model::TableInfo;

#[cfg(test)]
use crate::dialect::postgres::KEYWORDS;
/// Which clause the caret is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clause {
    SelectList,
    From,
    Join,
    On,
    Where,
    GroupBy,
    OrderBy,
    Having,
    Set,
    InsertCols,
    Values,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Column,
    Table,
    Schema,
    Keyword,
    Function,
    /// A whole `table alias on cond` after JOIN.
    Join,
    /// A join condition after ON.
    JoinCond,
    Operator,
    Value,
    /// `orders.sel` → `select * from orders`.
    Postfix,
    /// A snippet (built-in or from `snippets.toml`), added by the caller.
    Snippet,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// What the list shows.
    pub label: String,
    /// What replaces `start..caret`. `$0` marks where the caret goes.
    pub insert: String,
    /// Shown dimmed on the right (type, table, …).
    pub detail: String,
    pub kind: Kind,
    /// Byte offset where the replaced text starts.
    pub start: usize,
    pub score: i32,
}

#[derive(Clone, Debug)]
pub struct Suggestions {
    /// The real column whose values the items are (schema, table, column),
    /// so the caller can fetch its common values when it has none yet.
    pub value_target: Option<(String, String, String)>,
    /// A one-line hint for the popup header (`VALUES` position, …).
    pub hint: Option<String>,
    pub items: Vec<Item>,
}

/// Everything the engine knows about the database.
pub struct Catalog<'a> {
    pub tables: &'a [TableInfo],
    /// Enum type name → labels (PostgreSQL); MySQL enums come from the type.
    pub enums: &'a HashMap<String, Vec<String>>,
    pub keywords: &'a [&'a str],
    pub flavor: Flavor,
    /// Most common values of `(schema, table, column)`, best first.
    pub values: &'a dyn Fn(&str, &str, &str) -> Vec<String>,
    /// Labels chosen recently, most recent first.
    pub recent: &'a [String],
}

/// The maximum number of items returned.
pub const MAX_ITEMS: usize = 50;

// ---------------------------------------------------------------- tokens

#[derive(Clone, Debug)]
struct T {
    kind: format::Kind,
    start: usize,
    end: usize,
    /// Lower-case text for words, unquoted name for quoted identifiers,
    /// raw text otherwise.
    s: String,
}

impl T {
    fn word(&self, w: &str) -> bool {
        self.kind == format::Kind::Word && self.s == w
    }
    fn is_ident(&self) -> bool {
        match self.kind {
            format::Kind::Word => !RESERVED.contains(&self.s.as_str()),
            format::Kind::Quoted => true,
            _ => false,
        }
    }
    fn is(&self, k: format::Kind) -> bool {
        self.kind == k
    }
}

/// Words that end a table reference or cannot be an alias / column.
const RESERVED: &[&str] = &[
    "select",
    "from",
    "where",
    "join",
    "left",
    "right",
    "inner",
    "outer",
    "full",
    "cross",
    "natural",
    "lateral",
    "on",
    "using",
    "group",
    "order",
    "by",
    "partition",
    "having",
    "limit",
    "offset",
    "fetch",
    "set",
    "values",
    "union",
    "except",
    "intersect",
    "returning",
    "as",
    "and",
    "or",
    "not",
    "in",
    "is",
    "null",
    "like",
    "ilike",
    "between",
    "exists",
    "case",
    "when",
    "then",
    "else",
    "end",
    "asc",
    "desc",
    "window",
    "into",
    "update",
    "delete",
    "insert",
    "with",
    "distinct",
    "true",
    "false",
    "default",
    "all",
    "any",
    "some",
];

const CMP_OPS: &[&str] = &["=", "<>", "!=", "<", ">", "<=", ">="];

fn unquote(raw: &str) -> String {
    let q = raw.as_bytes()[0];
    // An unterminated name (still being typed) has no closing quote, and its
    // last character may be more than one byte.
    let inner = raw[1..].strip_suffix(q as char).unwrap_or(&raw[1..]);
    let pair = if q == b'`' { "``" } else { "\"\"" };
    inner.replace(pair, &pair[..1])
}

fn lex(text: &str, flavor: Flavor) -> Vec<(format::Kind, usize, usize)> {
    format::tokenize(text, flavor)
        .into_iter()
        .map(|t| (t.kind, t.range.start, t.range.end))
        .collect()
}

fn to_t(text: &str, (kind, start, end): (format::Kind, usize, usize)) -> T {
    let raw = &text[start..end];
    let s = match kind {
        format::Kind::Word => raw.to_ascii_lowercase(),
        format::Kind::Quoted if raw.len() >= 2 => unquote(raw),
        _ => raw.to_owned(),
    };
    T {
        kind,
        start,
        end,
        s,
    }
}

fn ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// Index of the token closing the paren opened at `open`, or `toks.len()`.
fn matching_close(toks: &[T], open: usize) -> usize {
    let mut d = 0i32;
    for (i, t) in toks.iter().enumerate().skip(open) {
        match t.kind {
            format::Kind::Open => d += 1,
            format::Kind::Close => {
                d -= 1;
                if d == 0 {
                    return i;
                }
            }
            _ => {}
        }
    }
    toks.len()
}

// ----------------------------------------------------------------- scope

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Via {
    From,
    Join,
    Update,
    Into,
}

#[derive(Clone, Debug)]
struct Ref {
    /// Table, CTE or derived-table name.
    name: String,
    alias: Option<String>,
    /// (name, type)
    cols: Vec<(String, String)>,
    /// Index into `Catalog::tables` for real tables.
    table: Option<usize>,
    via: Via,
    /// Byte offset of the reference (order in the statement).
    pos: usize,
    /// 0 = the caret's query block, 1+ = enclosing blocks.
    rank: u8,
}

impl Ref {
    fn label(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.name)
    }
}

fn find_table(tables: &[TableInfo], schema: Option<&str>, name: &str) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (i, t) in tables.iter().enumerate() {
        if !t.name.eq_ignore_ascii_case(name) {
            continue;
        }
        if let Some(s) = schema {
            if t.schema.eq_ignore_ascii_case(s) {
                return Some(i);
            }
            continue;
        }
        let public = |j: usize| matches!(tables[j].schema.as_str(), "public" | "main");
        if best.is_none_or(|b| !public(b) && public(i)) {
            best = Some(i);
        }
    }
    best
}

fn table_cols(t: &TableInfo) -> Vec<(String, String)> {
    t.columns
        .iter()
        .map(|c| (c.name.clone(), c.data_type.clone()))
        .collect()
}

struct Scope<'c> {
    cat: &'c Catalog<'c>,
    ctes: Vec<Ref>,
}

impl Scope<'_> {
    /// `name` / `schema.name` → a reference with columns.
    fn resolve(&self, schema: Option<&str>, name: &str) -> (Option<usize>, Vec<(String, String)>) {
        if schema.is_none()
            && let Some(c) = self.ctes.iter().find(|c| c.name.eq_ignore_ascii_case(name))
        {
            return (None, c.cols.clone());
        }
        match find_table(self.cat.tables, schema, name) {
            Some(i) => (Some(i), table_cols(&self.cat.tables[i])),
            None => (None, Vec::new()),
        }
    }

    /// Table references at the top level of `toks` (one query block).
    fn refs_at_level(&self, toks: &[T]) -> Vec<Ref> {
        let mut out = Vec::new();
        let mut d = 0i32;
        let mut in_from = false;
        let mut i = 0;
        while i < toks.len() {
            let t = &toks[i];
            match t.kind {
                format::Kind::Open => d += 1,
                format::Kind::Close => d -= 1,
                _ => {}
            }
            if d != 0 || t.is(format::Kind::Open) {
                i += 1;
                continue;
            }
            let via = match t.s.as_str() {
                _ if t.is(format::Kind::Comma) && in_from => Some(Via::From),
                "from" if t.is(format::Kind::Word) => Some(Via::From),
                "join" if t.is(format::Kind::Word) => Some(Via::Join),
                "update" if t.is(format::Kind::Word) => Some(Via::Update),
                "into" if t.is(format::Kind::Word) => Some(Via::Into),
                _ => None,
            };
            if let Some(via) = via {
                in_from = matches!(via, Via::From | Via::Join);
                if let Some((r, next)) = self.parse_ref(toks, i + 1, via) {
                    out.push(r);
                    i = next;
                    continue;
                }
            } else if t.is(format::Kind::Word) && RESERVED.contains(&t.s.as_str()) {
                in_from = false;
            }
            i += 1;
        }
        out
    }

    fn parse_ref(&self, toks: &[T], mut i: usize, via: Via) -> Option<(Ref, usize)> {
        while toks
            .get(i)
            .is_some_and(|t| t.word("lateral") || t.word("only"))
        {
            i += 1;
        }
        let first = toks.get(i)?;
        let pos = first.start;
        let (name, table, cols);
        if first.is(format::Kind::Open) {
            let close = matching_close(toks, i);
            let inner = &toks[i + 1..close.min(toks.len())];
            cols = self.select_outputs(inner);
            i = close + 1;
            table = None;
            name = String::new();
        } else if first.is_ident() {
            let mut parts = vec![first.s.clone()];
            i += 1;
            while toks.get(i).is_some_and(|t| t.is(format::Kind::Dot))
                && toks.get(i + 1).is_some_and(T::is_ident)
            {
                parts.push(toks[i + 1].s.clone());
                i += 2;
            }
            name = parts.pop().unwrap_or_default();
            let (t, c) = self.resolve(parts.pop().as_deref(), &name);
            table = t;
            cols = c;
        } else {
            return None;
        }
        let mut alias = None;
        if toks.get(i).is_some_and(|t| t.word("as")) {
            i += 1;
            if let Some(t) = toks.get(i).filter(|t| t.is_ident()) {
                alias = Some(t.s.clone());
                i += 1;
            }
        } else if let Some(t) = toks.get(i).filter(|t| t.is_ident()) {
            alias = Some(t.s.clone());
            i += 1;
        }
        if name.is_empty() && alias.is_none() {
            return None;
        }
        let name = if name.is_empty() {
            alias.clone().unwrap_or_default()
        } else {
            name
        };
        Some((
            Ref {
                name,
                alias,
                cols,
                table,
                via,
                pos,
                rank: 0,
            },
            i,
        ))
    }

    /// Output columns of a `select …` (CTE bodies, derived tables).
    fn select_outputs(&self, toks: &[T]) -> Vec<(String, String)> {
        let mut d = 0i32;
        let mut sel = None;
        let mut from = toks.len();
        for (i, t) in toks.iter().enumerate() {
            match t.kind {
                format::Kind::Open => d += 1,
                format::Kind::Close => d -= 1,
                format::Kind::Word if d == 0 => {
                    if t.s == "select" && sel.is_none() {
                        sel = Some(i + 1);
                    } else if sel.is_some()
                        && matches!(
                            t.s.as_str(),
                            "from" | "where" | "group" | "order" | "limit" | "union"
                        )
                    {
                        from = i;
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(mut s) = sel else {
            return Vec::new();
        };
        if toks.get(s).is_some_and(|t| t.word("distinct")) {
            s += 1;
        }
        let refs = self.refs_at_level(toks);
        let mut out = Vec::new();
        let mut d = 0i32;
        let mut item_start = s;
        for i in s..=from {
            let end = i == from;
            if !end {
                match toks[i].kind {
                    format::Kind::Open => d += 1,
                    format::Kind::Close => d -= 1,
                    _ => {}
                }
            }
            if end || (d == 0 && toks[i].is(format::Kind::Comma)) {
                self.output_name(&toks[item_start..i], &refs, &mut out);
                item_start = i + 1;
            }
        }
        out
    }

    fn output_name(&self, item: &[T], refs: &[Ref], out: &mut Vec<(String, String)>) {
        let Some(last) = item.last() else {
            return;
        };
        if last.is(format::Kind::Op) && last.s == "*" {
            // `*` or `x.*`
            let q = (item.len() >= 3).then(|| item[item.len() - 3].s.as_str());
            for r in refs {
                if q.is_none_or(|q| r.label().eq_ignore_ascii_case(q)) {
                    out.extend(r.cols.iter().cloned());
                }
            }
            return;
        }
        if !last.is_ident() {
            return;
        }
        let prev = item.len().checked_sub(2).map(|i| &item[i]);
        let is_column = prev.is_none_or(|p| p.is(format::Kind::Dot));
        let ty = if is_column {
            let q = (item.len() >= 3).then(|| item[item.len() - 3].s.as_str());
            refs.iter()
                .filter(|r| q.is_none_or(|q| r.label().eq_ignore_ascii_case(q)))
                .flat_map(|r| r.cols.iter())
                .find(|(n, _)| n.eq_ignore_ascii_case(&last.s))
                .map(|(_, t)| t.clone())
                .unwrap_or_default()
        } else {
            String::new()
        };
        out.push((last.s.clone(), ty));
    }

    /// `with a as (…), b (x, y) as (…)` at the start of a statement.
    fn parse_ctes(&mut self, toks: &[T]) {
        if !toks.first().is_some_and(|t| t.word("with")) {
            return;
        }
        let mut i = 1;
        if toks.get(i).is_some_and(|t| t.word("recursive")) {
            i += 1;
        }
        loop {
            let Some(name) = toks.get(i).filter(|t| t.is_ident()) else {
                return;
            };
            let name_s = name.s.clone();
            let pos = name.start;
            i += 1;
            let mut explicit = None;
            if toks.get(i).is_some_and(|t| t.is(format::Kind::Open)) {
                let close = matching_close(toks, i);
                explicit = Some(
                    toks[i + 1..close.min(toks.len())]
                        .iter()
                        .filter(|t| t.is_ident())
                        .map(|t| (t.s.clone(), String::new()))
                        .collect::<Vec<_>>(),
                );
                i = close + 1;
            }
            if !toks.get(i).is_some_and(|t| t.word("as")) {
                return;
            }
            i += 1;
            while toks
                .get(i)
                .is_some_and(|t| t.word("not") || t.word("materialized"))
            {
                i += 1;
            }
            if !toks.get(i).is_some_and(|t| t.is(format::Kind::Open)) {
                return;
            }
            let close = matching_close(toks, i);
            let body = &toks[i + 1..close.min(toks.len())];
            let cols = explicit.unwrap_or_else(|| self.select_outputs(body));
            self.ctes.push(Ref {
                name: name_s,
                alias: None,
                cols,
                table: None,
                via: Via::From,
                pos,
                rank: 0,
            });
            i = close + 1;
            if toks.get(i).is_some_and(|t| t.is(format::Kind::Comma)) {
                i += 1;
            } else {
                return;
            }
        }
    }
}

// ---------------------------------------------------------------- clause

#[derive(Clone, Copy, Debug)]
struct ClauseAt {
    clause: Clause,
    /// Index (in `before`) of the clause keyword or paren.
    at: Option<usize>,
}

/// Walk back from the caret at the same paren depth to the clause keyword.
fn clause_at(before: &[T]) -> ClauseAt {
    let mut d = 0i32;
    let mut i = before.len();
    while i > 0 {
        i -= 1;
        let t = &before[i];
        match t.kind {
            format::Kind::Close => d += 1,
            format::Kind::Open => {
                if d > 0 {
                    d -= 1;
                    continue;
                }
                // The caret is inside this paren.
                let prev = i.checked_sub(1).map(|j| &before[j]);
                if prev.is_some_and(|p| p.word("values")) {
                    return ClauseAt {
                        clause: Clause::Values,
                        at: Some(i),
                    };
                }
                if prev.is_some_and(T::is_ident) {
                    // insert into [schema.]t ( …
                    let mut j = i - 1;
                    while j >= 2 && before[j - 1].is(format::Kind::Dot) {
                        j -= 2;
                    }
                    if j >= 1 && before[j - 1].word("into") {
                        return ClauseAt {
                            clause: Clause::InsertCols,
                            at: Some(i),
                        };
                    }
                }
                // A function call, IN list or grouping: keep walking outward.
            }
            format::Kind::Word if d == 0 => {
                let c = match t.s.as_str() {
                    "select" | "returning" => Clause::SelectList,
                    "from" | "update" | "into" => Clause::From,
                    "join" => Clause::Join,
                    "on" => Clause::On,
                    "where" => Clause::Where,
                    "having" => Clause::Having,
                    "set" => Clause::Set,
                    "by" => match i.checked_sub(1).map(|j| before[j].s.as_str()) {
                        Some("group") => Clause::GroupBy,
                        _ => Clause::OrderBy,
                    },
                    "table" => {
                        let p = i.checked_sub(1).map(|j| before[j].s.as_str());
                        if matches!(p, Some("truncate" | "alter" | "drop" | "lock")) {
                            Clause::From
                        } else {
                            continue;
                        }
                    }
                    "limit" | "offset" | "fetch" | "with" | "union" | "intersect" | "except"
                    | "values" => Clause::Unknown,
                    _ => continue,
                };
                return ClauseAt {
                    clause: c,
                    at: Some(i),
                };
            }
            _ => {}
        }
    }
    ClauseAt {
        clause: Clause::Unknown,
        at: None,
    }
}

// ------------------------------------------------------------------ slots

#[derive(Clone, Debug, PartialEq)]
enum Slot {
    Start,
    Table,
    AfterTable,
    Column,
    JoinCondition,
    Operator(ColRef),
    Value(ColRef),
    Is,
    AfterValue,
    SetColumn,
    InsertCols(Vec<String>),
    Values(usize),
}

#[derive(Clone, Debug, PartialEq)]
struct ColRef {
    qualifier: Option<String>,
    name: String,
}

/// The column (`a` or `q.a`) whose last token is `before[end - 1]`.
fn col_before(before: &[T], end: usize) -> Option<ColRef> {
    let mut e = end;
    while e > 0 && before[e - 1].word("not") {
        e -= 1;
    }
    let last = before.get(e.checked_sub(1)?)?;
    if !last.is_ident() {
        return None;
    }
    let qualifier = (e >= 3 && before[e - 2].is(format::Kind::Dot) && before[e - 3].is_ident())
        .then(|| before[e - 3].s.clone());
    Some(ColRef {
        qualifier,
        name: last.s.clone(),
    })
}

/// Where in an expression (WHERE / ON / HAVING / SET) the caret is.
fn expr_slot(before: &[T], from: usize, column: Slot) -> Slot {
    if before.len() <= from {
        return column;
    }
    let n = before.len();
    let l = &before[n - 1];
    let value = |end: usize| col_before(before, end).map(Slot::Value);
    match l.kind {
        format::Kind::Op if CMP_OPS.contains(&l.s.as_str()) => {
            value(n - 1).unwrap_or(Slot::Value(ColRef {
                qualifier: None,
                name: String::new(),
            }))
        }
        format::Kind::Open | format::Kind::Comma => {
            // Inside `in (…`?
            let mut d = 0i32;
            for j in (from..n).rev() {
                match before[j].kind {
                    format::Kind::Close => d += 1,
                    format::Kind::Open if d > 0 => d -= 1,
                    format::Kind::Open => {
                        if j > 0 && before[j - 1].word("in") {
                            return value(j - 1).unwrap_or(column);
                        }
                        break;
                    }
                    _ => {}
                }
            }
            column
        }
        format::Kind::Word => match l.s.as_str() {
            "like" | "ilike" => value(n - 1).unwrap_or(column),
            "is" => Slot::Is,
            "and" | "or" | "not" | "on" | "where" | "having" | "when" | "then" | "else" | "set"
            | "case" | "exists" => column,
            "null" | "true" | "false" | "end" => Slot::AfterValue,
            _ if l.is_ident() => col_before(before, n).map(Slot::Operator).unwrap_or(column),
            _ => column,
        },
        format::Kind::Quoted => col_before(before, n).map(Slot::Operator).unwrap_or(column),
        format::Kind::Num | format::Kind::Str | format::Kind::Close | format::Kind::Param => {
            Slot::AfterValue
        }
        _ => column,
    }
}

fn slot_for(before: &[T], at: ClauseAt) -> Slot {
    let kw = at.at;
    let after = kw.map_or(0, |k| k + 1);
    let last = before.last();
    match at.clause {
        Clause::From | Clause::Join => {
            let Some(l) = last else {
                return Slot::Table;
            };
            if Some(before.len() - 1) == kw || l.is(format::Kind::Comma) {
                Slot::Table
            } else {
                Slot::AfterTable
            }
        }
        Clause::On => expr_slot(before, after, Slot::JoinCondition),
        Clause::Where | Clause::Having => expr_slot(before, after, Slot::Column),
        Clause::Set => {
            if last.is_some_and(|l| l.is(format::Kind::Comma)) || before.len() == after {
                Slot::SetColumn
            } else {
                match expr_slot(before, after, Slot::Column) {
                    Slot::Operator(_) => Slot::AfterValue,
                    Slot::Column => Slot::SetColumn,
                    s => s,
                }
            }
        }
        Clause::InsertCols => {
            let open = kw.unwrap_or(0);
            Slot::InsertCols(
                before[open + 1..]
                    .iter()
                    .filter(|t| t.is_ident())
                    .map(|t| t.s.clone())
                    .collect(),
            )
        }
        Clause::Values => {
            let open = kw.unwrap_or(0);
            let mut d = 0i32;
            let mut idx = 0;
            for t in &before[open + 1..] {
                match t.kind {
                    format::Kind::Open => d += 1,
                    format::Kind::Close => d -= 1,
                    format::Kind::Comma if d == 0 => idx += 1,
                    _ => {}
                }
            }
            Slot::Values(idx)
        }
        Clause::SelectList | Clause::GroupBy | Clause::OrderBy => Slot::Column,
        Clause::Unknown => {
            if before.is_empty() {
                Slot::Start
            } else {
                Slot::AfterValue
            }
        }
    }
}

// ---------------------------------------------------------------- scoring

/// Fuzzy match of `pat` (lower case) against `cand`: tier × 1000 + bonus,
/// or `None`. Tiers: 4 prefix, 3 word-boundary prefix, 2 substring,
/// 1 subsequence.
pub fn fuzzy(pat: &str, cand: &str) -> Option<i32> {
    if pat.is_empty() {
        return Some(0);
    }
    let lower;
    let c: &str = if cand.bytes().any(|b| b.is_ascii_uppercase()) {
        lower = cand.to_ascii_lowercase();
        &lower
    } else {
        cand
    };
    let short = -(c.len().min(200) as i32);
    if c.starts_with(pat) {
        return Some(4000 + short);
    }
    let boundary = |i: usize| {
        i == 0 || {
            let b = c.as_bytes()[i - 1];
            !b.is_ascii_alphanumeric()
        }
    };
    if let Some(i) = c.match_indices(pat).map(|(i, _)| i).find(|i| boundary(*i)) {
        return Some(3000 + short - i as i32);
    }
    if let Some(i) = c.find(pat) {
        return Some(2000 + short - i as i32);
    }
    // Subsequence, preferring word starts.
    let cb = c.as_bytes();
    let mut j = 0;
    let mut bonus = 0i32;
    let mut prev: Option<usize> = None;
    for &p in pat.as_bytes() {
        let mut found = None;
        // Prefer the next word-start occurrence, else the next occurrence.
        let mut k = j;
        while k < cb.len() {
            if cb[k] == p && boundary(k) {
                found = Some(k);
                break;
            }
            k += 1;
        }
        let k = match found {
            Some(k) => {
                bonus += 30;
                k
            }
            None => {
                let k = (j..cb.len()).find(|&k| cb[k] == p)?;
                if prev.is_some_and(|q| q + 1 == k) {
                    bonus += 15;
                }
                k
            }
        };
        prev = Some(k);
        j = k + 1;
    }
    Some(1000 + bonus.min(900) + short)
}

fn kind_weight(kind: Kind, rank: u8) -> i32 {
    match kind {
        Kind::JoinCond => 900,
        Kind::Postfix => 860,
        Kind::Snippet => 840,
        Kind::Value => 820,
        Kind::Operator => 800,
        Kind::Column if rank == 0 => 700,
        Kind::Column if rank == 1 => 600,
        Kind::Join => 560,
        Kind::Table => 500,
        Kind::Schema => 400,
        Kind::Keyword => 300,
        Kind::Function => 280,
        Kind::Column => 250,
    }
}

// ---------------------------------------------------------------- engine

struct Builder<'c> {
    word: String,
    start: usize,
    recent: &'c [String],
    items: Vec<Item>,
    seen: std::collections::HashSet<(String, Kind)>,
}

impl Builder<'_> {
    fn push(&mut self, label: String, insert: String, detail: String, kind: Kind, rank: u8) {
        self.push_at(label, insert, detail, kind, rank, self.start);
    }

    fn push_at(
        &mut self,
        label: String,
        insert: String,
        detail: String,
        kind: Kind,
        rank: u8,
        start: usize,
    ) {
        let Some(f) = fuzzy(&self.word, &label) else {
            return;
        };
        if !self.seen.insert((label.clone(), kind)) {
            return;
        }
        let recent = self
            .recent
            .iter()
            .take(5)
            .position(|r| *r == label)
            .map_or(0, |i| 90 - 15 * i as i32);
        let order = -(self.items.len().min(999) as i32) / 100;
        let score = f + kind_weight(kind, rank) + recent + order;
        self.items.push(Item {
            label,
            insert,
            detail,
            kind,
            start,
            score,
        });
    }

    fn keywords(&mut self, list: &[&str]) {
        for k in list {
            self.push((*k).into(), (*k).into(), String::new(), Kind::Keyword, 0);
        }
    }
}

fn is_numeric(ty: &str) -> bool {
    let t = ty.to_ascii_lowercase();
    [
        "int", "numeric", "decimal", "real", "double", "float", "serial", "number",
    ]
    .iter()
    .any(|k| t.contains(k))
        && !t.contains("interval")
        && !t.contains("point")
}

fn is_bool(ty: &str) -> bool {
    let t = ty.to_ascii_lowercase();
    t.starts_with("bool") || t == "tinyint(1)"
}

fn is_text(ty: &str) -> bool {
    let t = ty.to_ascii_lowercase();
    ["char", "text", "string", "citext", "name"]
        .iter()
        .any(|k| t.contains(k))
}

/// `v` as a SQL literal for a column of type `ty`.
pub fn literal(v: &str, ty: &str) -> String {
    if is_numeric(ty) && v.parse::<f64>().is_ok() {
        return v.to_owned();
    }
    if is_bool(ty) && matches!(v, "true" | "false" | "t" | "f") {
        return if v.starts_with('t') { "true" } else { "false" }.into();
    }
    format!("'{}'", v.replace('\'', "''"))
}

fn enum_labels(enums: &HashMap<String, Vec<String>>, ty: &str) -> Option<Vec<String>> {
    let norm = ty.replace('"', "");
    if let Some(l) = enums.get(&norm) {
        return Some(l.clone());
    }
    if let Some((_, last)) = norm.rsplit_once('.')
        && let Some(l) = enums.get(last)
    {
        return Some(l.clone());
    }
    crate::celledit::mysql_enum_labels(ty)
}

/// Short alias for a table: initials of its words (`order_items` → `oi`).
fn alias_for(name: &str, taken: &[String]) -> String {
    let mut a: String = name
        .split(['_', ' '])
        .filter_map(|w| w.chars().next())
        .collect::<String>()
        .to_ascii_lowercase();
    if a.is_empty() {
        a = "t".into();
    }
    if RESERVED.contains(&a.as_str()) {
        a.push('1');
    }
    let base = a.clone();
    let mut n = 2;
    while taken.iter().any(|t| t.eq_ignore_ascii_case(&a)) {
        a = format!("{base}{n}");
        n += 1;
    }
    a
}

/// `a.x = b.y [and …]` for every foreign key between `new` and `other`.
fn fk_conditions(cat: &Catalog, new: &Ref, new_label: &str, other: &Ref) -> Vec<String> {
    let (Some(ni), Some(oi)) = (new.table, other.table) else {
        return Vec::new();
    };
    let (nt, ot) = (&cat.tables[ni], &cat.tables[oi]);
    let mut out = Vec::new();
    let pair = |from: &TableInfo, fl: &str, to: &TableInfo, tl: &str, out: &mut Vec<String>| {
        for fk in crate::datanav::outgoing(from) {
            if fk.ref_schema == to.schema && fk.ref_table == to.name {
                let cond = fk
                    .columns
                    .iter()
                    .zip(&fk.ref_columns)
                    .map(|(a, b)| format!("{fl}.{a} = {tl}.{b}"))
                    .collect::<Vec<_>>()
                    .join(" and ");
                out.push(cond);
            }
        }
    };
    pair(ot, other.label(), nt, new_label, &mut out);
    pair(nt, new_label, ot, other.label(), &mut out);
    out
}

/// `x_id = other.id` guesses when there is no foreign key.
fn name_conditions(new: &Ref, new_label: &str, other: &Ref) -> Vec<String> {
    let single = |s: &str| {
        let s = s.to_ascii_lowercase();
        s.strip_suffix("ies")
            .map(|b| format!("{b}y"))
            .or_else(|| s.strip_suffix('s').map(str::to_owned))
            .unwrap_or(s)
    };
    let has = |r: &Ref, c: &str| r.cols.iter().any(|(n, _)| n.eq_ignore_ascii_case(c));
    let mut out = Vec::new();
    let fk = format!("{}_id", single(&other.name));
    if has(new, &fk) && has(other, "id") {
        out.push(format!("{new_label}.{fk} = {}.id", other.label()));
    }
    let fk = format!("{}_id", single(&new.name));
    if has(other, &fk) && has(new, "id") {
        out.push(format!("{}.{fk} = {new_label}.id", other.label()));
    }
    out
}

/// The deepest parenthesis nesting of `toks` (unclosed groups count).
fn paren_depth(toks: &[T]) -> usize {
    let (mut depth, mut max) = (0usize, 0usize);
    for t in toks {
        match t.kind {
            format::Kind::Open => {
                depth += 1;
                max = max.max(depth);
            }
            format::Kind::Close => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    max
}

/// Suggestions for the caret, or `None` when there is nothing sensible
/// (inside a comment or string, or an empty word that was not forced in a
/// context that does not suggest on its own).
pub fn suggest(text: &str, caret: usize, cat: &Catalog, forced: bool) -> Option<Suggestions> {
    let mut caret = caret.min(text.len());
    while !text.is_char_boundary(caret) {
        caret -= 1;
    }
    let all = lex(text, cat.flavor);
    // Inside a comment or string literal: nothing.
    for &(k, s, e) in &all {
        let inside = match k {
            format::Kind::LineComment => s < caret && caret <= e,
            format::Kind::BlockComment | format::Kind::Str => s < caret && caret < e,
            _ => false,
        };
        if inside {
            return None;
        }
    }
    // The statement around the caret.
    let stmt_start = all
        .iter()
        .filter(|t| t.0 == format::Kind::Semi && t.2 <= caret)
        .map(|t| t.2)
        .next_back()
        .unwrap_or(0);
    let stmt_end = all
        .iter()
        .find(|t| t.0 == format::Kind::Semi && t.1 >= caret)
        .map_or(text.len(), |t| t.1);
    let toks: Vec<T> = all
        .iter()
        .filter(|t| t.1 >= stmt_start && t.2 <= stmt_end)
        .filter(|t| !matches!(t.0, format::Kind::LineComment | format::Kind::BlockComment))
        .map(|&t| to_t(text, t))
        .collect();
    // The scope walk below rescans the statement per open paren and recurses
    // per derived table: a statement over the token or nesting cap gets no
    // suggestions (S5b #24).
    if toks.len() > crate::limits::MAX_SUGGEST_TOKENS
        || paren_depth(&toks) > crate::limits::MAX_NESTING
    {
        return None;
    }

    // The word being typed and an optional `qualifier.` before it.
    let bytes = text.as_bytes();
    let mut word_start = caret;
    while word_start > 0 && ident_byte(bytes[word_start - 1]) {
        word_start -= 1;
    }
    let word = text[word_start..caret].to_ascii_lowercase();
    let mut qual: Option<(String, usize)> = None;
    if word_start > 0 && bytes[word_start - 1] == b'.' {
        if let Some(q) = toks
            .iter()
            .find(|t| t.end == word_start - 1 && t.is_ident())
        {
            qual = Some((q.s.clone(), q.start));
        } else {
            let mut s = word_start - 1;
            while s > 0 && ident_byte(bytes[s - 1]) {
                s -= 1;
            }
            if s < word_start - 1 {
                qual = Some((text[s..word_start - 1].to_ascii_lowercase(), s));
            }
        }
    }
    let anchor = qual.as_ref().map_or(word_start, |q| q.1);
    let before: Vec<T> = toks.iter().filter(|t| t.end <= anchor).cloned().collect();

    // Scope: CTEs, then the caret's query block and the blocks around it.
    let mut scope = Scope {
        cat,
        ctes: Vec::new(),
    };
    scope.parse_ctes(&toks);
    let mut stack: Vec<usize> = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        if t.start >= anchor {
            break;
        }
        match t.kind {
            format::Kind::Open => stack.push(i),
            format::Kind::Close => {
                stack.pop();
            }
            _ => {}
        }
    }
    let mut refs: Vec<Ref> = Vec::new();
    let mut rank = 0u8;
    let is_query = |s: &[T]| {
        s.first()
            .is_some_and(|t| t.word("select") || t.word("with"))
    };
    for &o in stack.iter().rev() {
        let close = matching_close(&toks, o);
        let region = &toks[o + 1..close.min(toks.len())];
        if is_query(region) {
            for mut r in scope.refs_at_level(region) {
                r.rank = rank;
                refs.push(r);
            }
            rank = rank.saturating_add(1);
        }
    }
    for mut r in scope.refs_at_level(&toks) {
        r.rank = rank;
        refs.push(r);
    }

    let at = clause_at(&before);
    let slot = slot_for(&before, at);
    let qualified = qual.is_some();
    // Empty words only pop up by themselves where the next thing is clear.
    if !forced && !qualified && word.is_empty() {
        let auto = matches!(
            slot,
            Slot::Table | Slot::JoinCondition | Slot::Value(_) | Slot::Values(_)
        );
        if !auto {
            return None;
        }
    }

    let mut b = Builder {
        word: word.clone(),
        start: word_start,
        recent: cat.recent,
        items: Vec::new(),
        seen: Default::default(),
    };
    let mut hint = None;
    let mut value_target = None;

    if let Some((q, qstart)) = &qual {
        qualified_items(&mut b, cat, &refs, &before, q, *qstart, slot.clone());
    } else {
        value_target = value_target_of(cat, &refs, &slot, insert_column_list(&toks));
        slot_items(
            &mut b,
            cat,
            &scope,
            &refs,
            slot,
            insert_column_list(&toks),
            &mut hint,
        );
    }

    if b.items.is_empty() {
        return None;
    }
    b.items.sort_by_key(|i| std::cmp::Reverse(i.score));
    b.items.truncate(MAX_ITEMS);
    Some(Suggestions {
        value_target,
        hint,
        items: b.items,
    })
}

/// `name` as an identifier for `flavor`: bare when it is plain lower case.
fn ident(name: &str, flavor: Flavor) -> String {
    let plain = name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && name.bytes().next().is_some_and(|b| !b.is_ascii_digit());
    if plain {
        name.to_owned()
    } else if flavor.pg_like() {
        format!("\"{}\"", name.replace('"', "\"\""))
    } else {
        format!("`{}`", name.replace('`', "``"))
    }
}

/// Suggestions for a WHERE fragment typed for one table (the filter bar):
/// the text is read as `select * from <schema.table> where <text>` and the
/// item offsets are mapped back into `text`.
pub fn suggest_where(
    schema: &str,
    table: &str,
    text: &str,
    caret: usize,
    cat: &Catalog,
    forced: bool,
) -> Option<Suggestions> {
    let prefix = format!(
        "select * from {}.{} where ",
        ident(schema, cat.flavor),
        ident(table, cat.flavor)
    );
    let wrapped = format!("{prefix}{text}");
    let mut s = suggest(&wrapped, prefix.len() + caret.min(text.len()), cat, forced)?;
    s.items.retain(|i| i.start >= prefix.len());
    for i in &mut s.items {
        i.start -= prefix.len();
    }
    (!s.items.is_empty()).then_some(s)
}

/// Where the value being typed starts in a filter-row cell: after an
/// operator prefix (`>=`, `!`, `~`, …), the last `,` of a list or the `..`
/// of a range, and any spaces.
pub fn cell_value_start(text: &str) -> usize {
    let mut at = 0;
    for p in [">=", "<=", "!=", "<>", ">", "<", "=", "!", "^", "~"] {
        if text.starts_with(p) {
            at = p.len();
            break;
        }
    }
    if let Some(i) = text.rfind(',') {
        at = at.max(i + 1);
    }
    if let Some(i) = text.rfind("..") {
        at = at.max(i + 2);
    }
    at + text[at..].len() - text[at..].trim_start().len()
}

/// Value suggestions for a filter-row cell: `values` are (value, detail)
/// candidates for the column (enum labels, page values, …), fuzzy-matched
/// against the value being typed. Empty input only suggests when `forced`.
pub fn suggest_cell(text: &str, values: &[(String, String)], forced: bool) -> Option<Suggestions> {
    let start = cell_value_start(text);
    let part = text[start..].to_ascii_lowercase();
    if part.is_empty() && !forced {
        return None;
    }
    let mut items: Vec<Item> = values
        .iter()
        .enumerate()
        .filter(|(_, (v, _))| !v.eq_ignore_ascii_case(&part))
        .filter_map(|(i, (v, d))| {
            fuzzy(&part, v).map(|f| Item {
                label: v.clone(),
                insert: v.clone(),
                detail: d.clone(),
                kind: Kind::Value,
                start,
                score: f - i as i32,
            })
        })
        .collect();
    items.sort_by_key(|i| std::cmp::Reverse(i.score));
    items.truncate(MAX_ITEMS);
    (!items.is_empty()).then_some(Suggestions {
        value_target: None,
        hint: None,
        items,
    })
}

fn column_items(b: &mut Builder, refs: &[Ref], set_style: bool) {
    // A column name in two references is inserted qualified.
    let mut count: HashMap<String, usize> = HashMap::new();
    for r in refs.iter().filter(|r| r.rank == 0) {
        for (c, _) in &r.cols {
            *count.entry(c.to_ascii_lowercase()).or_default() += 1;
        }
    }
    let many = refs.iter().filter(|r| r.rank == 0).count() > 1;
    for r in refs {
        for (c, ty) in &r.cols {
            let dup = count.get(&c.to_ascii_lowercase()).copied().unwrap_or(0) > 1;
            let (label, insert) = if (dup && r.rank == 0) || r.rank > 0 {
                let q = format!("{}.{c}", r.label());
                (q.clone(), q)
            } else if set_style {
                (c.clone(), format!("{c} = "))
            } else {
                (c.clone(), c.clone())
            };
            let detail = if many || r.rank > 0 {
                format!("{ty}  {}", r.label())
            } else {
                ty.clone()
            };
            b.push(label, insert, detail, Kind::Column, r.rank);
        }
    }
}

fn table_insert(cat: &Catalog, t: &TableInfo) -> String {
    let qualify = cat.flavor.pg_like()
        && t.schema != "public"
        && !(cat.flavor == Flavor::Duckdb && t.schema == "main");
    if qualify {
        format!("{}.{}", t.schema, t.name)
    } else {
        t.name.clone()
    }
}

fn table_items(b: &mut Builder, cat: &Catalog, scope: &Scope) {
    for c in &scope.ctes {
        b.push(c.name.clone(), c.name.clone(), "cte".into(), Kind::Table, 0);
    }
    for t in cat.tables {
        b.push(
            t.name.clone(),
            table_insert(cat, t),
            format!("{}  {}", t.kind.to_ascii_lowercase(), t.schema),
            Kind::Table,
            0,
        );
    }
    let mut schemas: Vec<&str> = cat.tables.iter().map(|t| t.schema.as_str()).collect();
    schemas.sort_unstable();
    schemas.dedup();
    for s in schemas {
        b.push(s.into(), format!("{s}."), "schema".into(), Kind::Schema, 0);
    }
}

/// Whole `table alias on cond` items for tables linked by a foreign key to
/// a reference already in scope.
fn join_items(b: &mut Builder, cat: &Catalog, refs: &[Ref]) {
    let taken: Vec<String> = refs.iter().map(|r| r.label().to_owned()).collect();
    for r in refs.iter().filter(|r| r.rank == 0) {
        let Some(ri) = r.table else {
            continue;
        };
        let rt = &cat.tables[ri];
        let mut linked: Vec<usize> = Vec::new();
        for fk in crate::datanav::outgoing(rt) {
            if let Some(i) = find_table(cat.tables, Some(&fk.ref_schema), &fk.ref_table) {
                linked.push(i);
            }
        }
        for fk in crate::datanav::incoming(cat.tables, &rt.schema, &rt.name) {
            if let Some(i) = find_table(cat.tables, Some(&fk.schema), &fk.table) {
                linked.push(i);
            }
        }
        for i in linked {
            let t = &cat.tables[i];
            let alias = alias_for(&t.name, &taken);
            let new = Ref {
                name: t.name.clone(),
                alias: Some(alias.clone()),
                cols: table_cols(t),
                table: Some(i),
                via: Via::Join,
                pos: usize::MAX,
                rank: 0,
            };
            for cond in fk_conditions(cat, &new, &alias, r) {
                let label = format!("{} {alias} on {cond}", table_insert(cat, t));
                b.push(label.clone(), label, "foreign key".into(), Kind::Join, 0);
            }
        }
    }
}

fn join_condition_items(b: &mut Builder, cat: &Catalog, refs: &[Ref]) {
    // The newest joined reference against every earlier one.
    let block: Vec<&Ref> = refs.iter().filter(|r| r.rank == 0).collect();
    let Some(new) = block
        .iter()
        .filter(|r| r.via == Via::Join)
        .max_by_key(|r| r.pos)
    else {
        return;
    };
    for other in block.iter().filter(|r| r.pos < new.pos) {
        let mut conds = fk_conditions(cat, new, new.label(), other);
        let fk = !conds.is_empty();
        if !fk {
            conds = name_conditions(new, new.label(), other);
        }
        for c in conds {
            let detail = if fk { "foreign key" } else { "by name" };
            b.push(c.clone(), c, detail.into(), Kind::JoinCond, 0);
        }
    }
}

/// The reference and column type `c` points at.
fn resolve_col<'r>(refs: &'r [Ref], c: &ColRef) -> Option<(&'r Ref, String, String)> {
    let mut rs: Vec<&Ref> = refs
        .iter()
        .filter(|r| {
            c.qualifier
                .as_deref()
                .is_none_or(|q| r.label().eq_ignore_ascii_case(q) || r.name.eq_ignore_ascii_case(q))
        })
        .collect();
    rs.sort_by_key(|r| r.rank);
    rs.into_iter().find_map(|r| {
        r.cols
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(&c.name))
            .map(|(n, t)| (r, n.clone(), t.clone()))
    })
}

fn operator_items(b: &mut Builder, cat: &Catalog, ty: &str) {
    let mut ops: Vec<(&str, &str)> = vec![
        ("=", "= "),
        ("<>", "<> "),
        ("in (…)", "in ($0)"),
        ("not in (…)", "not in ($0)"),
        ("is null", "is null"),
        ("is not null", "is not null"),
    ];
    if is_numeric(ty) || ty.to_ascii_lowercase().contains("date") || ty.contains("time") {
        ops.extend([
            (">", "> "),
            ("<", "< "),
            (">=", ">= "),
            ("<=", "<= "),
            ("between … and …", "between $0 and "),
        ]);
    }
    if is_text(ty) || ty.is_empty() {
        ops.push(("like '…%'", "like '$0%'"));
        if cat.flavor.pg_like() {
            ops.push(("ilike '…%'", "ilike '$0%'"));
        }
    }
    if is_bool(ty) {
        ops.extend([("is true", "is true"), ("is false", "is false")]);
    }
    for (l, i) in ops {
        b.push(l.into(), i.into(), String::new(), Kind::Operator, 0);
    }
}

fn value_items(
    b: &mut Builder,
    cat: &Catalog,
    target: Option<(&Ref, String, String)>,
    with_null: bool,
    with_default: bool,
) {
    if let Some((r, col, ty)) = target {
        if let Some(labels) = enum_labels(cat.enums, &ty) {
            for l in labels {
                let lit = literal(&l, "text");
                b.push(lit.clone(), lit, format!("{ty}  enum"), Kind::Value, 0);
            }
        }
        if is_bool(&ty) {
            for v in ["true", "false"] {
                b.push(v.into(), v.into(), ty.clone(), Kind::Value, 0);
            }
        }
        if let Some(ti) = r.table {
            let t = &cat.tables[ti];
            for v in (cat.values)(&t.schema, &t.name, &col).into_iter().take(5) {
                let lit = literal(&v, &ty);
                b.push(lit.clone(), lit, format!("common  {col}"), Kind::Value, 0);
            }
        }
    }
    if with_null {
        b.push("null".into(), "null".into(), String::new(), Kind::Value, 1);
    }
    if with_default {
        b.push(
            "default".into(),
            "default".into(),
            String::new(),
            Kind::Value,
            1,
        );
    }
}

/// The catalog column a value slot is about.
fn value_target_of(
    cat: &Catalog,
    refs: &[Ref],
    slot: &Slot,
    insert_cols: Option<Vec<String>>,
) -> Option<(String, String, String)> {
    let (r, col) = match slot {
        Slot::Value(c) => resolve_col(refs, c).map(|(r, n, _)| (r, n))?,
        Slot::Values(idx) => {
            let t = target(refs, Via::Into)?;
            let cols = insert_cols.unwrap_or_else(|| t.cols.iter().map(|c| c.0.clone()).collect());
            (t, cols.get(*idx)?.clone())
        }
        _ => return None,
    };
    let t = &cat.tables[r.table?];
    Some((t.schema.clone(), t.name.clone(), col))
}

fn function_items(b: &mut Builder) {
    for (l, i) in [
        ("count(*)", "count(*)"),
        ("count()", "count($0)"),
        ("sum()", "sum($0)"),
        ("avg()", "avg($0)"),
        ("min()", "min($0)"),
        ("max()", "max($0)"),
        ("coalesce()", "coalesce($0)"),
        ("now()", "now()"),
    ] {
        b.push(l.into(), i.into(), "function".into(), Kind::Function, 0);
    }
}

fn target(refs: &[Ref], via: Via) -> Option<&Ref> {
    refs.iter().find(|r| r.rank == 0 && r.via == via)
}

fn slot_items(
    b: &mut Builder,
    cat: &Catalog,
    scope: &Scope,
    refs: &[Ref],
    slot: Slot,
    insert_cols: Option<Vec<String>>,
    hint: &mut Option<String>,
) {
    match slot {
        Slot::Start => {
            b.keywords(&[
                "select",
                "with",
                "insert into",
                "update",
                "delete from",
                "explain",
                "create table",
                "alter table",
                "drop table",
                "truncate",
                "begin",
                "commit",
                "rollback",
            ]);
            if !b.word.is_empty() {
                table_items(b, cat, scope);
                b.keywords(cat.keywords);
            }
        }
        Slot::Table => {
            join_items(b, cat, refs);
            table_items(b, cat, scope);
        }
        Slot::AfterTable => {
            b.keywords(&[
                "as",
                "where",
                "join",
                "left join",
                "inner join",
                "on",
                "group by",
                "order by",
                "limit",
                "set",
                "values",
            ]);
        }
        Slot::JoinCondition => {
            join_condition_items(b, cat, refs);
            column_items(b, refs, false);
        }
        Slot::Column => {
            let in_scope = refs.iter().any(|r| !r.cols.is_empty());
            column_items(b, refs, false);
            if !in_scope && !b.word.is_empty() {
                // No FROM yet: columns of every table, ranked low. Score
                // first and build only the best ones (large catalogs).
                let mut hits: Vec<(i32, usize, usize)> = Vec::new();
                for (ti, t) in cat.tables.iter().enumerate() {
                    for (ci, c) in t.columns.iter().enumerate() {
                        if let Some(f) = fuzzy(&b.word, &c.name) {
                            hits.push((f, ti, ci));
                        }
                    }
                }
                if hits.len() > MAX_ITEMS {
                    hits.select_nth_unstable_by_key(MAX_ITEMS, |h| std::cmp::Reverse(h.0));
                    hits.truncate(MAX_ITEMS);
                }
                for (_, ti, ci) in hits {
                    let (t, c) = (&cat.tables[ti], &cat.tables[ti].columns[ci]);
                    b.push(
                        c.name.clone(),
                        c.name.clone(),
                        format!("{}  {}", c.data_type, t.name),
                        Kind::Column,
                        2,
                    );
                }
            }
            function_items(b);
            b.keywords(&[
                "from", "distinct", "as", "case", "when", "then", "else", "end", "and", "or",
                "not", "in", "is", "null", "like", "between", "exists", "asc", "desc", "group by",
                "order by", "having", "limit",
            ]);
            b.keywords(cat.keywords);
        }
        Slot::Operator(c) => {
            let ty = resolve_col(refs, &c).map(|r| r.2).unwrap_or_default();
            operator_items(b, cat, &ty);
            b.keywords(&["and", "or", "as", "asc", "desc"]);
        }
        Slot::Value(c) => {
            let t = resolve_col(refs, &c);
            if let Some((_, col, ty)) = &t {
                *hint = Some(format!("{col}  {ty}"));
            }
            value_items(b, cat, t, false, false);
        }
        Slot::Is => b.keywords(&["null", "not null", "true", "false", "distinct from"]),
        Slot::AfterValue => {
            b.keywords(&[
                "and",
                "or",
                "order by",
                "group by",
                "limit",
                "returning",
                "union",
            ]);
            b.keywords(cat.keywords);
        }
        Slot::SetColumn => {
            let t: Vec<Ref> = target(refs, Via::Update).into_iter().cloned().collect();
            column_items(b, &t, true);
        }
        Slot::InsertCols(listed) => {
            let Some(t) = target(refs, Via::Into) else {
                return;
            };
            let open: Vec<&(String, String)> = t
                .cols
                .iter()
                .filter(|(c, _)| !listed.iter().any(|l| l.eq_ignore_ascii_case(c)))
                .collect();
            if listed.is_empty() && open.len() > 1 {
                let all = open
                    .iter()
                    .map(|c| c.0.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                b.push(all.clone(), all, "all columns".into(), Kind::Column, 0);
            }
            for (c, ty) in open {
                b.push(c.clone(), c.clone(), ty.clone(), Kind::Column, 0);
            }
        }
        Slot::Values(idx) => {
            let Some(t) = target(refs, Via::Into) else {
                return;
            };
            let cols = insert_cols
                .clone()
                .unwrap_or_else(|| t.cols.iter().map(|c| c.0.clone()).collect());
            let Some(col) = cols.get(idx) else {
                return;
            };
            let ty = t
                .cols
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(col))
                .map(|c| c.1.clone())
                .unwrap_or_default();
            *hint = Some(format!("{}. {col}  {ty}", idx + 1));
            value_items(b, cat, Some((t, col.clone(), ty)), true, true);
        }
    }
}

/// The explicit column list of `insert into t (a, b, …)`, if any.
fn insert_column_list(toks: &[T]) -> Option<Vec<String>> {
    let into = toks.iter().position(|t| t.word("into"))?;
    let mut i = into + 1;
    if !toks.get(i).is_some_and(T::is_ident) {
        return None;
    }
    i += 1;
    while toks.get(i).is_some_and(|t| t.is(format::Kind::Dot)) {
        i += 2;
    }
    if !toks.get(i).is_some_and(|t| t.is(format::Kind::Open)) {
        return None;
    }
    let close = matching_close(toks, i);
    Some(
        toks[i + 1..close.min(toks.len())]
            .iter()
            .filter(|t| t.is_ident())
            .map(|t| t.s.clone())
            .collect(),
    )
}

/// The statement `orders.desc` expands to: the engine's own describe where
/// it has one, else the information schema (PostgreSQL).
fn describe_sql(flavor: Flavor, t: &TableInfo, name: &str) -> String {
    match flavor {
        Flavor::Mysql | Flavor::Duckdb => format!("describe {name}"),
        Flavor::Sqlite => format!("pragma table_info({name})"),
        Flavor::Postgres => format!(
            "select column_name, data_type, is_nullable, column_default \
             from information_schema.columns where table_schema = '{}' and table_name = '{}' \
             order by ordinal_position",
            t.schema.replace('\'', "''"),
            t.name.replace('\'', "''")
        ),
    }
}

/// `col.in` / `col.null` / `col.like` when `q` is a column in scope
/// (optionally behind `alias.`): the replacement starts at the alias so the
/// qualified name is kept.
fn column_postfix(b: &mut Builder, refs: &[Ref], before: &[T], q: &str, qstart: usize) {
    let n = before.len();
    let qualifier = (n >= 2 && before[n - 1].is(format::Kind::Dot) && before[n - 2].is_ident())
        .then(|| &before[n - 2]);
    let is_col = |r: &Ref| r.cols.iter().any(|(c, _)| c.eq_ignore_ascii_case(q));
    let (start, lead) = match qualifier {
        Some(a) => {
            if !refs
                .iter()
                .any(|r| r.label().eq_ignore_ascii_case(&a.s) && is_col(r))
            {
                return;
            }
            (a.start, format!("{}.", a.s))
        }
        None => {
            // A table or alias name is not a column here.
            if refs.iter().any(|r| r.label().eq_ignore_ascii_case(q)) || !refs.iter().any(is_col) {
                return;
            }
            (qstart, String::new())
        }
    };
    let col = format!("{lead}{q}");
    let items = [
        (
            "in",
            format!("{col} in (${{1}})$0"),
            format!("{col} in (…)"),
        ),
        ("null", format!("{col} is null$0"), format!("{col} is null")),
        (
            "notnull",
            format!("{col} is not null$0"),
            format!("{col} is not null"),
        ),
        (
            "like",
            format!("{col} like '%${{1}}%'$0"),
            format!("{col} like '%…%'"),
        ),
    ];
    for (label, insert, detail) in items {
        b.push_at(label.into(), insert, detail, Kind::Postfix, 0, start);
    }
}

fn qualified_items(
    b: &mut Builder,
    cat: &Catalog,
    refs: &[Ref],
    before: &[T],
    q: &str,
    qstart: usize,
    _slot: Slot,
) {
    // Postfix templates at the start of a statement.
    if before.is_empty()
        && let Some(ti) = find_table(cat.tables, None, q)
    {
        let t = &cat.tables[ti];
        let name = table_insert(cat, t);
        let a = alias_for(&t.name, &[]);
        b.push_at(
            "sel".into(),
            format!("select * from {name}$0"),
            format!("select * from {name}"),
            Kind::Postfix,
            0,
            qstart,
        );
        b.push_at(
            "cnt".into(),
            format!("select count(*) from {name}$0"),
            format!("select count(*) from {name}"),
            Kind::Postfix,
            0,
            qstart,
        );
        b.push_at(
            "where".into(),
            format!("select * from {name} where $0"),
            format!("select * from {name} where …"),
            Kind::Postfix,
            0,
            qstart,
        );
        b.push_at(
            "count".into(),
            format!("select count(*) from {name}$0"),
            format!("select count(*) from {name}"),
            Kind::Postfix,
            0,
            qstart,
        );
        // `insert into t (a, b) values (${1:a}, ${2:b})`: columns the
        // database fills by itself (identity, generated, defaulted keys) are
        // left out.
        let cols: Vec<&crate::model::ColumnInfo> = t
            .columns
            .iter()
            .filter(|c| {
                c.generated.is_empty() && c.identity.is_empty() && !(c.is_pk && c.has_default)
            })
            .collect();
        if !cols.is_empty() {
            let names: Vec<String> = cols.iter().map(|c| ident(&c.name, cat.flavor)).collect();
            let vals: Vec<String> = cols
                .iter()
                .enumerate()
                .map(|(i, c)| format!("${{{}:{}}}", i + 1, c.name.replace('}', "")))
                .collect();
            let head = format!("insert into {name} ({})", names.join(", "));
            b.push_at(
                "ins".into(),
                format!("{head} values ({})$0", vals.join(", ")),
                format!("{head} values (…)"),
                Kind::Postfix,
                0,
                qstart,
            );
        }
        let desc = describe_sql(cat.flavor, t, &name);
        b.push_at(
            "desc".into(),
            format!("{desc}$0"),
            desc,
            Kind::Postfix,
            0,
            qstart,
        );
        let me = Ref {
            name: t.name.clone(),
            alias: Some(a.clone()),
            cols: table_cols(t),
            table: Some(ti),
            via: Via::From,
            pos: 0,
            rank: 0,
        };
        let mut joins = Builder {
            word: String::new(),
            start: 0,
            recent: &[],
            items: Vec::new(),
            seen: Default::default(),
        };
        join_items(&mut joins, cat, std::slice::from_ref(&me));
        for j in joins.items {
            let sql = format!("select * from {name} {a} join {}", j.insert);
            b.push_at(
                "join".into(),
                format!("{sql}$0"),
                sql,
                Kind::Postfix,
                0,
                qstart,
            );
        }
    }
    // Column postfix: `status.in`, `o.status.null`, `name.like`.
    column_postfix(b, refs, before, q, qstart);
    // alias / table in scope → its columns
    let mut hit = false;
    for r in refs {
        if r.label().eq_ignore_ascii_case(q)
            || (r.alias.is_none() && r.name.eq_ignore_ascii_case(q))
        {
            hit = true;
            for (c, ty) in &r.cols {
                b.push(c.clone(), c.clone(), ty.clone(), Kind::Column, r.rank);
            }
        }
    }
    // schema → tables
    for t in cat
        .tables
        .iter()
        .filter(|t| t.schema.eq_ignore_ascii_case(q))
    {
        hit = true;
        b.push(
            t.name.clone(),
            t.name.clone(),
            t.kind.to_ascii_lowercase(),
            Kind::Table,
            0,
        );
    }
    // a table that is not in scope
    if !hit && let Some(ti) = find_table(cat.tables, None, q) {
        for c in &cat.tables[ti].columns {
            b.push(
                c.name.clone(),
                c.name.clone(),
                c.data_type.clone(),
                Kind::Column,
                1,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review H7: a quoted name still being typed runs to the end of the
    /// text, which may end in a multi-byte character.
    #[test]
    fn unquote_takes_an_unterminated_name() {
        assert_eq!(unquote("\"m\n-- ลบข้อมูลเก่า"), "m\n-- ลบข้อมูลเก่า");
        assert_eq!(unquote("\"ก"), "ก");
        assert_eq!(unquote("\"a\"\"b\""), "a\"b");
        assert_eq!(unquote("`a``b`"), "a`b");
        assert_eq!(unquote("\"\""), "");
    }

    #[test]
    fn crafted_nesting_gets_no_suggestions_and_ends_quickly() {
        let t = std::time::Instant::now();
        let deep = format!("{}|", "select * from (".repeat(20_000));
        assert!(run_with(&deep, true, &[], KEYWORDS).is_none());
        let long = format!("select {}|", "a, ".repeat(30_000));
        assert!(run_with(&long, true, &[], KEYWORDS).is_none());
        assert!(t.elapsed().as_secs() < 1);
    }
    use crate::model::ConstraintKind;
    use crate::model::{ColumnInfo, ConstraintInfo};

    fn col(name: &str, ty: &str) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: ty.into(),
            nullable: true,
            is_pk: name == "id",
            has_default: false,
            default: None,
            identity: String::new(),
            generated: String::new(),
            attrs: Vec::new(),
            comment: None,
        }
    }

    fn table(schema: &str, name: &str, cols: &[(&str, &str)]) -> TableInfo {
        TableInfo {
            oid: 0,
            schema: schema.into(),
            name: name.into(),
            kind: "TABLE".into(),
            comment: None,
            columns: cols.iter().map(|(n, t)| col(n, t)).collect(),
            constraints: vec![],
            indexes: vec![],
            view_def: None,
            ddl: None,
            row_estimate: None,
        }
    }

    fn fk(t: &mut TableInfo, cols: &[&str], to: &str, ref_cols: &[&str]) {
        t.constraints.push(ConstraintInfo {
            name: format!("{}_{}_fkey", t.name, cols[0]),
            kind: ConstraintKind::Foreign,
            columns: cols.iter().map(|c| (*c).into()).collect(),
            ref_table: Some(("public".into(), to.into())),
            ref_columns: ref_cols.iter().map(|c| (*c).into()).collect(),
            ..Default::default()
        });
    }

    fn fixture() -> Vec<TableInfo> {
        let customers = table(
            "public",
            "customers",
            &[
                ("id", "int4"),
                ("name", "text"),
                ("email", "text"),
                ("tier", "tier"),
            ],
        );
        let mut orders = table(
            "public",
            "orders",
            &[
                ("id", "int4"),
                ("customer_id", "int4"),
                ("status", "order_status"),
                ("total", "numeric"),
                ("paid", "bool"),
                ("created_at", "timestamptz"),
            ],
        );
        fk(&mut orders, &["customer_id"], "customers", &["id"]);
        let mut items = table(
            "public",
            "order_items",
            &[
                ("id", "int4"),
                ("order_id", "int4"),
                ("product_id", "int4"),
                ("qty", "int4"),
            ],
        );
        fk(&mut items, &["order_id"], "orders", &["id"]);
        fk(&mut items, &["product_id"], "products", &["id"]);
        let products = table(
            "public",
            "products",
            &[("id", "int4"), ("name", "text"), ("price", "numeric")],
        );
        let menu = table(
            "cafe",
            "menu",
            &[("id", "int4"), ("dish", "text"), ("price", "numeric")],
        );
        vec![customers, orders, items, products, menu]
    }

    fn enums() -> HashMap<String, Vec<String>> {
        HashMap::from([
            (
                "order_status".to_owned(),
                vec!["new".into(), "paid".into(), "shipped".into()],
            ),
            ("tier".to_owned(), vec!["gold".into(), "silver".into()]),
        ])
    }

    fn values(_: &str, table: &str, col: &str) -> Vec<String> {
        match (table, col) {
            ("customers", "name") => vec!["Ann".into(), "O'Neil".into()],
            ("orders", "total") => vec!["12.50".into(), "8".into()],
            _ => Vec::new(),
        }
    }

    /// Suggestions for `sql` with the caret at `|`.
    fn run_with(sql: &str, forced: bool, recent: &[String], kw: &[&str]) -> Option<Suggestions> {
        let caret = sql.find('|').expect("caret marker");
        let text = sql.replace('|', "");
        let tables = fixture();
        let enums = enums();
        let cat = Catalog {
            tables: &tables,
            enums: &enums,
            keywords: kw,
            flavor: Flavor::Postgres,
            values: &values,
            recent,
        };
        suggest(&text, caret, &cat, forced)
    }

    fn run(sql: &str) -> Suggestions {
        run_with(sql, true, &[], KEYWORDS).expect("suggestions")
    }

    fn labels(s: &Suggestions) -> Vec<&str> {
        s.items.iter().map(|i| i.label.as_str()).collect()
    }

    fn clause(sql: &str) -> Clause {
        let caret = sql.find('|').expect("caret marker");
        let text = sql.replace('|', "");
        let toks: Vec<T> = lex(&text, Flavor::Postgres)
            .into_iter()
            .filter(|t| t.2 <= caret)
            .map(|t| to_t(&text, t))
            .collect();
        clause_at(&toks).clause
    }

    #[test]
    fn clause_detection_walks_back_at_the_same_depth() {
        let cases = [
            ("select |", Clause::SelectList),
            ("select a, | from t", Clause::SelectList),
            ("select * from |", Clause::From),
            ("select * from a, |", Clause::From),
            ("select * from a join |", Clause::Join),
            ("select * from a left join b on |", Clause::On),
            ("select * from a where |", Clause::Where),
            ("select * from a where x = 1 and |", Clause::Where),
            (
                "select * from a where x in (select y from b where |)",
                Clause::Where,
            ),
            (
                "select * from a where x in (select | from b)",
                Clause::SelectList,
            ),
            ("select * from a where f(x, |", Clause::Where),
            ("select * from a group by |", Clause::GroupBy),
            ("select * from a order by |", Clause::OrderBy),
            ("select count(*) from a group by b having |", Clause::Having),
            ("update a set |", Clause::Set),
            ("insert into a (|", Clause::InsertCols),
            ("insert into s.a (x, |", Clause::InsertCols),
            ("insert into a (x) values (|", Clause::Values),
            ("|", Clause::Unknown),
            ("select * from a limit |", Clause::Unknown),
            ("select * from (select * from b where |) s", Clause::Where),
            ("select * from (select * from b) s where |", Clause::Where),
        ];
        for (sql, want) in cases {
            assert_eq!(clause(sql), want, "{sql}");
        }
    }

    #[test]
    fn alias_dot_lists_that_tables_columns() {
        let s = run("select o.| from orders o join customers c on o.customer_id = c.id");
        assert_eq!(
            labels(&s),
            ["id", "customer_id", "status", "total", "paid", "created_at"]
        );
    }

    #[test]
    fn on_ranks_foreign_key_condition_first() {
        let s = run_with(
            "select * from orders o join customers c on |",
            false,
            &[],
            KEYWORDS,
        )
        .expect("auto popup after ON");
        assert_eq!(s.items[0].label, "o.customer_id = c.id");
        assert_eq!(s.items[0].kind, Kind::JoinCond);
    }

    #[test]
    fn on_falls_back_to_name_match_without_a_foreign_key() {
        let mut tables = fixture();
        tables[1].constraints.clear(); // orders loses its FK
        let enums = enums();
        let text = "select * from customers c join orders o on ";
        let cat = Catalog {
            tables: &tables,
            enums: &enums,
            keywords: KEYWORDS,
            flavor: Flavor::Postgres,
            values: &values,
            recent: &[],
        };
        let s = suggest(text, text.len(), &cat, false).expect("items");
        assert_eq!(s.items[0].label, "o.customer_id = c.id");
        assert_eq!(s.items[0].detail, "by name");
    }

    #[test]
    fn join_slot_offers_whole_join_clauses_from_foreign_keys() {
        let s = run("select * from orders o join |");
        assert_eq!(s.items[0].kind, Kind::Join);
        let l = labels(&s);
        assert!(l.contains(&"customers c on o.customer_id = c.id"), "{l:?}");
        assert!(l.contains(&"order_items oi on oi.order_id = o.id"), "{l:?}");
        assert!(l.contains(&"products"));
    }

    #[test]
    fn operators_follow_a_column() {
        let s = run("select * from orders where total |");
        assert_eq!(s.items[0].kind, Kind::Operator);
        let l = labels(&s);
        assert!(l.contains(&">="), "{l:?}");
        assert!(
            !l.iter().any(|x| x.starts_with("like")),
            "numeric has no like"
        );
        let s = run("select * from customers where name i|");
        let l = labels(&s);
        assert!(
            l.contains(&"in (…)") && l.contains(&"is null") && l.contains(&"ilike '…%'"),
            "{l:?}"
        );
    }

    #[test]
    fn enum_values_follow_an_operator_without_forcing() {
        let s = run_with(
            "select * from orders where status = |",
            false,
            &[],
            KEYWORDS,
        )
        .expect("auto popup after =");
        assert_eq!(labels(&s), ["'new'", "'paid'", "'shipped'"]);
        assert_eq!(s.hint.as_deref(), Some("status  order_status"));
    }

    #[test]
    fn values_are_quoted_per_type() {
        assert_eq!(
            labels(&run("select * from orders o where o.paid = |")),
            ["true", "false"]
        );
        assert_eq!(
            labels(&run("select * from orders where total > |")),
            ["12.50", "8"]
        );
        assert_eq!(
            labels(&run("select * from customers where name like |")),
            ["'Ann'", "'O''Neil'"]
        );
        assert_eq!(
            labels(&run("select * from orders where status in ('new', |")),
            ["'new'", "'paid'", "'shipped'"]
        );
    }

    #[test]
    fn cte_columns_are_in_scope() {
        let s =
            run("with recent as (select id, total as amount from orders) select r.| from recent r");
        assert_eq!(labels(&s), ["id", "amount"]);
        let s = run("with c (a, b) as (select 1, 2) select | from c");
        assert!(labels(&s).starts_with(&["a", "b"]));
    }

    #[test]
    fn subquery_in_from_exposes_its_outputs() {
        let s = run("select s.| from (select customer_id, count(*) n from orders group by 1) s");
        assert_eq!(labels(&s), ["customer_id", "n"]);
        let s = run("select s.| from (select * from products) s");
        assert_eq!(labels(&s), ["id", "name", "price"]);
    }

    #[test]
    fn inner_block_columns_rank_above_outer_ones() {
        let s = run(
            "select * from customers c where exists (select 1 from orders o where o.customer_id = c.id and |)",
        );
        let first_outer = s
            .items
            .iter()
            .position(|i| i.label.starts_with("c."))
            .expect("outer");
        let first_inner = s
            .items
            .iter()
            .position(|i| i.label == "status")
            .expect("inner");
        assert!(first_inner < first_outer);
    }

    #[test]
    fn ambiguous_columns_are_inserted_qualified() {
        let s = run("select | from orders o join customers c on o.customer_id = c.id");
        let l = labels(&s);
        assert!(l.contains(&"o.id") && l.contains(&"c.id"), "{l:?}");
        assert!(l.contains(&"status"));
    }

    #[test]
    fn set_offers_col_equals_then_values() {
        let s = run("update orders set |");
        assert_eq!(s.items[0].insert, "id = ");
        assert!(s.items.iter().all(|i| i.kind == Kind::Column));
        let s = run("update orders set status = |");
        assert_eq!(labels(&s), ["'new'", "'paid'", "'shipped'"]);
    }

    #[test]
    fn insert_columns_skip_listed_ones() {
        let s = run("insert into orders (id, |");
        let l = labels(&s);
        assert!(!l.contains(&"id"));
        assert_eq!(l[0], "customer_id");
        let s = run("insert into products (|");
        assert_eq!(s.items[0].label, "id, name, price");
    }

    #[test]
    fn values_hint_names_the_column_at_the_caret() {
        let s = run_with(
            "insert into orders (id, status) values (1, |",
            false,
            &[],
            KEYWORDS,
        )
        .expect("auto popup in values");
        assert_eq!(s.hint.as_deref(), Some("2. status  order_status"));
        let l = labels(&s);
        assert_eq!(&l[..3], ["'new'", "'paid'", "'shipped'"]);
        assert!(l.contains(&"default"));
        let s = run("insert into products values (1, |");
        assert_eq!(s.hint.as_deref(), Some("2. name  text"));
    }

    #[test]
    fn fuzzy_ranks_prefix_then_boundary_then_subsequence() {
        assert!(fuzzy("ord", "orders") > fuzzy("ord", "order_items"));
        assert!(fuzzy("it", "order_items") > fuzzy("it", "edits"));
        assert!(fuzzy("oi", "order_items").is_some());
        assert!(fuzzy("xq", "orders").is_none());
        let s = run("select * from ordit|");
        assert_eq!(s.items[0].label, "order_items");
    }

    #[test]
    fn recent_labels_get_a_bonus() {
        let recent = vec!["products".to_owned()];
        let s = run_with("select * from |", true, &recent, KEYWORDS).expect("items");
        let first_table = s
            .items
            .iter()
            .find(|i| i.kind == Kind::Table)
            .expect("table");
        assert_eq!(first_table.label, "products");
    }

    #[test]
    fn dialect_keywords_are_offered() {
        let s = run_with(
            "select * from t where x = 1 straight|",
            true,
            &[],
            &["straight_join"],
        )
        .expect("items");
        assert_eq!(s.items[0].label, "straight_join");
    }

    #[test]
    fn non_public_tables_are_inserted_with_their_schema() {
        let s = run("select * from men|");
        assert_eq!(s.items[0].insert, "cafe.menu");
        let s = run("select * from cafe.|");
        assert_eq!(labels(&s), ["menu"]);
    }

    #[test]
    fn postfix_templates_at_statement_start() {
        let s = run("orders.sel|");
        assert_eq!(s.items[0].kind, Kind::Postfix);
        assert_eq!(s.items[0].insert, "select * from orders$0");
        assert_eq!(s.items[0].start, 0);
        let s = run("orders.cnt|");
        assert_eq!(s.items[0].insert, "select count(*) from orders$0");
        let s = run("orders.join|");
        let l: Vec<&str> = s.items.iter().map(|i| i.detail.as_str()).collect();
        assert!(
            l.contains(&"select * from orders o join customers c on o.customer_id = c.id"),
            "{l:?}"
        );
    }

    #[test]
    fn x6_table_postfixes_count_ins_desc() {
        let s = run("orders.count|");
        assert_eq!(s.items[0].insert, "select count(*) from orders$0");
        let s = run("orders.ins|");
        assert_eq!(s.items[0].label, "ins");
        assert_eq!(
            s.items[0].insert,
            "insert into orders (id, customer_id, status, total, paid, created_at) values \
             (${1:id}, ${2:customer_id}, ${3:status}, ${4:total}, ${5:paid}, ${6:created_at})$0"
        );
        let e = crate::complete::expand_placeholders(&s.items[0].insert);
        assert_eq!(e.stops.len(), 7);
        let s = run("orders.desc|");
        assert_eq!(s.items[0].label, "desc");
        assert!(s.items[0].insert.contains("information_schema.columns"));
        assert!(s.items[0].insert.contains("table_name = 'orders'"));
        assert_eq!(s.items[0].start, 0);
    }

    #[test]
    fn x6_column_postfixes_keep_the_qualifier() {
        let s = run("select * from orders where status.in|");
        let it = s.items.iter().find(|i| i.label == "in").expect("in");
        assert_eq!(it.insert, "status in (${1})$0");
        assert_eq!(it.start, "select * from orders where ".len());
        let s = run("select * from orders o where o.status.nu|");
        let it = s.items.iter().find(|i| i.label == "null").expect("null");
        assert_eq!(it.insert, "o.status is null$0");
        assert_eq!(it.start, "select * from orders o where ".len());
        let s = run("select * from customers c where c.name.like|");
        let it = s.items.iter().find(|i| i.label == "like").expect("like");
        let e = crate::complete::expand_placeholders(&it.insert);
        assert_eq!(e.text, "c.name like '%%'");
        assert_eq!(e.stops[0], vec![14..14]);
        // An alias is not a column: `o.` still lists columns, no postfix.
        let s = run("select * from orders o where o.|");
        assert!(s.items.iter().all(|i| i.kind == Kind::Column));
    }

    #[test]
    fn nothing_inside_comments_or_strings() {
        assert!(run_with("select 1 -- fro|", true, &[], KEYWORDS).is_none());
        assert!(run_with("select 'fro|'", true, &[], KEYWORDS).is_none());
    }

    #[test]
    fn only_the_statement_at_the_caret_counts() {
        let s = run("select * from customers c; select c.| from orders c");
        assert_eq!(labels(&s)[1], "customer_id");
    }

    #[test]
    fn empty_word_does_not_pop_up_by_itself_everywhere() {
        assert!(run_with("select |", false, &[], KEYWORDS).is_none());
        assert!(run_with("select * from |", false, &[], KEYWORDS).is_some());
        assert!(run_with("select s|", false, &[], KEYWORDS).is_some());
    }

    #[test]
    fn where_fragment_maps_offsets_back() {
        let tables = fixture();
        let enums = enums();
        let cat = Catalog {
            tables: &tables,
            enums: &enums,
            keywords: KEYWORDS,
            flavor: Flavor::Postgres,
            values: &values,
            recent: &[],
        };
        let s = suggest_where("public", "orders", "status = ", 9, &cat, false).expect("values");
        assert_eq!(s.items[0].label, "'new'");
        assert_eq!(s.items[0].start, 9);
        let s = suggest_where("public", "orders", "paid = true and cu", 18, &cat, false)
            .expect("columns");
        assert_eq!(s.items[0].label, "customer_id");
        assert_eq!(s.items[0].start, 16);
        // Upper-case names are quoted in the wrapper and still resolve.
        let mut t2 = fixture();
        t2[1].name = "Orders".into();
        let cat2 = Catalog { tables: &t2, ..cat };
        let s = suggest_where("public", "Orders", "tot", 3, &cat2, false).expect("columns");
        assert_eq!(s.items[0].label, "total");
    }

    #[test]
    fn filter_cell_suggests_the_value_part() {
        let vals: Vec<(String, String)> = ["paid", "shipped", "new"]
            .iter()
            .map(|v| ((*v).to_owned(), String::new()))
            .collect();
        assert_eq!(cell_value_start(">= 10"), 3);
        assert_eq!(cell_value_start("new, pa"), 5);
        assert_eq!(cell_value_start("1..9"), 3);
        let s = suggest_cell("pa", &vals, false).expect("items");
        assert_eq!(s.items[0].label, "paid");
        assert_eq!(s.items[0].start, 0);
        let s = suggest_cell("new,sh", &vals, false).expect("items");
        assert_eq!(
            (s.items[0].label.as_str(), s.items[0].start),
            ("shipped", 4)
        );
        assert!(suggest_cell("", &vals, false).is_none());
        assert_eq!(
            suggest_cell("=", &vals, true).expect("forced").items.len(),
            3
        );
    }

    /// `cargo test --release -p dbreak suggest_bench -- --ignored --nocapture`
    #[test]
    #[ignore = "benchmark"]
    fn suggest_bench_500_tables_by_30_columns() {
        let mut tables = Vec::new();
        for t in 0..500 {
            let cols: Vec<(String, String)> = (0..30)
                .map(|c| (format!("col_{t}_{c}"), "int4".to_owned()))
                .collect();
            let refs: Vec<(&str, &str)> =
                cols.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
            let mut ti = table("public", &format!("table_{t}"), &refs);
            if t > 0 {
                fk(
                    &mut ti,
                    &["col_0_0"],
                    &format!("table_{}", t - 1),
                    &["col_0_0"],
                );
            }
            tables.push(ti);
        }
        let enums = HashMap::new();
        let cat = Catalog {
            tables: &tables,
            enums: &enums,
            keywords: KEYWORDS,
            flavor: Flavor::Postgres,
            values: &|_, _, _| Vec::new(),
            recent: &[],
        };
        let cases = [
            "select c",
            "select * from tab",
            "select * from table_10 a join table_11 b on ",
            "select * from table_10 a join ",
            "select a.col from table_7 a where a.col_7_1 = 1 and co",
        ];
        for sql in cases {
            let t0 = std::time::Instant::now();
            let n = 20;
            for _ in 0..n {
                std::hint::black_box(suggest(sql, sql.len(), &cat, true));
            }
            let per = t0.elapsed() / n;
            eprintln!("{per:?}  {sql}");
            assert!(per < std::time::Duration::from_millis(5), "{sql}: {per:?}");
        }
    }
}
