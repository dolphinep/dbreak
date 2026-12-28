//! Turn result rows into text: copy-as formats for a cell range (TSV, CSV,
//! JSON, INSERT, Markdown) and the streamed whole-result export (CSV, JSON,
//! SQL INSERT, SQL UPDATE) written page by page by the db worker.

use crate::CoreResult;
use crate::dialect::{Dialect, is_plain_number};
#[cfg(test)]
use crate::model::Page;
use crate::model::{Column, TypeKind};

type Row = [Option<String>];

/// RFC 4180-style CSV: header row, `"` doubled, fields quoted when needed,
/// NULL as an empty field (an empty string is quoted `""` to stay distinct).
#[cfg(test)]
pub fn csv(page: &Page) -> String {
    let v = page.rows.to_vecs();
    csv_rows(&page.columns, v.iter().map(|r| r.as_slice()), true)
}

/// CSV of any rows (header included). `guard` = [`formula_guard`] on every
/// field, header names included.
pub fn csv_rows<'a>(
    columns: &[Column],
    rows: impl Iterator<Item = &'a Row>,
    guard: bool,
) -> String {
    let mut out = csv_header(columns, guard);
    for row in rows {
        out.push_str(&csv_line(row, guard));
    }
    out
}

fn csv_header(columns: &[Column], guard: bool) -> String {
    let header: Vec<String> = columns
        .iter()
        .map(|c| quote(&guarded(&c.name, guard)))
        .collect();
    header.join(",") + "\n"
}

fn csv_line(row: &Row, guard: bool) -> String {
    let fields: Vec<String> = row
        .iter()
        .map(|c| match c {
            None => String::new(),
            Some(v) if v.is_empty() => "\"\"".into(),
            Some(v) => quote(&guarded(v, guard)),
        })
        .collect();
    fields.join(",") + "\n"
}

/// Security audit #21: a spreadsheet that opens a CSV / TSV file (or gets a
/// paste) runs a field that starts with `=`, `+`, `-`, `@`, a tab or a CR as
/// a formula. Such a field gets a leading `'`, which spreadsheets read as
/// "this is text". Leading white space is looked through, and the full-width
/// forms count (some locales read them as formulas); a plain number (`-5`,
/// `+3.2`, `-1e3`) is left as it is.
pub fn formula_guard(v: &str) -> std::borrow::Cow<'_, str> {
    let lead = v.trim_start_matches(' ').chars().next();
    let first = v
        .trim_start_matches(|c: char| c.is_whitespace() || c.is_control() || c == '\u{feff}')
        .chars()
        .next();
    let risky = matches!(lead, Some('\t' | '\r'))
        || matches!(
            first,
            Some('=' | '+' | '-' | '@' | '＝' | '＋' | '－' | '＠')
        );
    if risky && !plain_number(v) {
        std::borrow::Cow::Owned(format!("'{v}"))
    } else {
        std::borrow::Cow::Borrowed(v)
    }
}

fn guarded(v: &str, guard: bool) -> std::borrow::Cow<'_, str> {
    if guard {
        formula_guard(v)
    } else {
        std::borrow::Cow::Borrowed(v)
    }
}

/// An optional sign, digits with an optional fraction, an optional exponent;
/// nothing else (no spaces, `inf` or `NaN`).
fn plain_number(v: &str) -> bool {
    let b = v.as_bytes();
    let mut i = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let digits = |i: &mut usize| {
        let start = *i;
        while b.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i - start
    };
    let mut n = digits(&mut i);
    if b.get(i) == Some(&b'.') {
        i += 1;
        n += digits(&mut i);
    }
    if n == 0 {
        return false;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if digits(&mut i) == 0 {
            return false;
        }
    }
    i == b.len()
}

fn quote(v: &str) -> String {
    if v.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v.to_owned()
    }
}

