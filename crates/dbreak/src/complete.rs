//! Schema-aware completion for the console.
//!
//! Given the script text and the caret, propose keywords, schemas, tables
//! and columns. `alias.` or `table.` lists that table's columns; `schema.`
//! lists its tables; otherwise columns of every table referenced in the
//! script come first, then table names, then keywords.

use crate::driver::TableInfo;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Kind {
    Column,
    Table,
    Schema,
    Keyword,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub label: String,
    /// Shown dimmed next to the label (type, table, …).
    pub detail: String,
    pub kind: Kind,
}

#[derive(Debug, Clone)]
pub struct Completion {
    /// Byte offset where the word being completed starts.
    pub word_start: usize,
    pub items: Vec<Candidate>,
}

/// Keywords common to the SQL engines we support (each dialect adds its own).
pub const KEYWORDS: &[&str] = &[
    "select",
    "from",
    "where",
    "and",
    "or",
    "not",
    "in",
    "is",
    "null",
    "as",
    "join",
    "left",
    "right",
    "inner",
    "outer",
    "on",
    "group by",
    "order by",
    "limit",
    "offset",
    "insert into",
    "values",
    "update",
    "set",
    "delete from",
    "create table",
    "drop table",
    "alter table",
    "with",
    "returning",
    "distinct",
    "having",
    "union",
    "case",
    "when",
    "then",
    "else",
    "end",
    "like",
    "ilike",
    "between",
    "exists",
    "true",
    "false",
    "begin",
    "commit",
    "rollback",
    "explain",
    "analyze",
    "primary key",
    "references",
    "default",
    "index",
    "view",
    "count(*)",
];

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// The identifier ending at `end` (exclusive), if any.
fn ident_before(text: &str, end: usize) -> (usize, &str) {
    let bytes = text.as_bytes();
    let mut start = end;
    while start > 0 && is_ident(bytes[start - 1]) {
        start -= 1;
    }
    (start, &text[start..end])
}

/// `from x`, `join s.x as a`, `update x`, `into x` → (schema?, table, alias?)
fn referenced_tables(text: &str) -> Vec<(Option<String>, String, Option<String>)> {
    let lower = text.to_ascii_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| c.is_whitespace() || c == ',' || c == '(' || c == ')' || c == ';')
        .filter(|w| !w.is_empty())
        .collect();
    let mut out = Vec::new();
    let stop = [
        "where",
        "join",
        "left",
        "right",
        "inner",
        "outer",
        "on",
        "group",
        "order",
        "limit",
        "set",
        "values",
        "using",
        "cross",
        "full",
        "natural",
        "select",
        "offset",
        "returning",
    ];
    let mut i = 0;
    while i < words.len() {
        if matches!(words[i], "from" | "join" | "update" | "into")
            && let Some(name) = words.get(i + 1)
        {
            let name = name.trim_matches('"');
            let (schema, table) = match name.split_once('.') {
                Some((s, t)) => (Some(s.to_owned()), t.to_owned()),
                None => (None, name.to_owned()),
            };
            let mut alias = None;
            if let Some(next) = words.get(i + 2) {
                if *next == "as" {
                    alias = words.get(i + 3).map(|a| a.to_string());
                } else if !stop.contains(next) {
                    alias = Some(next.to_string());
                }
            }
            out.push((schema, table, alias));
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn find_table<'a>(
    tables: &'a [TableInfo],
    schema: Option<&str>,
    name: &str,
) -> Option<&'a TableInfo> {
    let matches = tables
        .iter()
        .filter(|t| t.name.eq_ignore_ascii_case(name))
        .filter(|t| schema.is_none_or(|s| t.schema.eq_ignore_ascii_case(s)));
    let mut v: Vec<&TableInfo> = matches.collect();
    v.sort_by_key(|t| t.schema != "public");
    v.first().copied()
}

fn column_items(t: &TableInfo) -> Vec<Candidate> {
    t.columns
        .iter()
        .map(|c| Candidate {
            label: c.name.clone(),
            detail: format!("{}  {}", c.data_type, t.name),
            kind: Kind::Column,
        })
        .collect()
}

