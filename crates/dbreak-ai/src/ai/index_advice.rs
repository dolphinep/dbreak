//! X9 (4): Explain plan → index advice. The model answers in strict JSON
//! `{"suggestions":[{table, columns, kind, why, create_sql}]}`; a
//! deterministic pre-check then drops what is not a plain CREATE INDEX on a
//! known table and column, and what an existing index already covers.

use crate::ai::AiResult;
use dbreak_core::lex::{Flavor, Kind, Lexer};
use dbreak_core::model::ConstraintKind;
use serde::{Deserialize, Serialize};

use crate::model::TableInfo;

/// Appended to the system prompt.
pub const SYSTEM: &str = "Index advice: reply with strict JSON only, no prose and no code fences: \
{\"suggestions\":[{\"table\":\"schema.table\",\"columns\":[\"col\"],\"kind\":\"btree\",\"why\":\"one sentence\",\"create_sql\":\"create index ... on schema.table (col)\"}]}. \
Only indexes the plan shows a need for; never one that an existing index (listed) already covers; \
an empty list when no index would help.";

/// Marks an index-advice turn (the Fake provider keys on it).
pub const MARK: &str = "Suggest indexes for this plan.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Suggestion {
    pub table: String,
    pub columns: Vec<String>,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub why: String,
    pub create_sql: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    suggestions: Vec<Suggestion>,
}

/// A suggestion the pre-check removed, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dropped {
    pub suggestion: Suggestion,
    pub reason: String,
}

/// The user turn: statement, plan, and the tables it touches with their
/// existing indexes.
pub fn prompt(sql: &str, plan: &str, tables: &[TableInfo]) -> String {
    let lower = sql.to_ascii_lowercase();
    let mut out = format!(
        "{MARK}\nStatement:\n```sql\n{}\n```\nPlan:\n```\n{plan}\n```\n",
        sql.trim()
    );
    let used: Vec<&TableInfo> = tables
        .iter()
        .filter(|t| lower.contains(&t.name.to_ascii_lowercase()))
        .take(12)
        .collect();
    if !used.is_empty() {
        out.push_str("Existing indexes:\n");
        for t in used {
            let idx: Vec<String> = t
                .indexes
                .iter()
                .map(|i| format!("{} ({})", i.name, i.columns.join(", ")))
                .collect();
            out.push_str(&format!(
                "- {}.{}: {}\n",
                t.schema,
                t.name,
                if idx.is_empty() {
                    "none".to_owned()
                } else {
                    idx.join("; ")
                }
            ));
        }
    }
    out
}

/// Parse the reply strictly (a ```json fence around it is tolerated).
pub fn parse(reply: &str) -> AiResult<Vec<Suggestion>> {
    let mut t = reply.trim();
    if let Some(rest) = t.strip_prefix("```") {
        let rest = rest.strip_prefix("json").unwrap_or(rest);
        t = rest.trim().strip_suffix("```").unwrap_or(rest).trim();
    }
    if !t.starts_with('{') {
        return Err("the reply is not a JSON object".into());
    }
    let r: Reply =
        serde_json::from_str(t).map_err(|e| format!("the reply is not the expected JSON: {e}"))?;
    for s in &r.suggestions {
        if s.table.trim().is_empty() || s.columns.is_empty() || s.create_sql.trim().is_empty() {
            return Err("a suggestion is missing table, columns or create_sql".into());
        }
    }
    Ok(r.suggestions)
}

fn same(a: &str, b: &str) -> bool {
    a.trim_matches('"')
        .eq_ignore_ascii_case(b.trim_matches('"'))
}

fn find<'a>(tables: &'a [TableInfo], name: &str) -> Option<&'a TableInfo> {
    let (schema, table) = match name.rsplit_once('.') {
        Some((s, t)) => (Some(s), t),
        None => (None, name),
    };
    tables
        .iter()
        .find(|t| same(&t.name, table) && schema.is_none_or(|s| same(&t.schema, s)))
}

/// Single `CREATE [UNIQUE] INDEX` statement.
fn is_create_index(sql: &str) -> bool {
    // One statement by the rules of every engine: the source may be any.
    let one = |f: &Flavor| crate::sql::split(*f, sql).len() == 1;
    if !Flavor::ALL.iter().all(one) {
        return false;
    }
    let stmts = crate::sql::split(Flavor::default(), sql);
    let words: Vec<String> = stmts[0]
        .text
        .split_whitespace()
        .take(3)
        .map(str::to_ascii_lowercase)
        .collect();
    matches!(
        words
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice(),
        ["create", "index", ..] | ["create", "unique", "index"]
    )
}