/// Tab-separated, the format spreadsheets paste: no header, NULL as an empty
/// field and empty text as `""`; values with a tab or newline (or a leading quote) wrapped in quotes.
/// `guard` = [`formula_guard`] on every field.
pub fn tsv<'a>(rows: impl Iterator<Item = &'a Row>, guard: bool) -> String {
    let lines: Vec<String> = rows
        .map(|row| {
            row.iter()
                .map(|c| match c {
                    None => String::new(),
                    Some(v) if v.is_empty() => "\"\"".to_owned(),
                    Some(v) => {
                        let v = guarded(v, guard);
                        if v.contains(['\t', '\n', '\r']) || v.starts_with('"') {
                            format!("\"{}\"", v.replace('"', "\"\""))
                        } else {
                            v.into_owned()
                        }
                    }
                })
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect();
    lines.join("\n")
}

/// JSON array of objects; numbers and booleans are emitted bare, NULL as
/// `null`, everything else as a string (values arrive in text format).
#[cfg(test)]
pub fn json(page: &Page) -> String {
    let v = page.rows.to_vecs();
    json_rows(&page.columns, v.iter().map(|r| r.as_slice()))
}

pub fn json_rows<'a>(columns: &[Column], rows: impl Iterator<Item = &'a Row>) -> String {
    let rows: Vec<String> = rows
        .map(|row| {
            let fields: Vec<String> = fields(columns, row)
                .map(|(k, v)| format!("    {k}: {v}"))
                .collect();
            format!("  {{\n{}\n  }}", fields.join(",\n"))
        })
        .collect();
    if rows.is_empty() {
        return "[]".into();
    }
    format!("[\n{}\n]", rows.join(",\n"))
}

fn json_object(columns: &[Column], row: &Row) -> String {
    let fields: Vec<String> = fields(columns, row)
        .map(|(k, v)| format!("{k}:{v}"))
        .collect();
    format!("{{{}}}", fields.join(","))
}

/// (name, value) of a row as JSON text.
fn fields<'a>(columns: &'a [Column], row: &'a Row) -> impl Iterator<Item = (String, String)> + 'a {
    columns
        .iter()
        .zip(row)
        .map(|(c, v)| (json_text(&c.name), json_cell(v.as_deref(), c)))
}

fn json_text(v: &str) -> String {
    serde_json::Value::from(v).to_string()
}

/// A cell as JSON text. Numbers and JSON documents go out digit for digit:
/// through an `f64` a `numeric` or a large `bigint` would be rounded.
fn json_cell(v: Option<&str>, c: &Column) -> String {
    let Some(v) = v else {
        return "null".into();
    };
    match c.type_name.as_str() {
        "bool" => return (v == "t" || v == "true").to_string(),
        "int2" | "int4" | "int8" | "oid" | "numeric" | "float4" | "float8" if json_number(v) => {
            return v.to_owned();
        }
        _ => {}
    }
    match c.kind {
        TypeKind::Number if json_number(v) => v.to_owned(),
        TypeKind::Json if serde_json::from_str::<serde::de::IgnoredAny>(v).is_ok() => {
            v.trim().to_owned()
        }
        _ => json_text(v),
    }
}

/// Is `v` a number as JSON writes one (no `+1`, `007`, `1.`, `NaN`)?
fn json_number(v: &str) -> bool {
    let digits = v.strip_prefix('-').unwrap_or(v);
    let whole = digits.split(['.', 'e', 'E']).next().unwrap_or("");
    plain_number(v)
        && !v.starts_with('+')
        && !whole.is_empty()
        && (whole == "0" || !whole.starts_with('0'))
        && !v.ends_with('.')
        && !v.contains(".e")
        && !v.contains(".E")
}

/// A value as a SQL literal of `d`: numbers and booleans bare, NULL, bytes
/// in the engine's hex form, else quoted.
pub fn sql_value(d: &dyn Dialect, v: Option<&str>, c: &Column) -> String {
    let Some(v) = v else {
        return "NULL".into();
    };
    match c.kind {
        TypeKind::Number if is_plain_number(v) => v.to_owned(),
        TypeKind::Bool => match v {
            "t" | "true" => "true".into(),
            "f" | "false" => "false".into(),
            v if is_plain_number(v) => v.to_owned(),
            v => d.literal(Some(v)),
        },
        TypeKind::Bytes => match hex_digits(v) {
            Some(h) => d.bytes_literal(h),
            None => d.literal(Some(v)),
        },
        _ => d.literal(Some(v)),
    }
}

/// The digits of `\\xdead` (how every driver shows bytes).
fn hex_digits(v: &str) -> Option<&str> {
    let h = v.strip_prefix("\\x")?;
    (h.len().is_multiple_of(2) && h.bytes().all(|b| b.is_ascii_hexdigit())).then_some(h)
}

/// `table` → `schema.table` with quoting; a dotted name is split first.
fn qualified(d: &dyn Dialect, table: &str) -> String {
    match table.split_once('.') {
        Some((s, t)) => format!("{}.{}", d.quote_ident(s), d.quote_ident(t)),
        None => d.quote_ident(table),
    }
}

/// One `insert into t (…) values (…);` per row.
pub fn insert_statements<'a>(
    d: &dyn Dialect,
    table: &str,
    columns: &[Column],
    rows: impl Iterator<Item = &'a Row>,
) -> String {
    let names: Vec<String> = columns.iter().map(|c| d.quote_ident(&c.name)).collect();
    let head = format!(
        "insert into {} ({}) values (",
        qualified(d, table),
        names.join(", ")
    );
    let mut out = String::new();
    for row in rows {
        let values: Vec<String> = columns
            .iter()
            .zip(row)
            .map(|(c, v)| sql_value(d, v.as_deref(), c))
            .collect();
        out.push_str(&head);
        out.push_str(&values.join(", "));
        out.push_str(");\n");
    }
    out
}