/// Build the candidate list for the caret position, or `None` when there is
/// nothing sensible to complete (unless `forced`).
pub fn complete(
    text: &str,
    caret: usize,
    tables: &[TableInfo],
    keywords: &[&str],
    forced: bool,
) -> Option<Completion> {
    let caret = caret.min(text.len());
    let (word_start, word) = ident_before(text, caret);
    let qualified = word_start > 0 && text.as_bytes()[word_start - 1] == b'.';
    if !forced && !qualified && word.chars().count() < 2 {
        return None;
    }
    let prefix = word.to_ascii_lowercase();
    let mut items: Vec<Candidate> = Vec::new();

    if qualified {
        let (_, qualifier) = ident_before(text, word_start - 1);
        let q = qualifier.to_ascii_lowercase();
        // alias → table
        for (schema, table, alias) in referenced_tables(text) {
            let hit = alias.as_deref() == Some(q.as_str()) || table == q;
            if hit && let Some(t) = find_table(tables, schema.as_deref(), &table) {
                items.extend(column_items(t));
            }
        }
        // schema → tables
        for t in tables.iter().filter(|t| t.schema.eq_ignore_ascii_case(&q)) {
            items.push(Candidate {
                label: t.name.clone(),
                detail: t.kind.to_ascii_lowercase(),
                kind: Kind::Table,
            });
        }
        // bare table name (no alias in scope)
        if items.is_empty()
            && let Some(t) = find_table(tables, None, &q)
        {
            items.extend(column_items(t));
        }
    } else {
        for (schema, table, _) in referenced_tables(text) {
            if let Some(t) = find_table(tables, schema.as_deref(), &table) {
                items.extend(column_items(t));
            }
        }
        for t in tables {
            items.push(Candidate {
                label: t.name.clone(),
                detail: format!("{}  {}", t.kind.to_ascii_lowercase(), t.schema),
                kind: Kind::Table,
            });
        }
        let mut schemas: Vec<&str> = tables.iter().map(|t| t.schema.as_str()).collect();
        schemas.sort_unstable();
        schemas.dedup();
        for s in schemas {
            items.push(Candidate {
                label: s.to_owned(),
                detail: "schema".into(),
                kind: Kind::Schema,
            });
        }
        for k in keywords {
            items.push(Candidate {
                label: (*k).to_owned(),
                detail: String::new(),
                kind: Kind::Keyword,
            });
        }
    }

    items.retain(|c| c.label.to_ascii_lowercase().starts_with(&prefix));
    let mut seen = std::collections::HashSet::new();
    items.retain(|c| seen.insert((c.label.clone(), c.kind.clone())));
    items.truncate(12);
    if items.is_empty() {
        return None;
    }
    Some(Completion { word_start, items })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::ColumnInfo;

    fn table(schema: &str, name: &str, cols: &[&str]) -> TableInfo {
        TableInfo {
            oid: 0,
            schema: schema.into(),
            name: name.into(),
            kind: "TABLE".into(),
            comment: None,
            columns: cols
                .iter()
                .map(|c| ColumnInfo {
                    name: (*c).into(),
                    data_type: "text".into(),
                    nullable: true,
                    is_pk: false,
                    has_default: false,
                    default: None,
                    identity: String::new(),
                    generated: String::new(),
                    comment: None,
                })
                .collect(),
            constraints: vec![],
            indexes: vec![],
            view_def: None,
            ddl: None,
            row_estimate: None,
        }
    }

    #[test]
    fn alias_dot_lists_that_tables_columns() {
        let tables = vec![
            table("public", "menu", &["id", "name", "price"]),
            table("public", "orders", &["id", "menu_id"]),
        ];
        let text = "select m. from menu m join orders o on o.menu_id = m.id";
        let c = complete(text, 9, &tables, KEYWORDS, false).expect("items");
        let labels: Vec<&str> = c.items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["id", "name", "price"]);
    }

    #[test]
    fn prefix_mixes_columns_tables_and_keywords() {
        let tables = vec![table("public", "orders", &["ordered_at"])];
        let text = "select or from orders";
        let c = complete(text, 9, &tables, KEYWORDS, false).expect("items");
        let kinds: Vec<Kind> = c.items.iter().map(|i| i.kind.clone()).collect();
        assert_eq!(kinds[0], Kind::Column); // ordered_at first
        assert!(kinds.contains(&Kind::Table)); // orders
        assert!(kinds.contains(&Kind::Keyword)); // or, order by
        assert_eq!(c.word_start, 7);
    }

    #[test]
    fn short_word_needs_force() {
        let tables = vec![table("public", "menu", &["id"])];
        assert!(complete("s", 1, &tables, KEYWORDS, false).is_none());
        assert!(complete("s", 1, &tables, KEYWORDS, true).is_some());
    }
}
