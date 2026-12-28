//! X4: design document → DBML. [`print`] writes a whole file in the
//! canonical layout; [`patch`] is the span-patching printer: given the text
//! a design was parsed from (and its [`SourceMap`]), it rewrites only the
//! statements — or, inside a table, the column lines / blocks — whose
//! canonical rendering changed between `old` and `new`, and appends what is
//! new. Everything else (comments, blank lines, order, the user's own
//! spelling) stays byte-identical.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use super::ast::Span;
use super::lexer::{expr, ident, quote, quote_name};
use super::map::{RefAt, SourceMap, TableLoc, default_fk_name, names, nm_pair};
use crate::erd::design::{DColumn, DEnum, DFk, DGroup, DNote, DTable, Design, FkAction, PType};
use crate::model::Engine;

const IND: &str = "  ";

/// `name` or `schema.name` (the design's own schema is left out).
fn qual(d: &Design, schema: &str, name: &str) -> String {
    if schema == d.schema {
        ident(name)
    } else {
        format!("{}.{}", ident(schema), ident(name))
    }
}

fn table_name(d: &Design, t: &DTable) -> String {
    qual(d, &t.schema, &t.name)
}

fn engine_name(e: Engine) -> &'static str {
    match e {
        Engine::Postgres => "PostgreSQL",
        Engine::Mysql => "MySQL",
        Engine::Sqlite => "SQLite",
        Engine::Duckdb => "DuckDB",
    }
}

/// An SQL default as a DBML value.
fn default_value(v: &str) -> String {
    let t = v.trim();
    let lower = t.to_ascii_lowercase();
    if matches!(lower.as_str(), "true" | "false" | "null") {
        return lower;
    }
    if t.parse::<f64>().is_ok() {
        return t.to_owned();
    }
    if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') {
        let inner = &t[1..t.len() - 1];
        // One string literal (doubled quotes inside), nothing after it.
        if !inner.replace("''", "").contains('\'') {
            return quote(&inner.replace("''", "'"));
        }
    }
    expr(t)
}

/// The column type as DBML text (`"double precision"` quoted).
fn type_text(engine: Engine, c: &DColumn) -> String {
    let t = if c.raw.trim().is_empty() && c.ty == PType::Custom {
        "text".to_owned()
    } else {
        c.type_sql(engine)
    };
    let mut depth = 0i32;
    let spaced = t.chars().any(|ch| {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        depth == 0 && ch.is_whitespace()
    });
    if spaced || t.is_empty() {
        quote_name(&t)
    } else {
        t
    }
}

/// Can this FK be written as `[ref: > t.c]` on its column?
pub fn inline_ok(t: &DTable, f: &DFk) -> bool {
    f.columns.len() == 1
        && f.on_delete == FkAction::NoAction
        && f.on_update == FkAction::NoAction
        && (f.name.is_empty() || f.name == default_fk_name(&t.name, &names(t, &f.columns)))
}

fn rel_op(t: &DTable, f: &DFk) -> &'static str {
    if Design::fk_unique(t, f) { "-" } else { ">" }
}

fn col_target(d: &Design, t: &DTable, cols: &[u32]) -> String {
    let n = names(t, cols);
    let tn = table_name(d, t);
    if n.len() == 1 {
        format!("{tn}.{}", ident(&n[0]))
    } else {
        format!(
            "{tn}.({})",
            n.iter().map(|x| ident(x)).collect::<Vec<_>>().join(", ")
        )
    }
}

/// `name type [settings]` with the FKs `inline` written as `ref:`.
pub fn column_line(d: &Design, t: &DTable, c: &DColumn, inline: &[&DFk]) -> String {
    let mut s: Vec<String> = Vec::new();
    // A composite key is written in `indexes { (a, b) [pk] }`.
    if c.pk && t.columns.iter().filter(|x| x.pk).count() == 1 {
        s.push("pk".into());
    }
    let nextval = c
        .default
        .as_deref()
        .is_some_and(|x| x.starts_with("nextval("));
    if c.auto || nextval || (c.ty.auto() && c.raw.is_empty() && d.engine != Engine::Postgres) {
        s.push("increment".into());
    }
    if !c.pk && !c.nullable {
        s.push("not null".into());
    }
    if c.unique {
        s.push("unique".into());
    }
    if let Some(v) = c.default.as_deref().filter(|_| !nextval) {
        s.push(format!("default: {}", default_value(v)));
    }
    if let Some(n) = &c.comment {
        s.push(format!("note: {}", quote(n)));
    }
    for f in inline {
        if let Some(rt) = d.table(f.ref_table) {
            s.push(format!(
                "ref: {} {}",
                rel_op(t, f),
                col_target(d, rt, &f.ref_columns)
            ));
        }
    }
    let mut line = format!("{} {}", ident(&c.name), type_text(d.engine, c));
    if !s.is_empty() {
        let _ = write!(line, " [{}]", s.join(", "));
    }
    line
}

