//! X5: SQL files and migration folders → a design document, in memory.
//! Pure and tested; never touches a database.
//!
//! A script is cleaned (psql meta-commands and `COPY … FROM stdin` data
//! blocks blanked out, byte offsets kept), split with [`crate::sql::split`]
//! (knows strings, `$$` bodies and comments) and parsed one statement at a
//! time with `sqlparser` for the engine's dialect, so one statement the
//! parser does not know is one warning, never a failed file. `apply` turns
//! each statement into design edits; `layouts` finds migration files in a
//! folder (Flyway, golang-migrate, sqlx, dbmate, diesel, Liquibase, Prisma)
//! and orders them; `timeline` applies them in sequence with a snapshot
//! per step; `export` writes a design back as a new migration.

pub mod apply;
pub mod export;
pub mod layouts;
pub mod timeline;

use dbreak_core::lex::{Flavor, Lexer};
use std::ops::Range;

use sqlparser::dialect::{Dialect, DuckDbDialect, MySqlDialect, PostgreSqlDialect, SQLiteDialect};
use sqlparser::parser::Parser;

use self::apply::{Applier, Outcome};
use super::design::Design;
use super::layout::{LayoutOpts, layout};
use crate::model::Engine;

/// How bad a [`Warning`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    /// Left out on purpose (a view, a DO block, an expression index).
    Warn,
    /// Could not be parsed or applied (ALTER of an unknown table, …).
    Error,
}

/// One statement that was not (fully) applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    /// Index of the statement in its file (0-based).
    pub stmt: usize,
    /// 1-based line of the statement's first word.
    pub line: usize,
    /// Byte range of the statement in the file.
    pub span: Range<usize>,
    pub severity: Severity,
    pub reason: String,
}

impl Warning {
    pub fn label(&self) -> String {
        format!("line {}: {}", self.line, self.reason)
    }
}

/// What one import did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub statements: usize,
    pub applied: usize,
    /// Data and session statements (INSERT, SET, COPY, …): not schema.
    pub data: usize,
    pub warnings: Vec<Warning>,
}

impl Report {
    pub fn errors(&self) -> usize {
        self.warnings
            .iter()
            .filter(|w| w.severity == Severity::Error)
            .count()
    }

    /// `12 applied · 3 data statements ignored · 1 warning`.
    pub fn summary(&self) -> String {
        let mut parts = vec![format!("{} applied", self.applied)];
        if self.data > 0 {
            parts.push(format!(
                "{} data statement{} ignored",
                self.data,
                if self.data == 1 { "" } else { "s" }
            ));
        }
        let e = self.errors();
        let w = self.warnings.len() - e;
        if w > 0 {
            parts.push(format!("{w} warning{}", if w == 1 { "" } else { "s" }));
        }
        if e > 0 {
            parts.push(format!("{e} error{}", if e == 1 { "" } else { "s" }));
        }
        parts.join(" · ")
    }
}

/// The schema unqualified names go to. MySQL has none (its database is the
/// one of the connection): the names stay unqualified.
pub fn default_schema(engine: Engine) -> &'static str {
    match engine {
        Engine::Postgres => "public",
        Engine::Sqlite => "main",
        Engine::Mysql => "",
        Engine::Duckdb => "main",
    }
}

fn dialect(engine: Engine) -> Box<dyn Dialect> {
    match engine {
        Engine::Postgres => Box::new(PostgreSqlDialect {}),
        Engine::Mysql => Box::new(MySqlDialect {}),
        Engine::Sqlite => Box::new(SQLiteDialect {}),
        Engine::Duckdb => Box::new(DuckDbDialect {}),
    }
}

/// Blank out what is not SQL (psql `\` meta-commands, `COPY … FROM stdin`
/// data up to `\.`, MySQL `DELIMITER` lines) with spaces, so byte offsets
/// and line numbers stay those of the file.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_copy = false;
    let mut delimiter = ";";
    for line in text.split_inclusive('\n') {
        let t = line.trim();
        // The mysql client's `DELIMITER $$`: its `END$$` ends a statement.
        if let Some(d) = t.get(..10).filter(|h| h.eq_ignore_ascii_case("delimiter ")) {
            delimiter = t[d.len()..].trim();
        }
        let blank = if in_copy {
            if t == "\\." {
                in_copy = false;
            }
            true
        } else if t.starts_with('\\') || t.to_ascii_lowercase().starts_with("delimiter ") {
            true
        } else {
            let lower = t.to_ascii_lowercase();
            if lower.starts_with("copy ") && lower.ends_with("from stdin;") {
                in_copy = true;
            }
            false
        };
        if blank {
            // One space per byte: Thai data must not move what follows.
            out.extend(line.bytes().map(|b| if b == b'\n' { '\n' } else { ' ' }));
        } else if matches!(delimiter, ";" | "") {
            out.push_str(line);
        } else {
            let end = format!(";{}", " ".repeat(delimiter.len() - 1));
            out.push_str(&line.replace(delimiter, &end));
        }
    }
    out
}

/// 1-based line of byte `at`.
pub fn line_of(text: &str, at: usize) -> usize {
    text.as_bytes()[..at.min(text.len())]
        .iter()
        .filter(|b| **b == b'\n')
        .count()
        + 1
}

/// Where the statement's first word is (skips leading comments).
fn first_word(f: Flavor, text: &str, range: &Range<usize>) -> usize {
    let st = &text[range.clone()];
    let first = Lexer::new(st, f).find(|t| !t.kind.is_comment());
    range.start + first.map_or(st.len(), |t| t.range.start)
}

