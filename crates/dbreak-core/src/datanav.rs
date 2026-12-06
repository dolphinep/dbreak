//! W4b: pure helpers for moving around the data — foreign keys out of and
//! into a table and the filters that follow them, the table-info query of
//! the explorer tooltip, and the whole-table column statistics queries.
//! No I/O; the app sends the SQL text and parses the pages it gets back.

use crate::dialect::Dialect;
use crate::model::{Engine, Page, TableInfo, TypeKind};
use crate::view::{Chip, Op};

// ------------------------------------------------------------ foreign keys

/// A foreign key of the table on screen: these columns point at a row of
/// `ref_schema.ref_table`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FkOut {
    pub name: String,
    pub columns: Vec<String>,
    pub ref_schema: String,
    pub ref_table: String,
    pub ref_columns: Vec<String>,
}

/// A foreign key of another table that points at the table on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FkIn {
    pub name: String,
    pub schema: String,
    pub table: String,
    /// Referencing columns (in `schema.table`).
    pub columns: Vec<String>,
    /// Referenced columns (in the table on screen), same order.
    pub ref_columns: Vec<String>,
}

/// Columns of a `FOREIGN KEY (a, b) REFERENCES …` definition (PostgreSQL /
/// MySQL text) when the constraint did not list them itself.
fn columns_from_definition(def: &str) -> Vec<String> {
    def.strip_prefix("FOREIGN KEY")
        .map(str::trim_start)
        .and_then(|r| r.strip_prefix('('))
        .and_then(|r| r.split(')').next())
        .map(|inner| {
            inner
                .split(',')
                .map(|c| c.trim().trim_matches(['"', '`']).to_owned())
                .filter(|c| !c.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Foreign keys of `t` with a known target and matching column lists.
pub fn outgoing(t: &TableInfo) -> Vec<FkOut> {
    t.constraints
        .iter()
        .filter(|k| k.kind == "f")
        .filter_map(|k| {
            let (ref_schema, ref_table) = k.ref_table.clone()?;
            let columns = if k.columns.is_empty() {
                columns_from_definition(&k.definition)
            } else {
                k.columns.clone()
            };
            (!columns.is_empty() && columns.len() == k.ref_columns.len()).then(|| FkOut {
                name: k.name.clone(),
                columns,
                ref_schema,
                ref_table,
                ref_columns: k.ref_columns.clone(),
            })
        })
        .collect()
}

/// The first foreign key that `col` is part of.
pub fn fk_of_column<'a>(fks: &'a [FkOut], col: &str) -> Option<&'a FkOut> {
    fks.iter().find(|f| f.columns.iter().any(|c| c == col))
}

/// Foreign keys of every table in `tables` that point at `schema.name`
/// (self-references included), sorted by table then key name.
pub fn incoming(tables: &[TableInfo], schema: &str, name: &str) -> Vec<FkIn> {
    let mut out: Vec<FkIn> = tables
        .iter()
        .flat_map(|t| {
            outgoing(t)
                .into_iter()
                .filter(|f| f.ref_schema == schema && f.ref_table == name)
                .map(|f| FkIn {
                    name: f.name,
                    schema: t.schema.clone(),
                    table: t.name.clone(),
                    columns: f.columns,
                    ref_columns: f.ref_columns,
                })
        })
        .collect();
    out.sort_by(|a, b| (&a.schema, &a.table, &a.name).cmp(&(&b.schema, &b.table, &b.name)));
    out
}

/// `col = value` chips for a key; `None` when a key part is NULL (a NULL
/// foreign key points nowhere).
pub fn key_chips(columns: &[String], values: &[Option<String>]) -> Option<Vec<Chip>> {
    if columns.is_empty() || columns.len() != values.len() {
        return None;
    }
    columns
        .iter()
        .zip(values)
        .map(|(c, v)| {
            v.as_ref().map(|v| Chip {
                col: c.clone(),
                op: Op::Eq,
                value: v.clone(),
            })
        })
        .collect()
}

/// Values of `columns` in one row of a page (by column name).
pub fn row_values(page: &Page, row: &[Option<String>], columns: &[String]) -> Vec<Option<String>> {
    columns
        .iter()
        .map(|c| {
            page.columns
                .iter()
                .position(|pc| &pc.name == c)
                .and_then(|i| row.get(i).cloned().flatten())
        })
        .collect()
}

/// `select count(*) from s.t where a = … and b = …` for a referencing table.
pub fn count_sql(d: &dyn Dialect, fk: &FkIn, values: &[Option<String>]) -> Option<String> {
    let chips = key_chips(&fk.columns, values)?;
    let w = crate::view::where_clause_in(d, "", &chips);
    Some(format!(
        "select count(*) from {}.{} where {w}",
        d.quote_ident(&fk.schema),
        d.quote_ident(&fk.table)
    ))
}

// ------------------------------------------------------------ table info

/// What the explorer tooltip shows about a table. `None` = the engine does
/// not keep it (shown as "n/a").
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableStats {
    pub rows: Option<i64>,
    pub bytes: Option<i64>,
    pub analyzed: Option<String>,
    pub vacuumed: Option<String>,
}

/// One row with (row estimate, total bytes, last analyze, last vacuum).
/// `None` when the engine has nothing to ask (SQLite: the estimate comes with
/// the schema, size and maintenance times are not recorded).
pub fn table_stats_sql(d: &dyn Dialect, schema: &str, name: &str) -> Option<String> {
    let (s, n) = (d.literal(Some(schema)), d.literal(Some(name)));
    match d.engine() {
        Engine::Postgres => Some(format!(
            "select case when c.reltuples < 0 then null else c.reltuples::bigint end, \
             pg_total_relation_size(c.oid), \
             to_char(greatest(st.last_analyze, st.last_autoanalyze), 'YYYY-MM-DD HH24:MI'), \
             to_char(greatest(st.last_vacuum, st.last_autovacuum), 'YYYY-MM-DD HH24:MI') \
             from pg_class c join pg_namespace ns on ns.oid = c.relnamespace \
             left join pg_stat_all_tables st on st.relid = c.oid \
             where ns.nspname = {s} and c.relname = {n}"
        )),
        Engine::Mysql => Some(format!(
            "select table_rows, data_length + index_length, null, null \
             from information_schema.tables where table_schema = {s} and table_name = {n}"
        )),
        Engine::Duckdb => Some(format!(
            "select estimated_size, null, null, null from duckdb_tables() \
             where schema_name = {s} and table_name = {n}"
        )),
        Engine::Sqlite => None,
    }
}

/// Read the row of `table_stats_sql`.
pub fn parse_table_stats(page: &Page) -> TableStats {
    let Some(row) = page.rows.first() else {
        return TableStats::default();
    };
    let num = |i: usize| -> Option<i64> {
        row.get(i)
            .and_then(|v| v.parse::<f64>().ok())
            .map(|v| v as i64)
    };
    let text = |i: usize| {
        row.get(i)
            .map(std::borrow::Cow::into_owned)
            .filter(|v| !v.is_empty())
    };
    TableStats {
        rows: num(0),
        bytes: num(1),
        analyzed: text(2),
        vacuumed: text(3),
    }
}

/// `1.2 MB`-style size.
pub fn human_bytes(n: i64) -> String {
    const UNITS: [&str; 5] = ["B", "kB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", UNITS[u])
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// The tooltip lines for a table (estimate from the schema load as a
/// fallback for the row count).
pub fn table_stats_lines(st: &TableStats, schema_estimate: Option<i64>) -> Vec<String> {
    let na = || "n/a".to_owned();
    let rows = st
        .rows
        .or(schema_estimate)
        .map(|n| format!("~{}", with_commas(n)))
        .unwrap_or_else(na);
    vec![
        format!("rows      {rows}"),
        format!("size      {}", st.bytes.map(human_bytes).unwrap_or_else(na)),
        format!("analyzed  {}", st.analyzed.clone().unwrap_or_else(na)),
        format!("vacuumed  {}", st.vacuumed.clone().unwrap_or_else(na)),
    ]
}

fn with_commas(n: i64) -> String {
    let s = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    if n < 0 { format!("-{out}") } else { out }
}

// ------------------------------------------------------------ column stats

/// Above this many rows (estimate) the statistics read a sample.
pub const SAMPLE_ROWS: i64 = 1_000_000;

/// The two queries behind whole-table column statistics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatsPlan {
    /// `count(*), count(col), count(distinct col), min, max`.
    pub agg: String,
    /// Top 5 values with their counts.
    pub top: String,
    /// What was read when not everything ("~10% sample", "first 1,000,000 rows").
    pub sampled: Option<String>,
}

/// `expr` as text in this engine.
pub fn text_cast(d: &dyn Dialect, expr: &str) -> String {
    match d.engine() {
        Engine::Postgres => format!("({expr})::text"),
        Engine::Mysql => format!("cast({expr} as char)"),
        Engine::Sqlite => format!("cast({expr} as text)"),
        Engine::Duckdb => format!("cast({expr} as varchar)"),
    }
}

/// Where the rows come from for the statistics of a result.
pub enum StatsFrom<'a> {
    /// A table opened from the explorer without a filter: sample it in place
    /// when it is big.
    Table {
        schema: &'a str,
        name: &'a str,
        estimate: Option<i64>,
    },
    /// Any other SELECT (filtered table, console result): read at most
    /// `SAMPLE_ROWS` of it.
    Select(&'a str),
}

/// Whole-table statistics of `col` (of kind `kind`).
pub fn stats_plan(d: &dyn Dialect, from: StatsFrom<'_>, col: &str, kind: TypeKind) -> StatsPlan {
    let (from_sql, sampled) = match from {
        StatsFrom::Table {
            schema,
            name,
            estimate,
        } => {
            let q = format!("{}.{}", d.quote_ident(schema), d.quote_ident(name));
            match estimate.filter(|&n| n > SAMPLE_ROWS) {
                Some(n) if d.engine() == Engine::Postgres => {
                    let pct = (SAMPLE_ROWS as f64 * 100.0 / n as f64).clamp(0.01, 100.0);
                    let pct = (pct * 100.0).round() / 100.0;
                    (
                        format!("{q} tablesample system ({pct})"),
                        Some(format!("~{pct}% sample")),
                    )
                }
                Some(_) => (
                    format!("(select * from {q} limit {SAMPLE_ROWS}) s"),
                    Some(format!("first {} rows", with_commas(SAMPLE_ROWS))),
                ),
                None => (q, None),
            }
        }
        StatsFrom::Select(base) => (
            format!(
                "(select * from ({}) s0 limit {SAMPLE_ROWS}) s",
                base.trim().trim_end_matches(';')
            ),
            None,
        ),
    };
    let c = d.quote_ident(col);
    // json has no equality in PostgreSQL and bool no min(): compare as text.
    let t = if matches!(kind, TypeKind::Json | TypeKind::Bool | TypeKind::Bytes) {
        text_cast(d, &c)
    } else {
        c.clone()
    };
    StatsPlan {
        agg: format!(
            "select count(*), count({c}), count(distinct {t}), min({t}), max({t}) from {from_sql}"
        ),
        top: format!(
            "select {t}, count(*) from {from_sql} group by {t} order by 2 desc, 1 limit 5"
        ),
        sampled,
    }
}

/// Results of the two statistics queries.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ColStats {
    pub rows: i64,
    pub non_null: i64,
    pub distinct: i64,
    pub min: Option<String>,
    pub max: Option<String>,
    /// Most common values (NULL included) with counts, most common first.
    pub top: Vec<(Option<String>, i64)>,
}

impl ColStats {
    pub fn nulls(&self) -> i64 {
        self.rows - self.non_null
    }
}

fn int_at(row: crate::model::RowRef<'_>, i: usize) -> i64 {
    row.get(i)
        .and_then(|v| v.parse::<f64>().ok())
        .map(|v| v as i64)
        .unwrap_or(0)
}

/// Fill the aggregate part from the `agg` query's page.
pub fn parse_agg(page: &Page, into: &mut ColStats) {
    if let Some(r) = page.rows.first() {
        into.rows = int_at(r, 0);
        into.non_null = int_at(r, 1);
        into.distinct = int_at(r, 2);
        into.min = r.get(3).map(std::borrow::Cow::into_owned);
        into.max = r.get(4).map(std::borrow::Cow::into_owned);
    }
}

/// Fill the top values from the `top` query's page.
pub fn parse_top(page: &Page, into: &mut ColStats) {
    into.top = page
        .rows
        .iter()
        .map(|r| (r.first().map(std::borrow::Cow::into_owned), int_at(r, 1)))
        .collect();
}

/// Note for a console result that hit the read limit.
pub fn limit_note(st: &ColStats) -> Option<String> {
    (st.rows >= SAMPLE_ROWS).then(|| format!("first {} rows", with_commas(SAMPLE_ROWS)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialect::{mysql::MYSQL, postgres::PG, sqlite::SQLITE};
    use crate::model::{Column, ConstraintInfo};

    /// (columns, (referenced schema, referenced table), referenced columns).
    type FkSpec<'a> = (&'a [&'a str], (&'a str, &'a str), &'a [&'a str]);

    fn table(schema: &str, name: &str, fks: &[FkSpec]) -> TableInfo {
        TableInfo {
            schema: schema.into(),
            name: name.into(),
            kind: "TABLE".into(),
            constraints: fks
                .iter()
                .enumerate()
                .map(|(i, (cols, (rs, rt), rc))| ConstraintInfo {
                    name: format!("{name}_fk{i}"),
                    kind: "f".into(),
                    definition: String::new(),
                    columns: cols.iter().map(|s| s.to_string()).collect(),
                    ref_table: Some((rs.to_string(), rt.to_string())),
                    ref_columns: rc.iter().map(|s| s.to_string()).collect(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    fn page(cols: &[&str], rows: &[&[Option<&str>]]) -> Page {
        Page {
            columns: cols.iter().map(|c| Column::new(*c, "text", &PG)).collect(),
            rows: rows
                .iter()
                .map(|r| r.iter().map(|v| v.map(str::to_owned)).collect())
                .collect::<Vec<Vec<Option<String>>>>()
                .into(),
            offset: 0,
            page_size: 500,
            total: rows.len(),
            precise: true,
        }
    }

    #[test]
    fn outgoing_keys_read_columns_or_the_definition() {
        let mut t = table(
            "shop",
            "orders",
            &[(&["customer_id"], ("shop", "customers"), &["id"])],
        );
        // PostgreSQL-style constraint without a column list: from the text.
        t.constraints.push(ConstraintInfo {
            name: "orders_addr_fk".into(),
            kind: "f".into(),
            definition: "FOREIGN KEY (shipping_address_id) REFERENCES shop.addresses(id)".into(),
            ref_table: Some(("shop".into(), "addresses".into())),
            ref_columns: vec!["id".into()],
            ..Default::default()
        });
        let fks = outgoing(&t);
        assert_eq!(fks.len(), 2);
        assert_eq!(
            fk_of_column(&fks, "shipping_address_id").map(|f| f.ref_table.as_str()),
            Some("addresses")
        );
        assert!(fk_of_column(&fks, "status").is_none());
    }

    #[test]
    fn incoming_keys_list_every_referencing_table_sorted() {
        let tables = vec![
            table(
                "shop",
                "orders",
                &[(&["customer_id"], ("shop", "customers"), &["id"])],
            ),
            table(
                "shop",
                "addresses",
                &[(&["customer_id"], ("shop", "customers"), &["id"])],
            ),
            table("shop", "customers", &[]),
            table(
                "shop",
                "carts",
                &[(&["product_id"], ("shop", "products"), &["id"])],
            ),
        ];
        let inc = incoming(&tables, "shop", "customers");
        let names: Vec<&str> = inc.iter().map(|f| f.table.as_str()).collect();
        assert_eq!(names, ["addresses", "orders"]);
        assert_eq!(inc[0].columns, ["customer_id"]);
    }

    #[test]
    fn key_chips_need_every_part_and_compile_to_where() {
        let cols = vec!["order_id".to_owned(), "line_no".to_owned()];
        assert!(key_chips(&cols, &[Some("7".into()), None]).is_none());
        let chips = key_chips(&cols, &[Some("7".into()), Some("2".into())]).unwrap();
        assert_eq!(
            crate::view::where_clause_in(&PG, "", &chips),
            "order_id = '7' and line_no = '2'"
        );
        let fk = FkIn {
            name: "k".into(),
            schema: "shop".into(),
            table: "order items".into(),
            columns: cols.clone(),
            ref_columns: cols,
        };
        assert_eq!(
            count_sql(&PG, &fk, &[Some("7".into()), Some("2".into())]).unwrap(),
            "select count(*) from shop.\"order items\" where order_id = '7' and line_no = '2'"
        );
    }

    #[test]
    fn row_values_follow_column_names() {
        let p = page(&["id", "customer_id"], &[&[Some("1"), Some("42")]]);
        let v = row_values(
            &p,
            &p.rows.row_vec(0),
            &["customer_id".into(), "nope".into()],
        );
        assert_eq!(v, vec![Some("42".to_owned()), None]);
    }

    #[test]
    fn table_stats_sql_per_engine_and_parse() {
        let pg = table_stats_sql(&PG, "shop", "it's").unwrap();
        assert!(pg.contains("pg_total_relation_size"));
        assert!(pg.contains("'it''s'"));
        assert!(
            table_stats_sql(&MYSQL, "shop", "orders")
                .unwrap()
                .contains("table_rows")
        );
        assert!(table_stats_sql(&SQLITE, "main", "orders").is_none());
        let p = page(
            &["r", "b", "a", "v"],
            &[&[Some("1200"), Some("98304"), Some("2026-12-06 09:30"), None]],
        );
        let st = parse_table_stats(&p);
        assert_eq!(st.rows, Some(1200));
        assert_eq!(st.vacuumed, None);
        let lines = table_stats_lines(&st, None);
        assert_eq!(lines[0], "rows      ~1,200");
        assert_eq!(lines[1], "size      96.0 kB");
        assert_eq!(lines[3], "vacuumed  n/a");
        // No query result: the schema estimate fills in the rows.
        let lines = table_stats_lines(&TableStats::default(), Some(5));
        assert_eq!(lines[0], "rows      ~5");
        assert_eq!(lines[1], "size      n/a");
    }

    #[test]
    fn human_bytes_picks_a_unit() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(8192), "8.0 kB");
        assert_eq!(human_bytes(5 * 1024 * 1024 * 1024), "5.0 GB");
        assert_eq!(human_bytes(300 * 1024 * 1024), "300 MB");
    }

    #[test]
    fn stats_plan_samples_big_tables_per_engine() {
        let small = stats_plan(
            &PG,
            StatsFrom::Table {
                schema: "shop",
                name: "orders",
                estimate: Some(400),
            },
            "status",
            TypeKind::Text,
        );
        assert_eq!(
            small.agg,
            "select count(*), count(status), count(distinct status), min(status), max(status) from shop.orders"
        );
        assert_eq!(
            small.top,
            "select status, count(*) from shop.orders group by status order by 2 desc, 1 limit 5"
        );
        assert_eq!(small.sampled, None);
        let big = stats_plan(
            &PG,
            StatsFrom::Table {
                schema: "s",
                name: "events",
                estimate: Some(50_000_000),
            },
            "kind",
            TypeKind::Text,
        );
        assert!(big.agg.ends_with("from s.events tablesample system (2)"));
        assert_eq!(big.sampled.as_deref(), Some("~2% sample"));
        let my = stats_plan(
            &MYSQL,
            StatsFrom::Table {
                schema: "s",
                name: "events",
                estimate: Some(50_000_000),
            },
            "kind",
            TypeKind::Text,
        );
        assert!(my.agg.contains("(select * from s.events limit 1000000) s"));
        assert_eq!(my.sampled.as_deref(), Some("first 1,000,000 rows"));
    }

    #[test]
    fn stats_plan_casts_json_and_wraps_console_selects() {
        let p = stats_plan(
            &PG,
            StatsFrom::Select("select * from menu where id < 9;"),
            "tags",
            TypeKind::Json,
        );
        assert!(p.agg.contains("count(distinct (tags)::text)"));
        assert!(p.agg.ends_with(
            "from (select * from (select * from menu where id < 9) s0 limit 1000000) s"
        ));
        let s = stats_plan(
            &SQLITE,
            StatsFrom::Select("select 1 as b"),
            "b",
            TypeKind::Bool,
        );
        assert!(s.top.starts_with("select cast(b as text), count(*)"));
    }

    #[test]
    fn stats_pages_parse_into_numbers_and_top_values() {
        let mut st = ColStats::default();
        parse_agg(
            &page(
                &["a", "b", "c", "d", "e"],
                &[&[
                    Some("400"),
                    Some("390"),
                    Some("3"),
                    Some("new"),
                    Some("shipped"),
                ]],
            ),
            &mut st,
        );
        parse_top(
            &page(
                &["v", "n"],
                &[&[Some("new"), Some("134")], &[None, Some("10")]],
            ),
            &mut st,
        );
        assert_eq!((st.rows, st.nulls(), st.distinct), (400, 10, 3));
        assert_eq!(st.max.as_deref(), Some("shipped"));
        assert_eq!(st.top, vec![(Some("new".into()), 134), (None, 10)]);
        assert_eq!(limit_note(&st), None);
    }
}