/// Whether `sql` names `column` (quoted or not).
fn mentions(sql: &str, column: &str) -> bool {
    Lexer::new(sql, Flavor::default())
        .filter(|t| matches!(t.kind, Kind::Word | Kind::Quoted))
        .any(|t| same(sql[t.range].trim_matches('`'), column))
}

/// The table a `CREATE INDEX` names after `ON`, as `find` takes it.
fn target(sql: &str) -> Option<String> {
    let mut on = false;
    let mut name = String::new();
    for t in Lexer::new(sql, Flavor::default()) {
        let raw = &sql[t.range.clone()];
        match t.kind {
            k if k.is_comment() => {}
            Kind::Word if !on => on = raw.eq_ignore_ascii_case("on"),
            _ if !on => {}
            Kind::Word if name.is_empty() && raw.eq_ignore_ascii_case("only") => {}
            Kind::Word | Kind::Quoted if name.is_empty() || name.ends_with('.') => {
                name.push_str(raw.trim_matches('`'));
            }
            Kind::Dot => name.push('.'),
            _ => break,
        }
    }
    (!name.is_empty()).then_some(name)
}

/// Keep the suggestions worth showing; drop (with a reason) the rest.
pub fn precheck(
    suggestions: Vec<Suggestion>,
    tables: &[TableInfo],
) -> (Vec<Suggestion>, Vec<Dropped>) {
    let mut kept: Vec<Suggestion> = Vec::new();
    let mut dropped = Vec::new();
    for s in suggestions {
        let reason = (|| {
            if !is_create_index(&s.create_sql) {
                return Some("not a single CREATE INDEX statement".to_owned());
            }
            let Some(t) = find(tables, &s.table) else {
                return Some(format!("no table {} here", s.table));
            };
            // What is shown and run is the SQL: it must be about that table.
            let on = target(&s.create_sql).and_then(|n| find(tables, &n));
            if !on.is_some_and(|o| o.schema == t.schema && o.name == t.name) {
                return Some(format!("the SQL is not an index on {}", s.table));
            }
            if let Some(c) = s
                .columns
                .iter()
                .find(|c| !t.columns.iter().any(|tc| same(&tc.name, c)))
            {
                return Some(format!("no column {c} in {}.{}", t.schema, t.name));
            }
            if let Some(c) = s.columns.iter().find(|c| !mentions(&s.create_sql, c)) {
                return Some(format!("the SQL does not index {c}"));
            }
            // Existing indexes, plus primary-key / unique constraints.
            let mut existing: Vec<(String, Vec<String>)> = t
                .indexes
                .iter()
                .map(|i| (i.name.clone(), i.columns.clone()))
                .collect();
            existing.extend(
                t.constraints
                    .iter()
                    .filter(|c| {
                        c.kind == ConstraintKind::Primary || c.kind == ConstraintKind::Unique
                    })
                    .map(|c| (c.name.clone(), c.columns.clone())),
            );
            for (name, cols) in &existing {
                if cols.len() >= s.columns.len()
                    && s.columns.iter().zip(cols).all(|(a, b)| same(a, b))
                {
                    return Some(if cols.len() == s.columns.len() {
                        format!("same columns as the existing index {name}")
                    } else {
                        format!("covered by the existing index {name} (leading columns)")
                    });
                }
            }
            let dup = kept.iter().any(|k| {
                find(tables, &k.table).is_some_and(|kt| kt.oid == t.oid && kt.name == t.name)
                    && k.columns.len() == s.columns.len()
                    && k.columns.iter().zip(&s.columns).all(|(a, b)| same(a, b))
            });
            dup.then(|| "suggested twice".to_owned())
        })();
        match reason {
            Some(reason) => dropped.push(Dropped {
                suggestion: s,
                reason,
            }),
            None => kept.push(s),
        }
    }
    (kept, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ColumnInfo, ConstraintInfo, IndexInfo};

    fn orders() -> Vec<TableInfo> {
        let col = |n: &str| ColumnInfo {
            name: n.into(),
            data_type: "text".into(),
            ..Default::default()
        };
        vec![TableInfo {
            schema: "shop".into(),
            name: "orders".into(),
            kind: "TABLE".into(),
            columns: vec![
                col("id"),
                col("customer_id"),
                col("status"),
                col("placed_at"),
            ],
            constraints: vec![ConstraintInfo {
                name: "orders_pkey".into(),
                kind: ConstraintKind::Primary,
                columns: vec!["id".into()],
                ..Default::default()
            }],
            indexes: vec![IndexInfo {
                name: "orders_customer_placed".into(),
                definition: String::new(),
                primary: false,
                unique: false,
                columns: vec!["customer_id".into(), "placed_at".into()],
            }],
            ..Default::default()
        }]
    }

    fn sug(table: &str, cols: &[&str], sql: &str) -> Suggestion {
        Suggestion {
            table: table.into(),
            columns: cols.iter().map(|c| (*c).to_owned()).collect(),
            kind: "btree".into(),
            why: String::new(),
            create_sql: sql.into(),
        }
    }

    #[test]
    fn an_index_on_another_table_than_the_one_named_is_dropped() {
        let mut t = orders();
        let mut other = t[0].clone();
        other.name = "Pay ments".into();
        t.push(other);
        let on = |sql: &str| {
            precheck(vec![sug("shop.orders", &["status"], sql)], &t)
                .0
                .len()
        };
        assert_eq!(on("create index i on shop.orders (status)"), 1);
        assert_eq!(
            on(
                "create index if not exists \"on\" on only \"shop\".\"orders\" using btree (status)"
            ),
            1
        );
        assert_eq!(on("create index i on shop.\"Pay ments\" (status)"), 0);
        assert_eq!(on("create index i on nowhere (status)"), 0);
        assert_eq!(on("create index i on shop.orders (placed_at)"), 0);
    }

    #[test]
    fn precheck_drops_duplicates_and_junk() {
        let t = orders();
        let (kept, dropped) = precheck(
            vec![
                sug(
                    "shop.orders",
                    &["status", "placed_at"],
                    "create index o_sp on shop.orders (status, placed_at)",
                ),
                sug(
                    "shop.orders",
                    &["id"],
                    "create index o_id on shop.orders (id)",
                ),
                sug(
                    "orders",
                    &["CUSTOMER_ID"],
                    "create index o_c on shop.orders (customer_id)",
                ),
                sug(
                    "shop.orders",
                    &["customer_id", "placed_at"],
                    "create index o_cp on shop.orders (customer_id, placed_at)",
                ),
                sug(
                    "shop.orders",
                    &["status", "placed_at"],
                    "create index o_sp2 on shop.orders (status, placed_at)",
                ),
                sug("shop.orders", &["status"], "drop table shop.orders"),
                sug(
                    "shop.orders",
                    &["status"],
                    "create index a on shop.orders (status); drop table x",
                ),
                sug(
                    "shop.nope",
                    &["status"],
                    "create index n on shop.nope (status)",
                ),
                sug(
                    "shop.orders",
                    &["colour"],
                    "create index c on shop.orders (colour)",
                ),
                sug(
                    "shop.orders",
                    &["status"],
                    "CREATE UNIQUE INDEX u ON shop.orders (status)",
                ),
            ],
            &t,
        );
        let kept: Vec<&str> = kept.iter().map(|s| s.create_sql.as_str()).collect();
        assert_eq!(
            kept,
            [
                "create index o_sp on shop.orders (status, placed_at)",
                "CREATE UNIQUE INDEX u ON shop.orders (status)"
            ]
        );
        let why: Vec<&str> = dropped.iter().map(|d| d.reason.as_str()).collect();
        assert_eq!(
            why,
            [
                "same columns as the existing index orders_pkey",
                "covered by the existing index orders_customer_placed (leading columns)",
                "same columns as the existing index orders_customer_placed",
                "suggested twice",
                "not a single CREATE INDEX statement",
                "not a single CREATE INDEX statement",
                "no table shop.nope here",
                "no column colour in shop.orders",
            ]
        );
    }

    #[test]
    fn parse_is_strict() {
        let ok = r#"{"suggestions":[{"table":"shop.orders","columns":["status"],"kind":"btree","why":"filter","create_sql":"create index i on shop.orders (status)"}]}"#;
        assert_eq!(parse(ok).unwrap().len(), 1);
        assert_eq!(parse(&format!("```json\n{ok}\n```")).unwrap().len(), 1);
        assert!(parse(r#"{"suggestions":[]}"#).unwrap().is_empty());
        for bad in [
            "Sure! Add an index on status.",
            r#"{"suggestions":[{"table":"t","columns":["a"]}]}"#,
            r#"{"suggestions":[{"table":"t","columns":[],"create_sql":"create index i on t (a)"}]}"#,
            r#"{"suggestions":[{"table":"t","columns":["a"],"create_sql":"x","extra":1}]}"#,
            r#"{"ideas":[]}"#,
            r#"{"suggestions":[{"table":"t","columns":["a"],"create_sql":"create index"#,
            "",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn prompt_lists_existing_indexes_of_used_tables() {
        let p = prompt(
            "select * from shop.orders where status = 'new'",
            "Seq Scan",
            &orders(),
        );
        assert!(p.starts_with(MARK));
        assert!(
            p.contains("orders_customer_placed (customer_id, placed_at)"),
            "{p}"
        );
    }
}
