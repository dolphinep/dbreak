//! Turn result rows into text: copy-as formats for a cell range (TSV, CSV,
//! JSON, INSERT, Markdown) and the streamed whole-result export (CSV, JSON,
//! SQL INSERT, SQL UPDATE) written page by page by the db worker.

use crate::driver::{Column, Page, TypeKind};
use crate::sql::quote_ident;

type Row = [Option<String>];

/// RFC 4180-style CSV: header row, `"` doubled, fields quoted when needed,
/// NULL as an empty field (an empty string is quoted `""` to stay distinct).
pub fn csv(page: &Page) -> String {
    csv_rows(&page.columns, page.rows.iter().map(|r| r.as_slice()))
}

/// CSV of any rows (header included).
pub fn csv_rows<'a>(columns: &[Column], rows: impl Iterator<Item = &'a Row>) -> String {
    let mut out = csv_header(columns);
    for row in rows {
        out.push_str(&csv_line(row));
    }
    out
}

fn csv_header(columns: &[Column]) -> String {
    let header: Vec<String> = columns.iter().map(|c| quote(&c.name)).collect();
    header.join(",") + "\n"
}

fn csv_line(row: &Row) -> String {
    let fields: Vec<String> = row
        .iter()
        .map(|c| match c {
            None => String::new(),
            Some(v) if v.is_empty() => "\"\"".into(),
            Some(v) => quote(v),
        })
        .collect();
    fields.join(",") + "\n"
}

fn quote(v: &str) -> String {
    if v.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v.to_owned()
    }
}

/// Tab-separated, the format spreadsheets paste: no header, NULL as an empty
/// field; values with a tab or newline (or a leading quote) wrapped in quotes.
pub fn tsv<'a>(rows: impl Iterator<Item = &'a Row>) -> String {
    let lines: Vec<String> = rows
        .map(|row| {
            row.iter()
                .map(|c| match c {
                    None => String::new(),
                    Some(v) if v.contains(['\t', '\n', '\r']) || v.starts_with('"') => {
                        format!("\"{}\"", v.replace('"', "\"\""))
                    }
                    Some(v) => v.clone(),
                })
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect();
    lines.join("\n")
}

/// JSON array of objects; numbers and booleans are emitted bare, NULL as
/// `null`, everything else as a string (values arrive in text format).
pub fn json(page: &Page) -> String {
    json_rows(&page.columns, page.rows.iter().map(|r| r.as_slice()))
}

pub fn json_rows<'a>(columns: &[Column], rows: impl Iterator<Item = &'a Row>) -> String {
    let rows: Vec<serde_json::Value> = rows.map(|row| json_object(columns, row)).collect();
    serde_json::to_string_pretty(&rows).unwrap_or_default()
}

fn json_object(columns: &[Column], row: &Row) -> serde_json::Value {
    let obj: serde_json::Map<String, serde_json::Value> = columns
        .iter()
        .zip(row)
        .map(|(c, v)| (c.name.clone(), cell(v.as_deref(), c)))
        .collect();
    serde_json::Value::Object(obj)
}

fn cell(v: Option<&str>, c: &Column) -> serde_json::Value {
    let Some(v) = v else {
        return serde_json::Value::Null;
    };
    match c.type_name.as_str() {
        "int2" | "int4" | "int8" | "oid" => v
            .parse::<i64>()
            .ok()
            .map(serde_json::Value::from)
            .unwrap_or_else(|| serde_json::Value::String(v.to_owned())),
        "numeric" | "float4" | "float8" => v
            .parse::<f64>()
            .ok()
            .and_then(serde_json::Number::from_f64)
            .map(serde_json::Value::Number)
            .unwrap_or_else(|| serde_json::Value::String(v.to_owned())),
        "bool" => serde_json::Value::Bool(v == "t" || v == "true"),
        "json" | "jsonb" => {
            serde_json::from_str(v).unwrap_or_else(|_| serde_json::Value::String(v.to_owned()))
        }
        // Other engines' type names: go by the dialect's kind.
        _ => match c.kind {
            TypeKind::Number => v
                .parse::<i64>()
                .ok()
                .map(serde_json::Value::from)
                .or_else(|| {
                    v.parse::<f64>()
                        .ok()
                        .and_then(serde_json::Number::from_f64)
                        .map(serde_json::Value::Number)
                })
                .unwrap_or_else(|| serde_json::Value::String(v.to_owned())),
            TypeKind::Json => {
                serde_json::from_str(v).unwrap_or_else(|_| serde_json::Value::String(v.to_owned()))
            }
            _ => serde_json::Value::String(v.to_owned()),
        },
    }
}

/// A value as a SQL literal: numbers and booleans bare, NULL, else quoted.
pub fn sql_value(v: Option<&str>, type_name: &str) -> String {
    let Some(v) = v else {
        return "NULL".into();
    };
    match type_name {
        "int2" | "int4" | "int8" | "oid" | "float4" | "float8" | "numeric"
            if v.parse::<f64>().is_ok() =>
        {
            v.to_owned()
        }
        "bool" => match v {
            "t" | "true" => "true".into(),
            "f" | "false" => "false".into(),
            _ => crate::sql::literal(Some(v)),
        },
        _ => crate::sql::literal(Some(v)),
    }
}

/// `table` → `schema.table` with quoting; a dotted name is split first.
fn qualified(table: &str) -> String {
    match table.split_once('.') {
        Some((s, t)) => format!("{}.{}", quote_ident(s), quote_ident(t)),
        None => quote_ident(table),
    }
}

/// One `insert into t (…) values (…);` per row.
pub fn insert_statements<'a>(
    table: &str,
    columns: &[Column],
    rows: impl Iterator<Item = &'a Row>,
) -> String {
    let names: Vec<String> = columns.iter().map(|c| quote_ident(&c.name)).collect();
    let head = format!(
        "insert into {} ({}) values (",
        qualified(table),
        names.join(", ")
    );
    let mut out = String::new();
    for row in rows {
        let values: Vec<String> = columns
            .iter()
            .zip(row)
            .map(|(c, v)| sql_value(v.as_deref(), &c.type_name))
            .collect();
        out.push_str(&head);
        out.push_str(&values.join(", "));
        out.push_str(");\n");
    }
    out
}

