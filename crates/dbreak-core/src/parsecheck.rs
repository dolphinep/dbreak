//! X6 parse check of console text (pure: no egui, no I/O).
//!
//! Every *finished* statement (followed by `;`, or one the caret is not in)
//! is parsed with `sqlparser` for the console's dialect. A failure becomes
//! an [`Issue`] at the parser's line / column, mapped back to a byte offset
//! in the whole text. The check is advisory: the console never refuses to
//! run a statement because of it.
//!
//! `sqlparser` does not know every statement of every engine (psql
//! meta-commands, `DO` blocks, routines, `COPY … FROM STDIN`, `PRAGMA`
//! forms, engine admin commands …). Failures in statements outside the
//! core DML / DDL set are reported as "unsupported by parser" notes, not
//! errors, so a valid engine-only statement never looks broken.

use std::ops::Range;

use sqlparser::dialect::{Dialect, DuckDbDialect, MySqlDialect, PostgreSqlDialect, SQLiteDialect};
use sqlparser::parser::Parser;

use crate::format::{self, Flavor};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    /// Byte range in the whole text (may be empty = the next char).
    pub at: Range<usize>,
    /// The statement's range (without the `;`).
    pub stmt: Range<usize>,
    pub message: String,
    /// The parser does not cover this kind of statement for the dialect: a
    /// note, not an error.
    pub unsupported: bool,
}

fn dialect(flavor: Flavor) -> Box<dyn Dialect> {
    match flavor {
        Flavor::Postgres => Box::new(PostgreSqlDialect {}),
        Flavor::Mysql => Box::new(MySqlDialect {}),
        Flavor::Sqlite => Box::new(SQLiteDialect {}),
        Flavor::Duckdb => Box::new(DuckDbDialect {}),
    }
}

/// Statements whose grammar `sqlparser` covers well for all three engines.
/// A parse failure elsewhere is treated as a parser gap.
fn core_statement(words: &[String]) -> bool {
    let w = |i: usize| words.get(i).map_or("", String::as_str);
    match w(0) {
        "select" | "with" | "insert" | "update" | "delete" | "values" | "truncate" => true,
        "create" | "drop" | "alter" => {
            let kind = match w(1) {
                "unique" | "or" | "temporary" | "temp" => w(2).to_owned(),
                k => k.to_owned(),
            };
            let kind = if kind == "replace" {
                w(3).to_owned()
            } else {
                kind
            };
            matches!(kind.as_str(), "table" | "index" | "view" | "schema")
        }
        _ => false,
    }
}

/// The statement with `:name` parameters replaced by `0` padded to the same
/// length (offsets stay those of the text), plus its first two words.
fn prepare(text: &str, flavor: Flavor) -> (String, Vec<String>) {
    let toks = format::tokenize(text, flavor);
    let mut out = text.to_owned();
    for t in &toks {
        if t.kind == format::Kind::Param && text[t.range.clone()].starts_with(':') {
            let n = t.range.len();
            out.replace_range(t.range.clone(), &format!("0{}", " ".repeat(n - 1)));
        }
    }
    let words = toks
        .iter()
        .filter(|t| {
            !matches!(
                t.kind,
                format::Kind::LineComment | format::Kind::BlockComment
            )
        })
        .take(4)
        .map(|t| text[t.range.clone()].to_ascii_lowercase())
        .collect();
    (out, words)
}

/// Split `msg` into the message and the 1-based (line, column) sqlparser
/// appends as ` at Line: L, Column: C`.
fn location(msg: &str) -> (String, Option<(usize, usize)>) {
    let Some(i) = msg.rfind(" at Line: ") else {
        return (msg.to_owned(), None);
    };
    let rest = &msg[i + " at Line: ".len()..];
    let mut parts = rest.split(", Column: ");
    let line = parts.next().and_then(|s| s.trim().parse::<usize>().ok());
    let col = parts.next().and_then(|s| {
        s.trim()
            .trim_end_matches(|c: char| !c.is_ascii_digit())
            .parse::<usize>()
            .ok()
    });
    match (line, col) {
        (Some(l), Some(c)) if l > 0 => (msg[..i].to_owned(), Some((l, c))),
        _ => (msg[..i].to_owned(), None),
    }
}

/// Byte offset of 1-based (line, char column) in `s`.
fn offset_of(s: &str, line: usize, col: usize) -> usize {
    let mut start = 0;
    for _ in 1..line {
        match s[start..].find('\n') {
            Some(i) => start += i + 1,
            None => return s.len(),
        }
    }
    let line_text = &s[start..s[start..].find('\n').map_or(s.len(), |i| start + i)];
    start
        + line_text
            .char_indices()
            .nth(col.saturating_sub(1))
            .map_or(line_text.len(), |(i, _)| i)
}