/// `Table name [settings] {`
pub fn header(d: &Design, t: &DTable, note_in_header: bool) -> String {
    let mut s = Vec::new();
    if let Some(c) = &t.color {
        s.push(format!("headercolor: {c}"));
    }
    if note_in_header && let Some(n) = &t.comment {
        s.push(format!("note: {}", quote(n)));
    }
    let set = if s.is_empty() {
        String::new()
    } else {
        format!(" [{}]", s.join(", "))
    };
    format!("Table {}{set} {{", table_name(d, t))
}

/// `indexes { … }` (indented by `ind`), `None` when there is nothing.
pub fn indexes_block(t: &DTable, ind: &str) -> Option<String> {
    let pk: Vec<u32> = t.columns.iter().filter(|c| c.pk).map(|c| c.id).collect();
    let mut lines = Vec::new();
    if pk.len() > 1 {
        lines.push(format!("({}) [pk]", list(&names(t, &pk))));
    }
    for i in t.indexes.iter().filter(|i| !i.columns.is_empty()) {
        let n = names(t, &i.columns);
        let cols = if n.len() == 1 {
            ident(&n[0])
        } else {
            format!("({})", list(&n))
        };
        let mut s = Vec::new();
        if i.unique {
            s.push("unique".to_owned());
        }
        s.push(format!("name: {}", quote(&i.name)));
        lines.push(format!("{cols} [{}]", s.join(", ")));
    }
    (!lines.is_empty()).then(|| {
        let mut out = "indexes {\n".to_owned();
        for l in lines {
            let _ = writeln!(out, "{ind}{IND}{l}");
        }
        out.push_str(ind);
        out.push('}');
        out
    })
}

fn list(n: &[String]) -> String {
    n.iter().map(|x| ident(x)).collect::<Vec<_>>().join(", ")
}

pub fn checks_block(t: &DTable, ind: &str) -> Option<String> {
    (!t.checks.is_empty()).then(|| {
        let mut out = "checks {\n".to_owned();
        for c in &t.checks {
            let name = c
                .name
                .as_ref()
                .map(|n| format!(" [name: {}]", quote(n)))
                .unwrap_or_default();
            let _ = writeln!(out, "{ind}{IND}{}{name}", expr(&c.expr));
        }
        out.push_str(ind);
        out.push('}');
        out
    })
}

fn note_line(t: &DTable) -> Option<String> {
    t.comment
        .as_ref()
        .filter(|c| !c.trim().is_empty())
        .map(|c| format!("Note: {}", quote(c)))
}

/// A whole table; `inline(f)` says which FKs go on their column.
pub fn table_block(d: &Design, t: &DTable, inline: &dyn Fn(&DFk) -> bool) -> String {
    let mut out = header(d, t, false);
    out.push('\n');
    for c in &t.columns {
        let fks: Vec<&DFk> = t
            .fks
            .iter()
            .filter(|f| f.columns == [c.id] && inline(f))
            .collect();
        let _ = writeln!(out, "{IND}{}", column_line(d, t, c, &fks));
    }
    for b in [indexes_block(t, IND), checks_block(t, IND), note_line(t)]
        .into_iter()
        .flatten()
    {
        let _ = writeln!(out, "{IND}{b}");
    }
    out.push('}');
    out
}

/// `Ref name: child.col > parent.col [delete: …]` (or parent first).
pub fn ref_line(d: &Design, t: &DTable, f: &DFk, flipped: bool) -> String {
    let Some(rt) = d.table(f.ref_table) else {
        return String::new();
    };
    let child = col_target(d, t, &f.columns);
    let parent = col_target(d, rt, &f.ref_columns);
    let op = rel_op(t, f);
    let body = if flipped {
        format!("{parent} {} {child}", if op == ">" { "<" } else { op })
    } else {
        format!("{child} {op} {parent}")
    };
    let name = if f.name.is_empty() || f.name == default_fk_name(&t.name, &names(t, &f.columns)) {
        String::new()
    } else {
        format!(" {}", ident(&f.name))
    };
    let mut s = Vec::new();
    if f.on_delete != FkAction::NoAction {
        s.push(format!("delete: {}", f.on_delete.sql()));
    }
    if f.on_update != FkAction::NoAction {
        s.push(format!("update: {}", f.on_update.sql()));
    }
    let set = if s.is_empty() {
        String::new()
    } else {
        format!(" [{}]", s.join(", "))
    };
    format!("Ref{name}: {body}{set}")
}