/// One `update t set … where key = …;` per row; `keys` are column indices
/// (the primary key). Key columns are not repeated in the SET list.
pub fn update_statements<'a>(
    table: &str,
    columns: &[Column],
    keys: &[usize],
    rows: impl Iterator<Item = &'a Row>,
) -> String {
    let mut out = String::new();
    for row in rows {
        let set: Vec<String> = columns
            .iter()
            .enumerate()
            .filter(|(i, _)| !keys.contains(i))
            .map(|(i, c)| {
                format!(
                    "{} = {}",
                    quote_ident(&c.name),
                    sql_value(row.get(i).cloned().flatten().as_deref(), &c.type_name)
                )
            })
            .collect();
        let cond: Vec<String> = keys
            .iter()
            .map(|&i| {
                let c = &columns[i];
                match row.get(i).and_then(|v| v.as_deref()) {
                    None => format!("{} is null", quote_ident(&c.name)),
                    Some(v) => format!(
                        "{} = {}",
                        quote_ident(&c.name),
                        sql_value(Some(v), &c.type_name)
                    ),
                }
            })
            .collect();
        out.push_str(&format!(
            "update {} set {} where {};\n",
            qualified(table),
            set.join(", "),
            cond.join(" and ")
        ));
    }
    out
}

/// GitHub-flavoured Markdown table; numbers right-aligned, `|` escaped,
/// newlines as `<br>`, NULL as `NULL`.
pub fn markdown<'a>(columns: &[Column], rows: impl Iterator<Item = &'a Row>) -> String {
    let esc = |v: &str| {
        v.replace('|', "\\|")
            .replace("\r\n", "<br>")
            .replace('\n', "<br>")
    };
    let mut out = String::from("|");
    for c in columns {
        out.push_str(&format!(" {} |", esc(&c.name)));
    }
    out.push_str("\n|");
    for c in columns {
        let right = c.kind == TypeKind::Number;
        out.push_str(if right { " ---: |" } else { " --- |" });
    }
    out.push('\n');
    for row in rows {
        out.push('|');
        for v in row {
            match v {
                Some(v) => out.push_str(&format!(" {} |", esc(v))),
                None => out.push_str(" NULL |"),
            }
        }
        out.push('\n');
    }
    out
}