/// Apply every statement of `text` to `d` (in memory).
pub fn apply_sql(d: &mut Design, engine: Engine, text: &str) -> Report {
    let cleaned = clean(text);
    let dia = dialect(engine);
    let mut rep = Report::default();
    let mut ap = Applier {
        d,
        engine,
        pending: Vec::new(),
        stmt: 0,
    };
    for (k, st) in crate::sql::split(engine.into(), &cleaned)
        .into_iter()
        .enumerate()
    {
        let at = first_word(engine.into(), &cleaned, &st.range);
        let warn = |severity, reason: String| Warning {
            stmt: k,
            line: line_of(&cleaned, at),
            span: st.range.clone(),
            severity,
            reason,
        };
        ap.stmt = k;
        let parsed = match Parser::parse_sql(&*dia, &st.text) {
            Ok(v) => Ok(v),
            Err(e) => match retry_text(&st.text) {
                Some(t) => Parser::parse_sql(&*dia, &t).map_err(|_| e),
                None => Err(e),
            },
        };
        let outcomes: Vec<Outcome> = match parsed {
            Ok(v) if v.is_empty() => continue,
            Ok(v) => v.iter().map(|s| ap.apply(s)).collect(),
            Err(e) => vec![match apply::classify(&st.text) {
                Outcome::Data => Outcome::Data,
                Outcome::Skipped(_) if is_schema_ddl(&st.text) => {
                    Outcome::Failed(format!("could not parse: {}", parse_msg(&e.to_string())))
                }
                Outcome::Skipped(r)
                    if st.text.trim_start().to_ascii_lowercase().starts_with("do") =>
                {
                    Outcome::Skipped(r)
                }
                Outcome::Skipped(r) => {
                    Outcome::Skipped(format!("{r}: {}", parse_msg(&e.to_string())))
                }
                o => o,
            }],
        };
        rep.statements += 1;
        for o in outcomes {
            match o {
                Outcome::Applied => rep.applied += 1,
                Outcome::Data => rep.data += 1,
                Outcome::Skipped(r) => rep.warnings.push(warn(Severity::Warn, r)),
                Outcome::Failed(r) => rep.warnings.push(warn(Severity::Error, r)),
            }
        }
    }
    ap.resolve_pending();
    for p in std::mem::take(&mut ap.pending) {
        let owner =
            ap.d.table(p.owner)
                .map(|t| t.name.clone())
                .unwrap_or_default();
        rep.warnings.push(Warning {
            stmt: p.stmt,
            line: 0,
            span: 0..0,
            severity: Severity::Error,
            reason: format!(
                "foreign key on {owner} refers to unknown table {}",
                p.spec.ref_table
            ),
        });
    }
    // Line numbers of unresolved FKs: the statement that declared them.
    let splits = crate::sql::split(engine.into(), &cleaned);
    for w in rep.warnings.iter_mut().filter(|w| w.line == 0) {
        if let Some(s) = splits.get(w.stmt) {
            w.span = s.range.clone();
            w.line = line_of(&cleaned, first_word(engine.into(), &cleaned, &s.range));
        }
    }
    d_finish(d);
    rep
}

/// After an import step: the design owns what it describes (origins =
/// names, every table tracked), and the default schema follows the
/// tables when they all live in one.
fn d_finish(d: &mut Design) {
    let schemas: std::collections::BTreeSet<&str> =
        d.tables.iter().map(|t| t.schema.as_str()).collect();
    if schemas.len() == 1
        && let Some(s) = schemas.into_iter().next()
    {
        d.schema = s.to_owned();
    }
    d.mark_applied();
    d.sync_fks();
}

/// A whole SQL file (`schema.sql`, `pg_dump`, `mysqldump`, `.schema`) as a
/// new design, cards laid out.
pub fn design_from_sql(name: &str, engine: Engine, schema: &str, text: &str) -> (Design, Report) {
    let mut d = Design::new(name, engine, schema);
    let rep = apply_sql(&mut d, engine, text);
    arrange(&mut d);
    (d, rep)
}

/// Lay the cards out with the diagram's auto-layout.
pub fn arrange(d: &mut Design) {
    let m = d.to_model();
    let rects = layout(&m, &LayoutOpts::default());
    for t in &mut d.tables {
        if let Some(r) = rects.get(&t.qualified()) {
            t.pos = [r.min.x.round(), r.min.y.round()];
        }
    }
}

/// A second try for spellings the parser does not know: pg_dump's
/// `ADD GENERATED … AS IDENTITY (SEQUENCE NAME …)` loses its options.
fn retry_text(text: &str) -> Option<String> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("add generated")
        && let Some(i) = lower.find("as identity")
    {
        return Some(text[..i + "as identity".len()].to_owned());
    }
    None
}

fn is_schema_ddl(text: &str) -> bool {
    let w: Vec<String> = text
        .split_whitespace()
        .take(4)
        .map(str::to_ascii_lowercase)
        .collect();
    let w: Vec<&str> = w.iter().map(String::as_str).collect();
    matches!(
        w.as_slice(),
        ["create", "table", ..]
            | ["create", "unique", "index", ..]
            | ["create", "index", ..]
            | ["alter", "table", ..]
            | ["drop", "table", ..]
            | ["create", "type", ..]
    )
}

/// `sql parser error: Expected …` → `expected …`.
fn parse_msg(e: &str) -> String {
    e.trim_start_matches("sql parser error: ").to_owned()
}

#[cfg(test)]
mod tests;
