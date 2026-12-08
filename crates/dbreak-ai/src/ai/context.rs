//! What the assistant is told with each turn: dialect, a schema summary of
//! the active data source (trimmed to a token budget), the console text or
//! selection, the last error and — only when the user turns it on — the
//! current result's columns and first rows.
//!
//! Never connection details: no host, user or password.

use dbreak_core::model::ConstraintKind;
use std::collections::BTreeMap;

use crate::model::TableInfo;

/// Cut text for the model, marked so it knows something is missing.
fn clip(s: &str, max: usize) -> String {
    dbreak_core::text::clip_with(s, max, " …(cut)")
}

/// Rough token count (≈ 4 characters per token), enough for budgeting.
pub fn approx_tokens(s: &str) -> usize {
    s.chars().count().div_ceil(4)
}

/// Default budget for the whole context block.
pub const DEFAULT_BUDGET: usize = 6000;
const CONSOLE_CHARS: usize = 4000;
const ERROR_CHARS: usize = 1500;
const CELL_CHARS: usize = 60;

const DESC_CHARS: usize = 200;
const COL_DESC_CHARS: usize = 120;

/// X9 (4): descriptions of one table for the model.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableDesc {
    pub description: Option<String>,
    /// Column → description.
    pub columns: BTreeMap<String, String>,
}

/// X9 (4): the semantic layer as the model sees it: `schema.table` →
/// descriptions, plus a glossary.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Descriptions {
    pub tables: BTreeMap<String, TableDesc>,
    pub glossary: Vec<(String, String)>,
}

/// The database's comments, with `file` on top: a description in the
/// workspace's `semantics.toml` replaces the comment of the same table or
/// column; blank ones are skipped.
pub fn merge(tables: &[TableInfo], file: &Descriptions) -> Descriptions {
    let mut out = Descriptions {
        glossary: file.glossary.clone(),
        ..Default::default()
    };
    let nonblank = |s: &Option<String>| {
        s.as_ref()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    for t in tables {
        let mut d = TableDesc {
            description: nonblank(&t.comment),
            columns: BTreeMap::new(),
        };
        for c in &t.columns {
            if let Some(v) = nonblank(&c.comment) {
                d.columns.insert(c.name.clone(), v);
            }
        }
        if d.description.is_some() || !d.columns.is_empty() {
            out.tables.insert(format!("{}.{}", t.schema, t.name), d);
        }
    }
    for (key, f) in &file.tables {
        let d = out.tables.entry(key.clone()).or_default();
        if let Some(v) = nonblank(&f.description) {
            d.description = Some(v);
        }
        for (c, v) in &f.columns {
            if !v.trim().is_empty() {
                d.columns.insert(c.clone(), v.trim().to_owned());
            }
        }
    }
    out
}

/// At most `max` characters, "…" when cut (one line).
fn short(s: &str, max: usize) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= max {
        one
    } else {
        let mut t: String = one.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}

pub struct Sample<'a> {
    pub columns: &'a [String],
    pub rows: &'a [Vec<Option<String>>],
}

pub struct Input<'a> {
    pub dialect: &'a str,
    pub source: &'a str,
    pub tables: &'a [TableInfo],
    pub console: &'a str,
    pub selection: Option<&'a str>,
    pub last_error: Option<&'a str>,
    pub sample: Option<Sample<'a>>,
    /// X9 (4): merged descriptions ([`merge`]); `None` = none.
    pub descriptions: Option<&'a Descriptions>,
    pub budget_tokens: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Built {
    pub text: String,
    pub tables: usize,
    /// Tables written out (the rest only counted).
    pub tables_shown: usize,
    /// Columns cut to keys (PK / FK) to fit the budget.
    pub keys_only: bool,
    pub approx_tokens: usize,
    pub has_error: bool,
    pub has_sample: bool,
    /// X9 (4): description lines sent (tables, columns, glossary).
    pub descriptions: usize,
}

impl Built {
    /// "schema 12 tables · console · error" for the chip above a reply.
    pub fn chip(&self) -> String {
        let mut parts = Vec::new();
        if self.tables > 0 {
            let mut s = if self.tables_shown < self.tables {
                format!("schema {}/{} tables", self.tables_shown, self.tables)
            } else {
                format!("schema {} tables", self.tables)
            };
            if self.keys_only {
                s.push_str(" (keys)");
            }
            parts.push(s);
        }
        parts.push("console".into());
        if self.has_error {
            parts.push("error".into());
        }
        if self.descriptions > 0 {
            parts.push(format!("{} descriptions", self.descriptions));
        }
        if self.has_sample {
            parts.push("5 sample rows".into());
        }
        parts.push(format!("~{} tokens", self.approx_tokens));
        parts.join(" · ")
    }
}