// ------------------------------------------------------------ whole result

/// Format of a streamed whole-result export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Format {
    Csv,
    Json,
    /// INSERT statements into this table (`schema.table` or a bare name).
    Insert(String),
    /// UPDATE statements keyed by these columns (the primary key).
    Update {
        table: String,
        keys: Vec<String>,
    },
}

impl Format {
    pub fn ext(&self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Json => "json",
            Format::Insert(_) | Format::Update { .. } => "sql",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Format::Csv => "CSV",
            Format::Json => "JSON",
            Format::Insert(_) => "SQL INSERT",
            Format::Update { .. } => "SQL UPDATE",
        }
    }
}

/// Writes a whole result chunk by chunk (one fetched page at a time), so
/// the file never needs the full result in memory.
pub struct Writer {
    format: Format,
    columns: Vec<Column>,
    keys: Vec<usize>,
    rows: usize,
}

impl Writer {
    /// Start an export once the columns are known; returns the file head.
    pub fn start(format: Format, columns: Vec<Column>) -> Result<(Self, String), String> {
        let keys: Vec<usize> = match &format {
            Format::Update { keys, .. } => {
                if keys.is_empty() {
                    return Err("SQL UPDATE needs a primary key".into());
                }
                keys.iter()
                    .map(|k| {
                        columns
                            .iter()
                            .position(|c| &c.name == k)
                            .ok_or_else(|| format!("key column {k} is not in the result"))
                    })
                    .collect::<Result<_, _>>()?
            }
            _ => Vec::new(),
        };
        let head = match &format {
            Format::Csv => csv_header(&columns),
            Format::Json => "[".to_owned(),
            Format::Insert(_) | Format::Update { .. } => String::new(),
        };
        Ok((
            Self {
                format,
                columns,
                keys,
                rows: 0,
            },
            head,
        ))
    }

    pub fn chunk(&mut self, rows: &[Vec<Option<String>>]) -> String {
        let it = rows.iter().map(|r| r.as_slice());
        let out = match &self.format {
            Format::Csv => rows.iter().map(|r| csv_line(r)).collect(),
            Format::Json => {
                let mut s = String::new();
                for (i, r) in rows.iter().enumerate() {
                    if self.rows + i > 0 {
                        s.push(',');
                    }
                    s.push_str("\n  ");
                    s.push_str(&json_object(&self.columns, r).to_string());
                }
                s
            }
            Format::Insert(t) => insert_statements(t, &self.columns, it),
            Format::Update { table, .. } => update_statements(table, &self.columns, &self.keys, it),
        };
        self.rows += rows.len();
        out
    }

    pub fn finish(&self) -> String {
        match self.format {
            Format::Json if self.rows > 0 => "\n]\n".into(),
            Format::Json => "]\n".into(),
            _ => String::new(),
        }
    }

    pub fn rows(&self) -> usize {
        self.rows
    }
}

/// Folder for saved files: `$DATAFASTZ_EXPORT_DIR`, else `~/Downloads`.
pub fn save_dir() -> std::path::PathBuf {
    if let Some(d) = std::env::var_os("DATAFASTZ_EXPORT_DIR") {
        return d.into();
    }
    std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_default()
        .join("Downloads")
}

/// The save folder for display, with the home folder as `~`.
pub fn save_dir_label() -> String {
    let dir = save_dir().display().to_string();
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && dir.starts_with(&home) => {
            format!("~{}", &dir[home.len()..])
        }
        _ => dir,
    }
}

/// `<dir>/<name>-<timestamp>.<ext>` for a new export file.
pub fn file_path(name: &str, ext: &str) -> std::path::PathBuf {
    let safe: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .take(40)
        .collect();
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    save_dir().join(format!("{safe}-{stamp}.{ext}"))
}