/// A junction table as `Ref: a.x <> b.y`.
pub fn junction_line(d: &Design, t: &DTable) -> Option<String> {
    let (a, b) = nm_pair(t)?;
    let (ta, tb) = (d.table(a.ref_table)?, d.table(b.ref_table)?);
    Some(format!(
        "Ref: {} <> {}",
        col_target(d, ta, &a.ref_columns),
        col_target(d, tb, &b.ref_columns)
    ))
}

pub fn enum_block(d: &Design, e: &DEnum) -> String {
    let mut out = format!("Enum {} {{\n", qual(d, &e.schema, &e.name));
    for v in &e.values {
        let note = v
            .note
            .as_ref()
            .map(|n| format!(" [note: {}]", quote(n)))
            .unwrap_or_default();
        let _ = writeln!(out, "{IND}{}{note}", ident(&v.name));
    }
    out.push('}');
    out
}

pub fn group_block(d: &Design, g: &DGroup) -> String {
    let set = g
        .color
        .as_ref()
        .map(|c| format!(" [color: {c}]"))
        .unwrap_or_default();
    let mut out = format!("TableGroup {}{set} {{\n", ident(&g.name));
    for id in &g.tables {
        if let Some(t) = d.table(*id) {
            let _ = writeln!(out, "{IND}{}", table_name(d, t));
        }
    }
    if let Some(n) = &g.note {
        let _ = writeln!(out, "{IND}Note: {}", quote(n));
    }
    out.push('}');
    out
}

pub fn note_block(n: &DNote) -> String {
    let set = n
        .color
        .as_ref()
        .map(|c| format!(" [color: {c}]"))
        .unwrap_or_default();
    format!(
        "Note {}{set} {{\n{IND}{}\n}}",
        ident(&n.name),
        quote(&n.text)
    )
}

/// The whole design as a DBML file (canonical layout).
pub fn print(d: &Design) -> String {
    let mut parts: Vec<String> = vec![format!(
        "Project {} {{\n{IND}database_type: '{}'\n}}",
        ident(&d.name),
        engine_name(d.engine)
    )];
    parts.extend(d.enums.iter().map(|e| enum_block(d, e)));
    let mut refs = Vec::new();
    for t in &d.tables {
        if let Some(j) = junction_line(d, t) {
            refs.push(j);
            continue;
        }
        parts.push(table_block(d, t, &|f| inline_ok(t, f)));
        for f in t.fks.iter().filter(|f| !inline_ok(t, f)) {
            refs.push(ref_line(d, t, f, false));
        }
    }
    if !refs.is_empty() {
        parts.push(refs.join("\n"));
    }
    parts.extend(d.groups.iter().map(|g| group_block(d, g)));
    parts.extend(d.notes.iter().map(note_block));
    let mut out = parts.join("\n\n");
    out.push('\n');
    out
}

// ------------------------------------------------------------- patching

/// One text edit (replace `range`; empty range = insert).
struct Edit {
    range: Span,
    text: String,
}

/// The span widened to whole lines when only blanks surround it (for
/// deleting a statement / column line).
fn line_range(src: &str, s: &Span) -> Span {
    let start = src[..s.start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let start = if src[start..s.start].trim().is_empty() {
        start
    } else {
        s.start
    };
    let rest = &src[s.end..];
    let eol = rest.find('\n').map(|i| s.end + i + 1).unwrap_or(src.len());
    let tail = src[s.end..eol].trim();
    let end = if tail.is_empty() || tail.starts_with("//") {
        eol
    } else {
        s.end
    };
    start..end
}

/// Is part of the table written on one line (`Table a { id int }`, two
/// columns in a row)? Lines cannot be patched there.
fn compact(src: &str, loc: &TableLoc) -> bool {
    let mut parts: Vec<&Span> = loc.columns.iter().map(|(_, s)| s).collect();
    parts.extend([&loc.indexes, &loc.checks, &loc.note].into_iter().flatten());
    parts.sort_by_key(|s| s.start);
    let mut at = loc.header.end;
    for s in parts.into_iter().chain([&loc.close]) {
        if !src.get(at..s.start).is_some_and(|t| t.contains('\n')) {
            return true;
        }
        at = s.end;
    }
    false
}

/// Indentation of the line holding `at`.
fn indent_at(src: &str, at: usize) -> String {
    let start = src[..at].rfind('\n').map(|i| i + 1).unwrap_or(0);
    src[start..]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

/// End of the line holding `at` (before its newline).
fn eol(src: &str, at: usize) -> usize {
    src[at..].find('\n').map(|i| at + i).unwrap_or(src.len())
}

/// FKs written inline on column `c` per the map, still writable inline.
fn inline_on<'a>(map: &SourceMap, t: &'a DTable, c: &DColumn) -> Vec<&'a DFk> {
    t.fks
        .iter()
        .filter(|f| {
            f.columns == [c.id]
                && inline_ok(t, f)
                && map
                    .fk(f.id)
                    .is_some_and(|r| matches!(r.at, RefAt::Inline { column, .. } if column == c.id))
        })
        .collect()
}