/// Parse each finished statement of `text`; `caret` = where the user types
/// (that statement is skipped until it is ended with `;`).
pub fn check(text: &str, flavor: Flavor, caret: Option<usize>) -> Vec<Issue> {
    let d = dialect(flavor);
    let mut out = Vec::new();
    for st in crate::sql::split(flavor, text) {
        let lead = st.text.len() - st.text.trim_start().len();
        let body = st.text.trim();
        if body.is_empty() {
            continue;
        }
        let ended = text[st.range.end.min(text.len())..].starts_with(';');
        let typing = caret.is_some_and(|c| c >= st.range.start && c <= st.range.end);
        if typing && !ended {
            continue;
        }
        let (prepared, words) = prepare(&st.text, flavor);
        if words.is_empty() {
            // Only comments.
            continue;
        }
        let err = match Parser::parse_sql(d.as_ref(), &prepared) {
            Ok(_) => continue,
            Err(e) => e.to_string(),
        };
        let err = err
            .trim_start_matches("sql parser error: ")
            .trim_start_matches("sql tokenizer error: ")
            .to_owned();
        let (message, loc) = location(&err);
        let rel = match loc {
            Some((l, c)) => offset_of(&st.text, l, c),
            // No location (end of input): the end of the statement.
            None => st.text.trim_end().len(),
        };
        let at = st.range.start + rel.max(lead);
        let end = text[at..]
            .char_indices()
            .find(|(_, c)| c.is_whitespace() || matches!(c, ',' | ';' | '(' | ')'))
            .map_or(text.len(), |(i, _)| at + i);
        let meta = body.starts_with('\\');
        let unsupported = meta || !core_statement(&words);
        out.push(Issue {
            at: at..end.max(at),
            stmt: st.range.clone(),
            message: if unsupported {
                format!(
                    "unsupported by parser ({}): {message}",
                    dialect_name(flavor)
                )
            } else {
                message
            },
            unsupported,
        });
    }
    out
}

pub fn dialect_name(flavor: Flavor) -> &'static str {
    match flavor {
        Flavor::Postgres => "PostgreSQL",
        Flavor::Mysql => "MySQL",
        Flavor::Sqlite => "SQLite",
        Flavor::Duckdb => "DuckDB",
    }
}

/// 1-based line of byte `at`.
pub fn line_of(text: &str, at: usize) -> usize {
    text[..text.floor_char_boundary(at)].matches('\n').count() + 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_script_has_no_issues() {
        let t = "select * from orders where id = 1;\nupdate t set a = 2 where id = :id;\n\
                 select o.id::text from orders o;";
        assert!(check(t, Flavor::Postgres, None).is_empty());
        let t = "select `a` from t limit 2;";
        assert!(check(t, Flavor::Mysql, None).is_empty());
        let t = "select * from t where id = ?1;";
        assert!(check(t, Flavor::Sqlite, None).is_empty());
    }

    #[test]
    fn error_points_at_the_bad_token_in_the_whole_text() {
        let t = "select 1;\n\nselect * form orders where id = 1;";
        let v = check(t, Flavor::Postgres, None);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(!v[0].unsupported);
        // `orders` after the alias `form` is where the parser gives up.
        assert_eq!(&t[v[0].at.clone()], "orders");
        assert_eq!(line_of(t, v[0].at.start), 3);
        assert!(v[0].message.contains("Expected"), "{}", v[0].message);
        assert!(!v[0].message.contains("Line:"));
    }

    #[test]
    fn error_on_a_later_line_of_a_statement() {
        let t = "select a,\n  b\nfrom t\nwhere a = = 1;";
        let v = check(t, Flavor::Postgres, None);
        assert_eq!(v.len(), 1);
        assert_eq!(line_of(t, v[0].at.start), 4);
        assert_eq!(&t[v[0].at.start..v[0].at.start + 1], "=");
        assert_eq!(v[0].at.start, t.rfind("= 1").expect("second ="));
    }

    #[test]
    fn statement_being_typed_is_skipped_until_it_ends() {
        let t = "select 1;\nselect * from where";
        assert!(check(t, Flavor::Postgres, Some(t.len())).is_empty());
        // Caret elsewhere: the unfinished last statement counts.
        assert_eq!(check(t, Flavor::Postgres, Some(3)).len(), 1);
        // Ended with `;`: flagged even with the caret in it.
        let t = "select * from where;";
        assert_eq!(check(t, Flavor::Postgres, Some(5)).len(), 1);
    }

    #[test]
    fn end_of_input_errors_land_at_the_statement_end() {
        let t = "select * from orders where;";
        let v = check(t, Flavor::Postgres, None);
        assert_eq!(v.len(), 1);
        assert!(v[0].at.start < t.len());
        assert!(v[0].at.start >= t.find("where").expect("where"));
    }

    #[test]
    fn engine_only_statements_are_notes_not_errors() {
        // psql meta-command.
        let v = check("\\dt shop.*;", Flavor::Postgres, None);
        assert!(v.iter().all(|i| i.unsupported), "{v:?}");
        // A gap outside the core set is a note when the parser fails.
        let v = check("vacuum (verbose, analyze) orders;", Flavor::Postgres, None);
        assert!(v.iter().all(|i| i.unsupported), "{v:?}");
        // A broken core statement is an error.
        let v = check("delete orders where id = 1 1;", Flavor::Postgres, None);
        assert!(v.iter().any(|i| !i.unsupported), "{v:?}");
    }

    #[test]
    fn non_ascii_columns_map_to_the_right_byte() {
        let t = "select 'ข้าว' as x frm t;";
        let v = check(t, Flavor::Postgres, None);
        assert_eq!(v.len(), 1);
        // The bad word after the Thai string: byte offsets, not chars.
        assert_eq!(&t[v[0].at.clone()], "frm");
    }

    #[test]
    fn location_suffix_is_parsed() {
        let (m, l) = location("Expected: end of statement, found: x at Line: 2, Column: 7");
        assert_eq!(m, "Expected: end of statement, found: x");
        assert_eq!(l, Some((2, 7)));
        assert_eq!(location("boom").1, None);
        assert_eq!(offset_of("ab\ncdé f", 2, 5), 3 + 5);
    }
}