/// X6: `(v1, v2, …)` of the selected cells (distinct, in order; NULLs left
/// out), typed like INSERT values: paste after `where id in`.
pub fn in_list<'a>(
    d: &dyn Dialect,
    columns: &[Column],
    rows: impl Iterator<Item = &'a Row>,
) -> String {
    let mut seen: Vec<String> = Vec::new();
    for row in rows {
        for (c, v) in columns.iter().zip(row) {
            if let Some(v) = v.as_deref() {
                let lit = sql_value(d, Some(v), c);
                if !seen.contains(&lit) {
                    seen.push(lit);
                }
            }
        }
    }
    format!("({})", seen.join(", "))
}

/// X6: a WHERE condition matching each row exactly (`a = 1 and b is
/// null`); several rows are OR-ed, one per line.
pub fn where_clause<'a>(
    d: &dyn Dialect,
    columns: &[Column],
    rows: impl Iterator<Item = &'a Row>,
) -> String {
    let conds: Vec<String> = rows
        .map(|row| {
            columns
                .iter()
                .zip(row)
                .map(|(c, v)| match v.as_deref() {
                    None => format!("{} is null", d.quote_ident(&c.name)),
                    Some(v) => format!("{} = {}", d.quote_ident(&c.name), sql_value(d, Some(v), c)),
                })
                .collect::<Vec<_>>()
                .join(" and ")
        })
        .collect();
    match conds.len() {
        0 => String::new(),
        1 => conds[0].clone(),
        _ => conds
            .iter()
            .map(|c| format!("({c})"))
            .collect::<Vec<_>>()
            .join("\n   or "),
    }
}

/// One `update t set … where key = …;` per row; `keys` are column indices
/// (the primary key). Key columns are not repeated in the SET list.
pub fn update_statements<'a>(
    d: &dyn Dialect,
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
                    d.quote_ident(&c.name),
                    sql_value(d, row.get(i).and_then(Option::as_deref), c)
                )
            })
            .collect();
        let cond: Vec<String> = keys
            .iter()
            .map(|&i| {
                let c = &columns[i];
                match row.get(i).and_then(|v| v.as_deref()) {
                    None => format!("{} is null", d.quote_ident(&c.name)),
                    Some(v) => format!("{} = {}", d.quote_ident(&c.name), sql_value(d, Some(v), c)),
                }
            })
            .collect();
        out.push_str(&format!(
            "update {} set {} where {};\n",
            qualified(d, table),
            set.join(", "),
            cond.join(" and ")
        ));
    }
    out
}

/// GitHub-flavoured Markdown table; numbers right-aligned, `|` escaped,
/// newlines as `<br>`, NULL as `NULL`.
pub fn markdown<'a>(columns: &[Column], rows: impl Iterator<Item = &'a Row>) -> String {
    let esc = markdown_cell;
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
    out + &markdown_rows(rows, "NULL")
}

fn markdown_cell(v: &str) -> String {
    v.replace('|', "\\|")
        .replace("\r\n", "<br>")
        .replace('\n', "<br>")
}

/// The body lines of [`markdown`], NULL written as `null`.
fn markdown_rows<'a>(rows: impl Iterator<Item = &'a Row>, null: &str) -> String {
    let mut out = String::new();
    for row in rows {
        out.push('|');
        for v in row {
            match v {
                Some(v) => out.push_str(&format!(" {} |", markdown_cell(v))),
                None => out.push_str(&format!(" {null} |")),
            }
        }
        out.push('\n');
    }
    out
}

// ------------------------------------------------------------ whole result

/// Format of an export (W1a: the Export dialog; also the streamed
/// whole-result export written page by page by the db worker).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Format {
    Csv,
    Tsv,
    Json,
    /// INSERT statements into this table (`schema.table` or a bare name).
    Insert(String),
    /// UPDATE statements keyed by these columns (the primary key).
    Update {
        table: String,
        keys: Vec<String>,
    },
    Markdown,
    /// Excel workbook (one sheet, header row bold, numbers as numbers).
    Xlsx,
}

impl Format {
    pub fn ext(&self) -> &'static str {
        match self {
            Format::Csv => "csv",
            Format::Tsv => "tsv",
            Format::Json => "json",
            Format::Insert(_) | Format::Update { .. } => "sql",
            Format::Markdown => "md",
            Format::Xlsx => "xlsx",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Format::Csv => "CSV",
            Format::Tsv => "TSV",
            Format::Json => "JSON",
            Format::Insert(_) => "SQL INSERT",
            Format::Update { .. } => "SQL UPDATE",
            Format::Markdown => "Markdown table",
            Format::Xlsx => "Excel (.xlsx)",
        }
    }

    /// SQL statements (can open in a new console).
    pub fn is_sql(&self) -> bool {
        matches!(self, Format::Insert(_) | Format::Update { .. })
    }

    /// Text output (can go to the clipboard).
    pub fn is_text(&self) -> bool {
        !matches!(self, Format::Xlsx)
    }
}