/// One line per table: `public.orders (id int4 PK, menu_id int4 → public.menu.id, …)`.
/// `keys_only`: primary / foreign key columns only, with a count of the rest.
pub fn table_line(t: &TableInfo, keys_only: bool) -> String {
    let mut fk: std::collections::HashMap<&str, String> = std::collections::HashMap::new();
    for k in t
        .constraints
        .iter()
        .filter(|k| k.kind == ConstraintKind::Foreign)
    {
        if let Some((s, n)) = &k.ref_table {
            for (i, c) in k.columns.iter().enumerate() {
                let rc = k.ref_columns.get(i).map(String::as_str).unwrap_or("?");
                fk.entry(c.as_str())
                    .or_insert_with(|| format!("{s}.{n}.{rc}"));
            }
        }
    }
    let mut cols = Vec::new();
    let mut hidden = 0usize;
    for c in &t.columns {
        let key = c.is_pk || fk.contains_key(c.name.as_str());
        if keys_only && !key {
            hidden += 1;
            continue;
        }
        let mut s = if keys_only {
            c.name.clone()
        } else {
            format!("{} {}", c.name, c.data_type)
        };
        if c.is_pk {
            s.push_str(" PK");
        }
        if let Some(r) = fk.get(c.name.as_str()) {
            s.push_str(&format!(" → {r}"));
        }
        cols.push(s);
    }
    if hidden > 0 {
        cols.push(format!("+{hidden} more"));
    }
    let kind = match t.kind.as_str() {
        "TABLE" | "" => String::new(),
        k => format!(" [{}]", k.to_ascii_lowercase()),
    };
    format!("{}.{}{kind} ({})", t.schema, t.name, cols.join(", "))
}

/// Schema lines that fit `budget` tokens: full, else keys only, else as many
/// tables as fit plus a count. Returns (lines, shown, keys_only).
pub fn schema_summary(tables: &[TableInfo], budget: usize) -> (Vec<String>, usize, bool) {
    for keys_only in [false, true] {
        let lines: Vec<String> = tables.iter().map(|t| table_line(t, keys_only)).collect();
        let total: usize = lines.iter().map(|l| approx_tokens(l) + 1).sum();
        if total <= budget {
            let n = lines.len();
            return (lines, n, keys_only);
        }
        if keys_only {
            // Still too big: keep what fits, then say how many were left out.
            let mut used = 0;
            let mut out = Vec::new();
            for l in lines {
                let cost = approx_tokens(&l) + 1;
                if used + cost + 12 > budget {
                    break;
                }
                used += cost;
                out.push(l);
            }
            let shown = out.len();
            out.push(format!(
                "… and {} more tables not listed (ask about them by name)",
                tables.len() - shown
            ));
            return (out, shown, true);
        }
    }
    unreachable!()
}