/// Rewrite `src` (parsed into `old`, located by `map`) so it describes
/// `new`, touching only what changed.
pub fn patch(src: &str, map: &SourceMap, old: &Design, new: &Design) -> String {
    let mut edits: Vec<Edit> = Vec::new();
    let mut appends: Vec<String> = Vec::new();
    // FKs that end up written somewhere (else they are appended as `Ref`).
    let mut placed: BTreeSet<u32> = BTreeSet::new();

    // `[ref: <> b.id]` on a column: its span holds the setting only, and
    // `column_line` does not write it. When it or its column changes, the
    // column is written without it and the relation as a `Ref` line.
    let line_of = |d: &Design, id: u32| d.table(id).and_then(|t| junction_line(d, t));
    let mut inline_junctions: Vec<(u32, u32)> = Vec::new();
    let mut moved: BTreeSet<u32> = BTreeSet::new();
    let mut new_refs = Vec::new();
    for (id, span) in &map.junctions {
        let on = map
            .tables
            .iter()
            .flat_map(|l| &l.columns)
            .find(|(_, s)| s.start <= span.start && span.end <= s.end);
        if let Some((cid, _)) = on {
            inline_junctions.push((*id, *cid));
            if line_of(old, *id) != line_of(new, *id) {
                moved.insert(*cid);
            }
        }
    }

    // ---- tables
    for loc in &map.tables {
        let Some(ot) = old.table(loc.id) else {
            continue;
        };
        let Some(nt) = new.table(loc.id) else {
            edits.push(Edit {
                range: line_range(src, &loc.span),
                text: String::new(),
            });
            continue;
        };
        if compact(src, loc) {
            let write = |d: &Design, t: &DTable| {
                let on = |f: &DFk| {
                    t.columns
                        .iter()
                        .any(|c| inline_on(map, t, c).iter().any(|x| x.id == f.id))
                };
                table_block(d, t, &on)
            };
            let text = write(new, nt);
            if write(old, ot) != text || loc.columns.iter().any(|(c, _)| moved.contains(c)) {
                moved.extend(loc.columns.iter().map(|(c, _)| *c));
                edits.push(Edit {
                    range: loc.span.clone(),
                    text,
                });
            }
            for c in &nt.columns {
                placed.extend(inline_on(map, nt, c).iter().map(|f| f.id));
            }
            continue;
        }
        if header(old, ot, loc.note_in_header) != header(new, nt, loc.note_in_header) {
            edits.push(Edit {
                range: loc.header.clone(),
                text: header(new, nt, loc.note_in_header),
            });
        }
        let ind = loc
            .columns
            .first()
            .map(|(_, s)| indent_at(src, s.start))
            .unwrap_or_else(|| IND.to_owned());
        // Columns written in the table.
        // New columns go after the last written column that stays.
        let mut last_line_end = eol(src, loc.header.end);
        for (cid, span) in &loc.columns {
            if nt.col(*cid).is_some() {
                last_line_end = eol(src, span.end);
            }
            let oc = ot.col(*cid);
            match (oc, nt.col(*cid)) {
                (Some(oc), Some(nc)) => {
                    let a = column_line(old, ot, oc, &inline_on(map, ot, oc));
                    let b = column_line(new, nt, nc, &inline_on(map, nt, nc));
                    if a != b || moved.contains(cid) {
                        moved.insert(*cid);
                        edits.push(Edit {
                            range: span.clone(),
                            text: b,
                        });
                    }
                }
                (_, None) => edits.push(Edit {
                    range: line_range(src, span),
                    text: String::new(),
                }),
                (None, Some(_)) => {}
            }
        }
        for f in &nt.fks {
            if let [c] = f.columns.as_slice()
                && let Some(col) = nt.col(*c)
                && loc.columns.iter().any(|(id, _)| id == c)
                && inline_on(map, nt, col).iter().any(|x| x.id == f.id)
            {
                placed.insert(f.id);
            }
        }
        // New columns (and changed columns that came from a TablePartial:
        // a local definition overrides the partial's).
        let written: BTreeSet<u32> = loc.columns.iter().map(|(c, _)| *c).collect();
        let mut add = String::new();
        for c in &nt.columns {
            if written.contains(&c.id) {
                continue;
            }
            let changed = ot
                .col(c.id)
                .is_none_or(|oc| column_line(old, ot, oc, &[]) != column_line(new, nt, c, &[]));
            if changed {
                let _ = write!(add, "\n{ind}{}", column_line(new, nt, c, &[]));
            }
        }
        if !add.is_empty() {
            edits.push(Edit {
                range: last_line_end..last_line_end,
                text: add,
            });
        }
        // Blocks: indexes, checks, note.
        let close_ind = indent_at(src, loc.close.start);
        let blocks: [(Option<String>, Option<String>, &Option<Span>); 2] = [
            (
                indexes_block(ot, &ind),
                indexes_block(nt, &ind),
                &loc.indexes,
            ),
            (checks_block(ot, &ind), checks_block(nt, &ind), &loc.checks),
        ];
        let note_old = (!loc.note_in_header).then(|| note_line(ot)).flatten();
        let note_new = (!loc.note_in_header).then(|| note_line(nt)).flatten();
        for (a, b, at) in blocks.into_iter().chain([(note_old, note_new, &loc.note)]) {
            if a == b {
                continue;
            }
            match (at, b) {
                (Some(s), Some(b)) => edits.push(Edit {
                    range: s.clone(),
                    text: b,
                }),
                (Some(s), None) => edits.push(Edit {
                    range: line_range(src, s),
                    text: String::new(),
                }),
                (None, Some(b)) => {
                    let at = src[..loc.close.start]
                        .rfind('\n')
                        .map(|i| i + 1)
                        .filter(|i| src[*i..loc.close.start].trim().is_empty())
                        .unwrap_or(loc.close.start);
                    let pre = if at == loc.close.start { "\n" } else { "" };
                    edits.push(Edit {
                        range: at..at,
                        text: format!(
                            "{pre}{ind}{b}\n{}",
                            if at == loc.close.start {
                                close_ind.as_str()
                            } else {
                                ""
                            }
                        ),
                    });
                }
                (None, None) => {}
            }
        }
    }
    // ---- junctions written as `<>`
    for (id, span) in &map.junctions {
        let a = old.table(*id).and_then(|t| junction_line(old, t));
        let b = new.table(*id).and_then(|t| junction_line(new, t));
        if let Some(t) = new.table(*id) {
            placed.extend(t.fks.iter().map(|f| f.id));
        }
        if let Some((_, cid)) = inline_junctions.iter().find(|(j, _)| j == id) {
            // The owner table may be gone with the column.
            let gone = map
                .tables
                .iter()
                .any(|l| l.columns.iter().any(|(c, _)| c == cid) && new.table(l.id).is_none());
            if moved.contains(cid) || gone {
                match (b, new.table(*id)) {
                    (Some(b), _) => new_refs.push(b),
                    (None, Some(t)) => {
                        appends.push(table_block(new, t, &|f| inline_ok(t, f)));
                        placed.extend(t.fks.iter().filter(|f| inline_ok(t, f)).map(|f| f.id));
                    }
                    (None, None) => {}
                }
            }
            continue;
        }
        match (a, b) {
            (a, Some(b)) if a.as_deref() != Some(b.as_str()) => edits.push(Edit {
                range: span.clone(),
                text: b,
            }),
            (_, None) => {
                edits.push(Edit {
                    range: line_range(src, span),
                    text: String::new(),
                });
                // No longer a pure junction: write it out as a table.
                if let Some(t) = new.table(*id) {
                    appends.push(table_block(new, t, &|f| inline_ok(t, f)));
                    placed.extend(t.fks.iter().filter(|f| inline_ok(t, f)).map(|f| f.id));
                }
            }
            _ => {}
        }
    }
    // ---- standalone refs
    for r in &map.refs {
        let RefAt::Standalone { span, flipped } = &r.at else {
            continue;
        };
        let of = old.fk(r.table, r.fk);
        let owner = new.fk_owner(r.fk);
        let nf = owner.and_then(|t| new.fk(t, r.fk).map(|f| (t, f)));
        match nf {
            None => edits.push(Edit {
                range: line_range(src, span),
                text: String::new(),
            }),
            Some((t, f)) => {
                placed.insert(f.id);
                let (Some(nt), Some(ot)) = (new.table(t), old.table(r.table)) else {
                    continue;
                };
                let a = of.map(|of| ref_line(old, ot, of, *flipped));
                let b = ref_line(new, nt, f, *flipped);
                if a.as_deref() != Some(b.as_str()) {
                    edits.push(Edit {
                        range: span.clone(),
                        text: b,
                    });
                }
            }
        }
    }
    // ---- new tables (and their non-inline FKs), then new refs
    let known: BTreeSet<u32> = map
        .tables
        .iter()
        .map(|l| l.id)
        .chain(map.junctions.iter().map(|(id, _)| *id))
        .collect();
    for t in &new.tables {
        if known.contains(&t.id) {
            continue;
        }
        if let Some(j) = junction_line(new, t) {
            new_refs.push(j);
            placed.extend(t.fks.iter().map(|f| f.id));
            continue;
        }
        appends.push(table_block(new, t, &|f| inline_ok(t, f)));
        placed.extend(t.fks.iter().filter(|f| inline_ok(t, f)).map(|f| f.id));
    }
    for t in &new.tables {
        for f in &t.fks {
            if !placed.contains(&f.id) {
                new_refs.push(ref_line(new, t, f, false));
            }
        }
    }
    if !new_refs.is_empty() {
        appends.push(new_refs.join("\n"));
    }
    // ---- enums, groups, notes
    patch_list(
        src,
        &map.enums,
        &mut edits,
        &mut appends,
        new.enums.iter().map(|e| (e.id, enum_block(new, e))),
        |id| {
            old.enums
                .iter()
                .find(|e| e.id == id)
                .map(|e| enum_block(old, e))
        },
    );
    patch_list(
        src,
        &map.groups,
        &mut edits,
        &mut appends,
        new.groups.iter().map(|g| (g.id, group_block(new, g))),
        |id| {
            old.groups
                .iter()
                .find(|g| g.id == id)
                .map(|g| group_block(old, g))
        },
    );
    patch_list(
        src,
        &map.notes,
        &mut edits,
        &mut appends,
        new.notes.iter().map(|n| (n.id, note_block(n))),
        |id| old.notes.iter().find(|n| n.id == id).map(note_block),
    );

    // ---- apply (last first, so earlier ranges stay valid)
    let mut out = src.to_owned();
    // Overlapping edits (a removed table holding changed lines): keep the
    // outer one, which starts first and ends last.
    edits.sort_by_key(|e| (e.range.start, std::cmp::Reverse(e.range.end)));
    let mut kept: Vec<Edit> = Vec::with_capacity(edits.len());
    for e in edits {
        if kept.last().is_none_or(|k| e.range.start >= k.range.end) {
            kept.push(e);
        }
    }
    for e in kept.iter().rev() {
        out.replace_range(e.range.clone(), &e.text);
    }
    if !appends.is_empty() {
        let trimmed = out.trim_end_matches('\n').len();
        out.truncate(trimmed);
        for a in appends {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            out.push_str(&a);
        }
        out.push('\n');
    }
    out
}

/// Enums / groups / notes: replace changed statements, drop removed ones,
/// append new ones.
fn patch_list(
    src: &str,
    locs: &[(u32, Span)],
    edits: &mut Vec<Edit>,
    appends: &mut Vec<String>,
    new: impl Iterator<Item = (u32, String)>,
    old: impl Fn(u32) -> Option<String>,
) {
    let new: Vec<(u32, String)> = new.collect();
    for (id, span) in locs {
        match new.iter().find(|(n, _)| n == id) {
            None => edits.push(Edit {
                range: line_range(src, span),
                text: String::new(),
            }),
            Some((_, text)) => {
                if old(*id).as_deref() != Some(text.as_str()) {
                    edits.push(Edit {
                        range: span.clone(),
                        text: text.clone(),
                    });
                }
            }
        }
    }
    for (id, text) in new {
        if !locs.iter().any(|(l, _)| *l == id) {
            appends.push(text);
        }
    }
}