/// Per-format options from the Export dialog. The defaults reproduce the
/// pre-W1a output byte for byte, apart from the formula guard (#21).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    /// CSV field separator (TSV always uses a tab).
    pub delimiter: char,
    /// Column names as the first row (CSV / TSV / Excel).
    pub header: bool,
    /// Quote every CSV / TSV field, not only those that need it.
    pub quote_all: bool,
    /// Text written for NULL (CSV / TSV / Markdown / Excel). Empty = an empty
    /// field ("NULL" in Markdown).
    pub null_as: String,
    /// Columns become rows (`column`, `#1`, `#2`, …). Buffers the rows.
    pub transpose: bool,
    /// CSV / TSV: [`formula_guard`] on every field and column name (on by
    /// default; settings.json `export_formula_guard`).
    pub formula_guard: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            delimiter: ',',
            header: true,
            quote_all: false,
            null_as: String::new(),
            transpose: false,
            formula_guard: true,
        }
    }
}

/// Writes a whole result chunk by chunk (one fetched page at a time), so
/// the file never needs the full result in memory — except Excel and
/// transposed output, which are built in `finish_bytes`.
pub struct Writer {
    /// Whose SQL the statements are written in.
    dialect: &'static dyn Dialect,
    format: Format,
    opts: Options,
    columns: Vec<Column>,
    keys: Vec<usize>,
    rows: usize,
    /// Rows kept for Excel / transpose.
    buffered: Vec<Vec<Option<String>>>,
}

impl Writer {
    /// Start an export with default options; returns the file head.
    pub fn start(
        dialect: &'static dyn Dialect,
        format: Format,
        columns: Vec<Column>,
    ) -> CoreResult<(Self, String)> {
        Self::start_with(dialect, format, Options::default(), columns)
    }

    /// Start an export once the columns are known; returns the file head.
    pub fn start_with(
        dialect: &'static dyn Dialect,
        format: Format,
        opts: Options,
        columns: Vec<Column>,
    ) -> CoreResult<(Self, String)> {
        if opts.transpose && format.is_sql() {
            return Err("SQL statements cannot be transposed".into());
        }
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
        let w = Self {
            dialect,
            format,
            opts,
            columns,
            keys,
            rows: 0,
            buffered: Vec::new(),
        };
        let head = if w.buffers() { String::new() } else { w.head() };
        Ok((w, head))
    }

    fn buffers(&self) -> bool {
        self.opts.transpose || self.format == Format::Xlsx
    }

    fn sep(&self) -> char {
        match self.format {
            Format::Tsv => '\t',
            _ => self.opts.delimiter,
        }
    }

    fn head(&self) -> String {
        match &self.format {
            Format::Csv | Format::Tsv if self.opts.header => {
                let names: Vec<Option<String>> =
                    self.columns.iter().map(|c| Some(c.name.clone())).collect();
                self.delimited(&names)
            }
            Format::Json => "[".to_owned(),
            Format::Markdown => markdown(&self.columns, std::iter::empty()),
            _ => String::new(),
        }
    }

    /// One CSV / TSV line with this writer's separator, quoting and NULL text.
    fn delimited(&self, row: &[Option<String>]) -> String {
        let sep = self.sep();
        let fields: Vec<String> = row
            .iter()
            .map(|c| match c {
                // The user's own text: quoted when it must be, never guarded.
                None if self.opts.null_as.contains([sep, '"', '\n', '\r']) => {
                    format!("\"{}\"", self.opts.null_as.replace('"', "\"\""))
                }
                None => self.opts.null_as.clone(),
                Some(v) if v.is_empty() => "\"\"".into(),
                Some(v) => {
                    let v = guarded(v, self.opts.formula_guard);
                    if self.opts.quote_all || v.contains([sep, '"', '\n', '\r']) {
                        format!("\"{}\"", v.replace('"', "\"\""))
                    } else {
                        v.into_owned()
                    }
                }
            })
            .collect();
        fields.join(&sep.to_string()) + "\n"
    }