/// Where "Save" puts files: `~/Downloads/<name>-<timestamp>.<ext>`.
pub fn save(name: &str, ext: &str, body: &str) -> std::io::Result<std::path::PathBuf> {
    let path = file_path(name, ext);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, body)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::Column;

    fn page() -> Page {
        Page {
            columns: vec![
                Column::new("id", "int4", &crate::driver::postgres::PG),
                Column::new("name", "text", &crate::driver::postgres::PG),
                Column::new("tags", "jsonb", &crate::driver::postgres::PG),
            ],
            rows: vec![
                vec![
                    Some("1".into()),
                    Some("a,b".into()),
                    Some("{\"n\":1}".into()),
                ],
                vec![Some("2".into()), None, Some("".into())],
            ],
            offset: 0,
            page_size: 500,
            total: 2,
            precise: true,
        }
    }

    #[test]
    fn csv_quotes_commas_and_keeps_null_distinct_from_empty() {
        let c = csv(&page());
        assert_eq!(c, "id,name,tags\n1,\"a,b\",\"{\"\"n\"\":1}\"\n2,,\"\"\n");
    }

    #[test]
    fn json_types_numbers_nulls_and_nested_json() {
        let j = json(&page());
        assert!(j.contains("\"id\": 1,"));
        assert!(j.contains("\"name\": null"));
        assert!(j.contains("\"n\": 1"));
    }

    fn rows(p: &Page) -> impl Iterator<Item = &[Option<String>]> {
        p.rows.iter().map(|r| r.as_slice())
    }

    #[test]
    fn tsv_has_no_header_and_quotes_tabs() {
        let mut p = page();
        p.rows[0][1] = Some("a\tb".into());
        assert_eq!(tsv(rows(&p)), "1\t\"a\tb\"\t{\"n\":1}\n2\t\t");
    }

    #[test]
    fn insert_statements_type_their_literals() {
        let p = page();
        assert_eq!(
            insert_statements("public.menu", &p.columns, rows(&p)),
            "insert into public.menu (id, name, tags) values (1, 'a,b', '{\"n\":1}');\n\
             insert into public.menu (id, name, tags) values (2, NULL, '');\n"
        );
        assert_eq!(sql_value(Some("t"), "bool"), "true");
        assert_eq!(sql_value(Some("NaN?"), "numeric"), "'NaN?'");
        assert_eq!(sql_value(Some("it's"), "text"), "'it''s'");
    }

    #[test]
    fn update_statements_key_on_the_primary_key() {
        let p = page();
        assert_eq!(
            update_statements("My Table", &p.columns, &[0], rows(&p).take(1)),
            "update \"My Table\" set name = 'a,b', tags = '{\"n\":1}' where id = 1;\n"
        );
    }

    #[test]
    fn markdown_escapes_pipes_and_aligns_numbers() {
        let mut p = page();
        p.rows[0][1] = Some("x|y\nz".into());
        let md = markdown(&p.columns, rows(&p));
        assert_eq!(
            md,
            "| id | name | tags |\n| ---: | --- | --- |\n| 1 | x\\|y<br>z | {\"n\":1} |\n| 2 | NULL |  |\n"
        );
    }

    #[test]
    fn streamed_json_and_csv_match_the_one_shot_formats() {
        let p = page();
        let (mut w, head) = Writer::start(Format::Csv, p.columns.clone()).unwrap();
        let body = head + &w.chunk(&p.rows[..1]) + &w.chunk(&p.rows[1..]) + &w.finish();
        assert_eq!(body, csv(&p));
        let (mut w, head) = Writer::start(Format::Json, p.columns.clone()).unwrap();
        let body = head + &w.chunk(&p.rows[..1]) + &w.chunk(&p.rows[1..]) + &w.finish();
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        let expected: serde_json::Value = serde_json::from_str(&json(&p)).unwrap();
        assert_eq!(parsed, expected);
        assert_eq!(w.rows(), 2);
        let (w, head) = Writer::start(Format::Json, p.columns.clone()).unwrap();
        assert_eq!(head + &w.finish(), "[]\n");
    }

    #[test]
    fn update_export_needs_its_key_in_the_result() {
        let p = page();
        let f = Format::Update {
            table: "menu".into(),
            keys: vec!["nope".into()],
        };
        assert!(Writer::start(f, p.columns.clone()).is_err());
        let f = Format::Update {
            table: "menu".into(),
            keys: vec!["id".into()],
        };
        let (mut w, _) = Writer::start(f, p.columns.clone()).unwrap();
        assert!(
            w.chunk(&p.rows[1..])
                .starts_with("update menu set name = NULL")
        );
    }
}