pub fn build(input: &Input<'_>) -> Built {
    let mut head = format!(
        "Dialect: {}\nData source: {}\n",
        input.dialect, input.source
    );
    let mut tail = String::new();
    match input.selection.filter(|s| !s.trim().is_empty()) {
        Some(sel) => {
            tail.push_str("\nSelected text in the console:\n```sql\n");
            tail.push_str(&clip(sel, CONSOLE_CHARS));
            tail.push_str("\n```\n");
        }
        None if !input.console.trim().is_empty() => {
            tail.push_str("\nConsole text:\n```sql\n");
            tail.push_str(&clip(input.console.trim(), CONSOLE_CHARS));
            tail.push_str("\n```\n");
        }
        None => {}
    }
    let has_error = input.last_error.is_some_and(|e| !e.trim().is_empty());
    if let Some(e) = input.last_error.filter(|e| !e.trim().is_empty()) {
        tail.push_str("\nLast error:\n");
        tail.push_str(&clip(e.trim(), ERROR_CHARS));
        tail.push('\n');
    }
    let mut has_sample = false;
    if let Some(s) = &input.sample
        && !s.columns.is_empty()
    {
        has_sample = true;
        tail.push_str("\nCurrent result (columns, first rows):\n");
        tail.push_str(&s.columns.join(" | "));
        tail.push('\n');
        for r in s.rows.iter().take(5) {
            let cells: Vec<String> = r
                .iter()
                .map(|c| match c {
                    Some(v) => clip(v, CELL_CHARS),
                    None => "NULL".into(),
                })
                .collect();
            tail.push_str(&cells.join(" | "));
            tail.push('\n');
        }
    }
    let fixed = approx_tokens(&head) + approx_tokens(&tail) + 8;
    let schema_budget = input.budget_tokens.saturating_sub(fixed).max(200);
    let (lines, shown, keys_only) = if input.tables.is_empty() {
        (Vec::new(), 0, false)
    } else {
        schema_summary(input.tables, schema_budget)
    };
    if !lines.is_empty() {
        head.push_str(&format!(
            "\nSchema ({} tables{}):\n",
            input.tables.len(),
            if keys_only { "; key columns only" } else { "" }
        ));
        for l in &lines {
            head.push_str(l);
            head.push('\n');
        }
    }
    // Descriptions: after the schema (keys come first), in what is left of
    // the budget; each one cut to a line with "…".
    let mut n_desc = 0;
    if let Some(d) = input.descriptions {
        let mut left = input
            .budget_tokens
            .saturating_sub(approx_tokens(&head) + approx_tokens(&tail) + 16);
        let mut lines: Vec<String> = Vec::new();
        for t in &input.tables[..shown.min(input.tables.len())] {
            let Some(td) = d.tables.get(&format!("{}.{}", t.schema, t.name)) else {
                continue;
            };
            if let Some(desc) = &td.description {
                lines.push(format!(
                    "- {}.{}: {}",
                    t.schema,
                    t.name,
                    short(desc, DESC_CHARS)
                ));
            } else {
                lines.push(format!("- {}.{}:", t.schema, t.name));
            }
            for (c, v) in &td.columns {
                lines.push(format!("  - {c}: {}", short(v, COL_DESC_CHARS)));
            }
        }
        for (term, meaning) in &d.glossary {
            lines.push(format!("- glossary {term}: {}", short(meaning, DESC_CHARS)));
        }
        if !lines.is_empty() && left > 40 {
            let mut block = String::from("\nDescriptions (from DB comments and semantics.toml):\n");
            left = left.saturating_sub(approx_tokens(&block));
            let total = lines.len();
            for l in lines {
                let cost = approx_tokens(&l) + 1;
                if cost + 10 > left {
                    break;
                }
                left -= cost;
                block.push_str(&l);
                block.push('\n');
                n_desc += 1;
            }
            if n_desc < total {
                block.push_str(&format!(
                    "… {} more description lines left out\n",
                    total - n_desc
                ));
            }
            if n_desc > 0 {
                head.push_str(&block);
            }
        }
    }
    let text = head + &tail;
    Built {
        approx_tokens: approx_tokens(&text),
        text,
        tables: input.tables.len(),
        tables_shown: shown,
        keys_only,
        has_error,
        has_sample,
        descriptions: n_desc,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ColumnInfo, ConstraintInfo};

    fn table(i: usize, wide: usize) -> TableInfo {
        let mut columns = vec![
            ColumnInfo {
                name: "id".into(),
                data_type: "int4".into(),
                is_pk: true,
                ..Default::default()
            },
            ColumnInfo {
                name: "parent_id".into(),
                data_type: "int4".into(),
                ..Default::default()
            },
        ];
        for c in 0..wide {
            columns.push(ColumnInfo {
                name: format!("attribute_number_{c}"),
                data_type: "character varying(255)".into(),
                ..Default::default()
            });
        }
        TableInfo {
            schema: "public".into(),
            name: format!("table_{i}"),
            kind: "TABLE".into(),
            columns,
            constraints: vec![ConstraintInfo {
                name: format!("fk_{i}"),
                kind: ConstraintKind::Foreign,
                columns: vec!["parent_id".into()],
                ref_table: Some(("public".into(), "table_0".into())),
                ref_columns: vec!["id".into()],
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn input<'a>(tables: &'a [TableInfo], budget: usize) -> Input<'a> {
        Input {
            dialect: "PostgreSQL",
            source: "shop",
            tables,
            console: "select 1",
            selection: None,
            last_error: Some("ERROR: boom"),
            sample: None,
            descriptions: None,
            budget_tokens: budget,
        }
    }

    #[test]
    fn semantics_file_overrides_db_comments() {
        let mut t = table(1, 2);
        t.comment = Some("from the database".into());
        t.columns[0].comment = Some("db: the id".into());
        t.columns[2].comment = Some("db: attribute".into());
        let mut file = Descriptions::default();
        file.tables.insert(
            "public.table_1".into(),
            TableDesc {
                description: Some("from semantics.toml".into()),
                columns: [
                    ("id".to_owned(), "file: the id".to_owned()),
                    ("parent_id".to_owned(), "file: parent".to_owned()),
                    ("attribute_number_0".to_owned(), "   ".to_owned()),
                ]
                .into(),
            },
        );
        file.glossary
            .push(("AOV".into(), "average order value".into()));
        let m = merge(std::slice::from_ref(&t), &file);
        let d = &m.tables["public.table_1"];
        assert_eq!(d.description.as_deref(), Some("from semantics.toml"));
        assert_eq!(d.columns["id"], "file: the id");
        assert_eq!(d.columns["parent_id"], "file: parent");
        // A blank file value does not hide the comment.
        assert_eq!(d.columns["attribute_number_0"], "db: attribute");
        // Without a file entry the comment stays.
        let only_db = merge(std::slice::from_ref(&t), &Descriptions::default());
        assert_eq!(
            only_db.tables["public.table_1"].description.as_deref(),
            Some("from the database")
        );

        let tables = vec![table(0, 1), t];
        let mut i = input(&tables, DEFAULT_BUDGET);
        i.descriptions = Some(&m);
        let b = build(&i);
        assert!(
            b.text.contains(
                "- public.table_1: from semantics.toml\n  - attribute_number_0: db: attribute"
            ),
            "{}",
            b.text
        );
        assert!(b.text.contains("- glossary AOV: average order value"));
        assert_eq!(b.descriptions, 5);
        assert!(b.chip().contains("5 descriptions"));
    }

    #[test]
    fn descriptions_come_after_keys_and_fit_the_budget() {
        let tables: Vec<_> = (0..40).map(|i| table(i, 30)).collect();
        let mut d = Descriptions::default();
        for t in &tables {
            d.tables.insert(
                format!("{}.{}", t.schema, t.name),
                TableDesc {
                    description: Some("word ".repeat(200)),
                    columns: BTreeMap::new(),
                },
            );
        }
        let mut i = input(&tables, 2000);
        i.descriptions = Some(&d);
        let b = build(&i);
        // The schema keeps its keys; descriptions only take what is left.
        assert_eq!(b.tables_shown, 40);
        assert!(b.approx_tokens <= 2000, "{}", b.approx_tokens);
        assert!(b.descriptions < 40);
        assert!(b.text.contains("more description lines left out"));
        // Long ones are cut to a line ending in "…".
        let line = b
            .text
            .lines()
            .find(|l| l.starts_with("- public.table_"))
            .unwrap();
        assert!(
            line.ends_with('…') && line.chars().count() < DESC_CHARS + 30,
            "{line}"
        );
        // No budget left: no descriptions at all, the schema unchanged.
        let mut tiny = input(&tables, 300);
        tiny.descriptions = Some(&d);
        let without = build(&input(&tables, 300));
        assert_eq!(build(&tiny).text, without.text);
    }

    #[test]
    fn small_schema_goes_in_full() {
        let tables: Vec<_> = (0..3).map(|i| table(i, 2)).collect();
        let b = build(&input(&tables, DEFAULT_BUDGET));
        assert!(!b.keys_only);
        assert_eq!(b.tables_shown, 3);
        assert!(b.text.contains(
            "public.table_1 (id int4 PK, parent_id int4 → public.table_0.id, attribute_number_0 character varying(255)"
        ));
        assert!(b.text.contains("Last error:\nERROR: boom"));
        assert!(b.text.contains("Dialect: PostgreSQL"));
        assert!(b.has_error);
    }

    #[test]
    fn large_schema_falls_back_to_keys_then_truncates() {
        // 40 wide tables: too big in full, fits as keys only.
        let tables: Vec<_> = (0..40).map(|i| table(i, 30)).collect();
        let b = build(&input(&tables, 2000));
        assert!(b.keys_only);
        assert_eq!(b.tables_shown, 40);
        assert!(
            b.text
                .contains("public.table_3 (id PK, parent_id → public.table_0.id, +30 more)")
        );
        assert!(b.approx_tokens <= 2000);

        // 2000 tables: even keys-only does not fit; the rest are counted.
        let tables: Vec<_> = (0..2000).map(|i| table(i, 5)).collect();
        let b = build(&input(&tables, 2000));
        assert!(b.keys_only);
        assert!(b.tables_shown > 10 && b.tables_shown < 2000);
        assert!(b.text.contains(&format!(
            "… and {} more tables not listed",
            2000 - b.tables_shown
        )));
        assert!(b.approx_tokens <= 2000, "{} tokens", b.approx_tokens);
        assert!(
            b.chip()
                .starts_with(&format!("schema {}/2000 tables (keys)", b.tables_shown))
        );
    }

    #[test]
    fn sample_rows_only_when_given_and_clipped() {
        let tables = vec![table(0, 1)];
        let cols = vec!["id".to_owned(), "body".to_owned()];
        let long = "x".repeat(500);
        let rows: Vec<Vec<Option<String>>> = (0..9)
            .map(|i| {
                vec![
                    Some(i.to_string()),
                    if i == 1 { None } else { Some(long.clone()) },
                ]
            })
            .collect();
        let mut i = input(&tables, DEFAULT_BUDGET);
        assert!(!build(&i).text.contains("Current result"));
        i.sample = Some(Sample {
            columns: &cols,
            rows: &rows,
        });
        let b = build(&i);
        assert!(b.has_sample);
        assert!(b.text.contains("id | body\n0 | "));
        assert!(b.text.contains("1 | NULL\n"));
        assert!(!b.text.contains("\n5 | "), "only five rows");
        assert!(!b.text.contains(&"x".repeat(100)));
    }
}