    pub fn chunk(&mut self, rows: &[Vec<Option<String>>]) -> String {
        if self.buffers() {
            self.buffered.extend_from_slice(rows);
            self.rows += rows.len();
            return String::new();
        }
        let it = rows.iter().map(|r| r.as_slice());
        let out = match &self.format {
            Format::Csv | Format::Tsv => rows.iter().map(|r| self.delimited(r)).collect(),
            Format::Json => {
                let mut s = String::new();
                for (i, r) in rows.iter().enumerate() {
                    if self.rows + i > 0 {
                        s.push(',');
                    }
                    s.push_str("\n  ");
                    s.push_str(&json_object(&self.columns, r));
                }
                s
            }
            Format::Insert(t) => insert_statements(self.dialect, t, &self.columns, it),
            Format::Update { table, .. } => {
                update_statements(self.dialect, table, &self.columns, &self.keys, it)
            }
            Format::Markdown => {
                let null = if self.opts.null_as.is_empty() {
                    "NULL"
                } else {
                    self.opts.null_as.as_str()
                };
                markdown_rows(it, &markdown_cell(null))
            }
            Format::Xlsx => String::new(),
        };
        self.rows += rows.len();
        out
    }

    /// Tail of a text export (see `finish_bytes` for Excel / transpose).
    pub fn finish(&self) -> String {
        match self.format {
            Format::Json if self.rows > 0 => "\n]\n".into(),
            Format::Json => "]\n".into(),
            _ => String::new(),
        }
    }

    /// Everything still to write: the tail, or the whole buffered file.
    pub fn finish_bytes(&self) -> CoreResult<Vec<u8>> {
        if !self.buffers() {
            return Ok(self.finish().into_bytes());
        }
        let (columns, rows) = if self.opts.transpose {
            transpose(&self.columns, &self.buffered)
        } else {
            (self.columns.clone(), self.buffered.clone())
        };
        if self.format == Format::Xlsx {
            return xlsx(&columns, &rows, &self.opts);
        }
        let opts = Options {
            transpose: false,
            ..self.opts.clone()
        };
        let (mut w, head) = Writer::start_with(self.dialect, self.format.clone(), opts, columns)?;
        let body = w.chunk(&rows);
        Ok((head + &body + &w.finish()).into_bytes())
    }

    pub fn rows(&self) -> usize {
        self.rows
    }
}

/// Whole export of some rows in one go (page / selected rows scope).
pub fn render(
    dialect: &'static dyn Dialect,
    format: &Format,
    opts: &Options,
    columns: &[Column],
    rows: &[Vec<Option<String>>],
) -> CoreResult<Vec<u8>> {
    let (mut w, head) =
        Writer::start_with(dialect, format.clone(), opts.clone(), columns.to_vec())?;
    let mut out = head.into_bytes();
    out.extend_from_slice(w.chunk(rows).as_bytes());
    out.extend(w.finish_bytes()?);
    Ok(out)
}

/// Columns become rows: (`column`, `#1`, `#2`, …), every value as text.
fn transpose(
    columns: &[Column],
    rows: &[Vec<Option<String>>],
) -> (Vec<Column>, Vec<Vec<Option<String>>>) {
    let text = |name: String| Column {
        name,
        type_name: "text".into(),
        kind: TypeKind::Text,
    };
    let mut cols = vec![text("column".into())];
    cols.extend((1..=rows.len()).map(|i| text(format!("#{i}"))));
    let out = columns
        .iter()
        .enumerate()
        .map(|(ci, c)| {
            let mut r = vec![Some(c.name.clone())];
            r.extend(rows.iter().map(|row| row.get(ci).cloned().flatten()));
            r
        })
        .collect();
    (cols, out)
}

/// Significant digits of a number, zeros at either end left out
/// (`-0.001200` has 2).
fn digits_of(v: &str) -> usize {
    let m = v.split(['e', 'E']).next().unwrap_or("");
    let d: String = m.chars().filter(char::is_ascii_digit).collect();
    let d = d.trim_start_matches('0');
    d.trim_end_matches('0').len()
}

/// One worksheet: bold header row (when `opts.header`), numbers as numbers,
/// NULL as `opts.null_as` (blank when empty).
fn xlsx(columns: &[Column], rows: &[Vec<Option<String>>], opts: &Options) -> CoreResult<Vec<u8>> {
    use rust_xlsxwriter::{Format as XFormat, Workbook};
    let err = |e: rust_xlsxwriter::XlsxError| crate::CoreError::Msg(e.to_string());
    let mut book = Workbook::new();
    let sheet = book.add_worksheet();
    let bold = XFormat::new().set_bold();
    let mut r0: u32 = 0;
    if opts.header {
        for (c, col) in columns.iter().enumerate() {
            sheet
                .write_string_with_format(0, c as u16, &col.name, &bold)
                .map_err(err)?;
        }
        r0 = 1;
    }
    for (i, row) in rows.iter().enumerate() {
        let r = r0 + i as u32;
        for (c, v) in row.iter().enumerate() {
            let c16 = c as u16;
            match v {
                None if opts.null_as.is_empty() => {}
                None => {
                    sheet.write_string(r, c16, &opts.null_as).map_err(err)?;
                }
                Some(v) => {
                    let number = columns
                        .get(c)
                        .is_some_and(|col| col.kind == TypeKind::Number);
                    match v.parse::<f64>() {
                        // Excel keeps 15 digits: a longer number is text.
                        Ok(n) if number && n.is_finite() && digits_of(v) <= 15 => {
                            sheet.write_number(r, c16, n).map_err(err)?;
                        }
                        _ => {
                            sheet.write_string(r, c16, v).map_err(err)?;
                        }
                    }
                }
            }
        }
    }
    book.save_to_buffer().map_err(err)
}

pub use crate::home::label as home_label;

/// `<dir>/<name>-<timestamp>.<ext>` for a new export file (`dir`: the save
/// folder, `crate::env::export_dir()` in the app).
pub fn file_path(dir: &std::path::Path, name: &str, ext: &str) -> std::path::PathBuf {
    let safe: String = name
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .take(40)
        .collect();
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
    dir.join(format!("{safe}-{stamp}.{ext}"))
}

/// Write an export file, creating its folder first.
pub fn write_file(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_null_text_never_touches_a_value() {
        let row = [Some("a NULL |".to_owned()), None];
        assert_eq!(
            markdown_rows(std::iter::once(row.as_slice()), "-"),
            "| a NULL \\| | - |\n"
        );
    }
    use crate::model::Column;

    fn page() -> Page {
        Page {
            columns: vec![
                Column::new("id", "int4", &crate::dialect::postgres::PG),
                Column::new("name", "text", &crate::dialect::postgres::PG),
                Column::new("tags", "jsonb", &crate::dialect::postgres::PG),
            ],
            rows: vec![
                vec![
                    Some("1".into()),
                    Some("a,b".into()),
                    Some("{\"n\":1}".into()),
                ],
                vec![Some("2".into()), None, Some("".into())],
            ]
            .into(),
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
        assert!(j.contains("\"tags\": {\"n\":1}"), "{j}");
    }

    fn rows(p: &Page) -> Vec<Vec<Option<String>>> {
        p.rows.to_vecs()
    }

    #[test]
    fn x6_in_list_and_where_clause() {
        let p = page();
        let ids = &p.columns[..1];
        let one: Vec<Vec<Option<String>>> = p
            .rows
            .iter()
            .map(|r| vec![r.get(0).map(std::borrow::Cow::into_owned)])
            .collect();
        assert_eq!(
            in_list(
                &crate::dialect::postgres::PG,
                ids,
                one.iter().map(Vec::as_slice)
            ),
            "(1, 2)"
        );
        let names = &p.columns[1..2];
        let col: Vec<Vec<Option<String>>> = p
            .rows
            .iter()
            .map(|r| vec![r.get(1).map(std::borrow::Cow::into_owned)])
            .collect();
        // NULL is left out of an IN list; text is quoted.
        assert_eq!(
            in_list(
                &crate::dialect::postgres::PG,
                names,
                col.iter().map(Vec::as_slice)
            ),
            "('a,b')"
        );
        let w = where_clause(
            &crate::dialect::postgres::PG,
            &p.columns[..2],
            rows(&p).iter().map(Vec::as_slice).take(1),
        );
        assert_eq!(w, "id = 1 and name = 'a,b'");
        let w = where_clause(
            &crate::dialect::postgres::PG,
            &p.columns[..2],
            rows(&p).iter().map(Vec::as_slice),
        );
        assert_eq!(
            w,
            "(id = 1 and name = 'a,b')\n   or (id = 2 and name is null)"
        );
    }

    #[test]
    fn formula_guard_prefixes_formula_text_but_not_numbers() {
        for v in [
            "=1+1",
            "+cmd",
            "-x",
            "@SUM(A1)",
            "\tx",
            "\rx",
            "  =HYPERLINK(1)",
            "\n=1+1",
            "\u{b}=1",
            "\u{a0}=1",
            "\u{feff}@x",
            "＝1+1",
            "-",
            "+-1",
        ] {
            assert_eq!(formula_guard(v), format!("'{v}"), "{v:?}");
        }
        for v in [
            "-5", "+3.2", "-1e3", "-.5", "1-2", "a=b", "", "'=x", "plain",
        ] {
            assert_eq!(formula_guard(v), v, "{v:?}");
        }
    }

    #[test]
    fn csv_tsv_and_copies_guard_formulas_unless_switched_off() {
        let columns = vec![
            Column::new("=name", "text", &crate::dialect::postgres::PG),
            Column::new("n", "int4", &crate::dialect::postgres::PG),
        ];
        let rows = vec![vec![Some("=cmd|' /C calc'!A0".into()), Some("-5".into())]];
        let out = |f: &Format, o: &Options| {
            String::from_utf8(render(&crate::dialect::postgres::PG, f, o, &columns, &rows).unwrap())
                .unwrap()
        };
        assert_eq!(
            out(&Format::Csv, &Options::default()),
            "'=name,n\n'=cmd|' /C calc'!A0,-5\n"
        );
        assert_eq!(
            out(&Format::Tsv, &Options::default()),
            "'=name\tn\n'=cmd|' /C calc'!A0\t-5\n"
        );
        let off = Options {
            formula_guard: false,
            ..Options::default()
        };
        assert_eq!(out(&Format::Csv, &off), "=name,n\n=cmd|' /C calc'!A0,-5\n");
        let it = || rows.iter().map(Vec::as_slice);
        assert_eq!(tsv(it(), true), "'=cmd|' /C calc'!A0\t-5");
        assert_eq!(tsv(it(), false), "=cmd|' /C calc'!A0\t-5");
        assert_eq!(
            csv_rows(&columns, it(), true),
            "'=name,n\n'=cmd|' /C calc'!A0,-5\n"
        );
    }

    #[test]
    fn tsv_has_no_header_and_quotes_tabs() {
        let mut p = page();
        p.rows.set(0, 1, Some("a\tb".into()));
        assert_eq!(
            tsv(rows(&p).iter().map(Vec::as_slice), true),
            "1\t\"a\tb\"\t{\"n\":1}\n2\t\t\"\""
        );
    }

    #[test]
    fn insert_statements_type_their_literals() {
        let p = page();
        assert_eq!(
            insert_statements(
                &crate::dialect::postgres::PG,
                "public.menu",
                &p.columns,
                rows(&p).iter().map(Vec::as_slice)
            ),
            "insert into public.menu (id, name, tags) values (1, 'a,b', '{\"n\":1}');\n\
             insert into public.menu (id, name, tags) values (2, NULL, '');\n"
        );
        let d = &crate::dialect::postgres::PG;
        let lit = |v, ty| sql_value(d, Some(v), &Column::new("x", ty, d));
        assert_eq!(lit("t", "bool"), "true");
        assert_eq!(lit("NaN?", "numeric"), "'NaN?'");
        assert_eq!(lit("it's", "text"), "'it''s'");
    }

    #[test]
    fn sql_export_is_written_in_the_sources_own_dialect() {
        use crate::dialect::dialect;
        use crate::model::Engine;
        let row = [vec![Some("a\\b's".to_owned())]];
        let insert = |e: Engine| {
            let d = dialect(e);
            let cols = [Column::new("order", "text", d)];
            insert_statements(d, "my table", &cols, row.iter().map(Vec::as_slice))
        };
        // MySQL: backticks, and a backslash escapes inside a string.
        assert_eq!(
            insert(Engine::Mysql),
            "insert into `my table` (`order`) values ('a\\\\b''s');\n"
        );
        assert_eq!(
            insert(Engine::Postgres),
            "insert into \"my table\" (\"order\") values (E'a\\\\b''s');\n"
        );
    }

    #[test]
    fn json_export_keeps_every_digit() {
        let d = &crate::dialect::postgres::PG;
        let cols = [
            Column::new("n", "numeric", d),
            Column::new("id", "int8", d),
            Column::new("doc", "json", d),
        ];
        let page = Page {
            columns: cols.to_vec(),
            rows: vec![vec![
                Some("12345678901234567890.123456789".into()),
                Some("9007199254740993".into()),
                Some("{\"a\":\n 1.10}".into()),
            ]]
            .into(),
            offset: 0,
            page_size: 1,
            total: 1,
            precise: true,
        };
        let row = &rows(&page)[0];
        let got: Vec<String> = fields(&cols, row).map(|(_, v)| v).collect();
        assert_eq!(got[0], "12345678901234567890.123456789");
        assert_eq!(got[1], "9007199254740993");
        assert!(got[2].contains("1.10"), "{}", got[2]);
    }

    #[test]
    fn long_numbers_do_not_fit_an_xlsx_number() {
        assert_eq!(digits_of("9007199254740993"), 16);
        assert_eq!(digits_of("-0.001200"), 2);
        assert_eq!(digits_of("1500000000000000000000"), 2);
    }

    #[test]
    fn update_statements_key_on_the_primary_key() {
        let p = page();
        assert_eq!(
            update_statements(
                &crate::dialect::postgres::PG,
                "My Table",
                &p.columns,
                &[0],
                rows(&p).iter().map(Vec::as_slice).take(1)
            ),
            "update \"My Table\" set name = 'a,b', tags = '{\"n\":1}' where id = 1;\n"
        );
    }

    #[test]
    fn markdown_escapes_pipes_and_aligns_numbers() {
        let mut p = page();
        p.rows.set(0, 1, Some("x|y\nz".into()));
        let md = markdown(&p.columns, rows(&p).iter().map(Vec::as_slice));
        assert_eq!(
            md,
            "| id | name | tags |\n| ---: | --- | --- |\n| 1 | x\\|y<br>z | {\"n\":1} |\n| 2 | NULL |  |\n"
        );
    }

    #[test]
    fn streamed_json_and_csv_match_the_one_shot_formats() {
        let p = page();
        let (mut w, head) = Writer::start(
            &crate::dialect::postgres::PG,
            Format::Csv,
            p.columns.clone(),
        )
        .unwrap();
        let body = head
            + &w.chunk(&p.rows.to_vecs()[..1])
            + &w.chunk(&p.rows.to_vecs()[1..])
            + &w.finish();
        assert_eq!(body, csv(&p));
        let (mut w, head) = Writer::start(
            &crate::dialect::postgres::PG,
            Format::Json,
            p.columns.clone(),
        )
        .unwrap();
        let body = head
            + &w.chunk(&p.rows.to_vecs()[..1])
            + &w.chunk(&p.rows.to_vecs()[1..])
            + &w.finish();
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        let expected: serde_json::Value = serde_json::from_str(&json(&p)).unwrap();
        assert_eq!(parsed, expected);
        assert_eq!(w.rows(), 2);
        let (w, head) = Writer::start(
            &crate::dialect::postgres::PG,
            Format::Json,
            p.columns.clone(),
        )
        .unwrap();
        assert_eq!(head + &w.finish(), "[]\n");
    }

    #[test]
    fn update_export_needs_its_key_in_the_result() {
        let p = page();
        let f = Format::Update {
            table: "menu".into(),
            keys: vec!["nope".into()],
        };
        assert!(Writer::start(&crate::dialect::postgres::PG, f, p.columns.clone()).is_err());
        let f = Format::Update {
            table: "menu".into(),
            keys: vec!["id".into()],
        };
        let (mut w, _) =
            Writer::start(&crate::dialect::postgres::PG, f, p.columns.clone()).unwrap();
        assert!(
            w.chunk(&p.rows.to_vecs()[1..])
                .starts_with("update menu set name = NULL")
        );
    }

    #[test]
    fn options_change_the_delimiter_quoting_and_nulls() {
        let p = page();
        let o = Options {
            delimiter: ';',
            quote_all: true,
            null_as: "NULL".into(),
            ..Options::default()
        };
        let out = String::from_utf8(
            render(
                &crate::dialect::postgres::PG,
                &Format::Csv,
                &o,
                &p.columns,
                &p.rows.to_vecs(),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            out,
            "\"id\";\"name\";\"tags\"\n\"1\";\"a,b\";\"{\"\"n\"\":1}\"\n\"2\";NULL;\"\"\n"
        );
        let o = Options {
            header: false,
            ..Options::default()
        };
        let out = String::from_utf8(
            render(
                &crate::dialect::postgres::PG,
                &Format::Tsv,
                &o,
                &p.columns,
                &p.rows.to_vecs(),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(out, "1\ta,b\t\"{\"\"n\"\":1}\"\n2\t\t\"\"\n");
    }

    #[test]
    fn default_options_match_the_old_csv() {
        let p = page();
        let out = render(
            &crate::dialect::postgres::PG,
            &Format::Csv,
            &Options::default(),
            &p.columns,
            &p.rows.to_vecs(),
        )
        .unwrap();
        assert_eq!(String::from_utf8(out).unwrap(), csv(&p));
    }

    #[test]
    fn transpose_turns_columns_into_rows() {
        let p = page();
        let o = Options {
            transpose: true,
            ..Options::default()
        };
        let out = String::from_utf8(
            render(
                &crate::dialect::postgres::PG,
                &Format::Csv,
                &o,
                &p.columns,
                &p.rows.to_vecs(),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            out,
            "column,#1,#2\nid,1,2\nname,\"a,b\",\ntags,\"{\"\"n\"\":1}\",\"\"\n"
        );
        assert!(
            render(
                &crate::dialect::postgres::PG,
                &Format::Insert("t".into()),
                &o,
                &p.columns,
                &p.rows.to_vecs()
            )
            .is_err()
        );
    }

    #[test]
    fn markdown_streams_with_one_header() {
        let p = page();
        let (mut w, head) = Writer::start_with(
            &crate::dialect::postgres::PG,
            Format::Markdown,
            Options::default(),
            p.columns.clone(),
        )
        .unwrap();
        let body = head
            + &w.chunk(&p.rows.to_vecs()[..1])
            + &w.chunk(&p.rows.to_vecs()[1..])
            + &w.finish();
        assert_eq!(
            body,
            markdown(&p.columns, rows(&p).iter().map(Vec::as_slice))
        );
    }

    #[test]
    fn xlsx_is_a_zip_workbook() {
        let p = page();
        let bytes = render(
            &crate::dialect::postgres::PG,
            &Format::Xlsx,
            &Options::default(),
            &p.columns,
            &p.rows.to_vecs(),
        )
        .unwrap();
        assert_eq!(&bytes[..2], b"PK");
        assert!(bytes.len() > 1000);
    }
}
