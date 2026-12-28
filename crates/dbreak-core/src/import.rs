//! W2c: Import from CSV, the pure part. Reading a file's text (UTF-8, BOM
//! stripped), sniffing the delimiter / quote / header row, a quote-aware
//! parser, per-column type guesses from a sample, and the SQL an import
//! sends: `CREATE TABLE` for a new table, `TRUNCATE` / `DELETE` when asked,
//! then either batched multi-row `INSERT`s with bind parameters or the CSV
//! text of a PostgreSQL `COPY … FROM STDIN`. No I/O except [`read_text`];
//! the driver worker runs the plan (`driver::Request::Import`).

use std::path::{Path, PathBuf};

use crate::dialect::Dialect;
use crate::model::{Engine, TypeKind};

// ------------------------------------------------------------------ text

/// File text as UTF-8 without a byte-order mark. Invalid UTF-8 is decoded
/// lossily and flagged (`true`), so the dialog can warn.
pub fn decode(bytes: &[u8]) -> (String, bool) {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(s) => (s.to_owned(), false),
        Err(_) => (String::from_utf8_lossy(bytes).into_owned(), true),
    }
}

/// Read `path` (at most `limit` bytes when given) and decode it. A cut
/// sample ends at its last full line.
pub fn read_text(path: &Path, limit: Option<usize>) -> std::io::Result<(String, bool, bool)> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    let cut = match limit {
        Some(n) => {
            f.by_ref().take(n as u64 + 1).read_to_end(&mut buf)?;
            if buf.len() > n {
                buf.truncate(n);
                if let Some(end) = buf.iter().rposition(|&b| b == b'\n') {
                    buf.truncate(end + 1);
                }
                true
            } else {
                false
            }
        }
        None => {
            f.read_to_end(&mut buf)?;
            false
        }
    };
    let (text, lossy) = decode(&buf);
    Ok((text, lossy, cut))
}

/// The whole file for an import run, refused when it is over `cap` bytes
/// (S5b #22 / #26: the run holds the text, its records and the COPY chunks
/// in memory at once). Callers pass
/// [`MAX_CSV_IMPORT_BYTES`](crate::limits::MAX_CSV_IMPORT_BYTES).
pub fn read_for_import(path: &Path, cap: u64) -> Result<String, String> {
    crate::limits::check_file_size(path, "CSV file", cap)?;
    let limit = usize::try_from(cap).unwrap_or(usize::MAX);
    let (text, _, cut) = read_text(path, Some(limit)).map_err(|e| e.to_string())?;
    if cut {
        return Err(crate::limits::too_big("CSV file", cap + 1, cap));
    }
    Ok(text)
}

// ------------------------------------------------------------------ parse

/// How the file is split into fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsvOptions {
    pub delimiter: char,
    pub quote: char,
    pub header: bool,
    /// A cell equal to this (after trimming nothing) is NULL. Empty by
    /// default: an empty cell is NULL.
    pub null_text: String,
}

impl Default for CsvOptions {
    fn default() -> Self {
        Self {
            delimiter: ',',
            quote: '"',
            header: true,
            null_text: String::new(),
        }
    }
}

/// Split CSV text into records: quoted fields may hold the delimiter,
/// doubled quotes and line breaks; `\r\n` and `\n` both end a record; a
/// blank line is skipped. `max` stops after that many records.
pub fn parse(text: &str, delimiter: char, quote: char, max: Option<usize>) -> Vec<Vec<String>> {
    let mut records: Vec<Vec<String>> = Vec::new();
    let mut record: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    // The field had an opening quote (so an empty "" is still a field).
    let mut quoted = false;
    let mut chars = text.chars().peekable();
    let end_record = |record: &mut Vec<String>, records: &mut Vec<Vec<String>>, quoted: bool| {
        let blank = record.len() == 1 && record[0].is_empty() && !quoted;
        if !blank {
            records.push(std::mem::take(record));
        } else {
            record.clear();
        }
    };
    while let Some(c) = chars.next() {
        if max.is_some_and(|m| records.len() >= m) {
            return records;
        }
        if in_quotes {
            if c == quote {
                if chars.peek() == Some(&quote) {
                    field.push(quote);
                    chars.next();
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
            continue;
        }
        if c == quote && field.is_empty() && !quoted {
            in_quotes = true;
            quoted = true;
        } else if c == delimiter {
            record.push(std::mem::take(&mut field));
            quoted = false;
        } else if c == '\r' && chars.peek() == Some(&'\n') {
            // handled by the '\n'
        } else if c == '\n' {
            record.push(std::mem::take(&mut field));
            end_record(&mut record, &mut records, quoted);
            quoted = false;
        } else {
            field.push(c);
        }
    }
    if !field.is_empty() || quoted || !record.is_empty() {
        record.push(field);
        end_record(&mut record, &mut records, quoted);
    }
    if let Some(m) = max {
        records.truncate(m);
    }
    records
}

/// Delimiters the sniffer tries, in order of preference on a tie.
pub const DELIMITERS: [char; 4] = [',', ';', '\t', '|'];

/// What [`sniff`] found in a sample.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sniffed {
    pub delimiter: char,
    pub quote: char,
    pub header: bool,
}

/// Guess delimiter, quote character and header row from the first lines.
///
/// Delimiter: the candidate whose records most often have the same field
/// count (> 1) as the first record; ties go to more fields, then to the
/// order of [`DELIMITERS`]. Quote: `'` only when fields open with it more
/// often than with `"`. Header: see [`looks_like_header`].
pub fn sniff(text: &str) -> Sniffed {
    let sample: String = text.lines().take(50).collect::<Vec<_>>().join("\n");
    let quote = {
        let opens = |q: char| {
            DELIMITERS
                .iter()
                .map(|d| sample.matches(&format!("{d}{q}")).count())
                .sum::<usize>()
                + sample.lines().filter(|l| l.starts_with(q)).count()
        };
        if opens('\'') > opens('"') { '\'' } else { '"' }
    };
    let mut best = (',', 0usize, 0usize);
    for d in DELIMITERS {
        let recs = parse(&sample, d, quote, Some(30));
        let Some(first) = recs.first() else {
            continue;
        };
        let n = first.len();
        if n < 2 {
            continue;
        }
        let same = recs.iter().filter(|r| r.len() == n).count();
        if (same, n) > (best.1, best.2) {
            best = (d, same, n);
        }
    }
    let delimiter = best.0;
    let recs = parse(&sample, delimiter, quote, Some(30));
    Sniffed {
        delimiter,
        quote,
        header: looks_like_header(&recs),
    }
}

/// The first record is a header when its cells are all non-empty, distinct
/// and none of them is a number, date or boolean — and either there is no
/// data below it or some column below it is not text (a header of names
/// over a column of numbers), or every cell is identifier-like.
pub fn looks_like_header(recs: &[Vec<String>]) -> bool {
    let Some(first) = recs.first() else {
        return false;
    };
    let mut seen = std::collections::HashSet::new();
    let names_ok = first.iter().all(|c| {
        let c = c.trim();
        !c.is_empty() && seen.insert(c.to_lowercase()) && value_kind(c) == Guess::Text
    });
    if !names_ok {
        return false;
    }
    let rest = &recs[1..];
    if rest.is_empty() {
        return true;
    }
    let typed_below = (0..first.len()).any(|i| {
        let g = guess_column(rest.iter().filter_map(|r| r.get(i).map(String::as_str)), "");
        g.guess != Guess::Text
    });
    let identifiers = first.iter().all(|c| {
        c.trim()
            .chars()
            .all(|ch| ch.is_alphanumeric() || ch == '_' || ch == ' ')
    });
    typed_below || identifiers
}

// ------------------------------------------------------------------ types

/// A column's guessed type, from the narrowest to text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Guess {
    Bool,
    Int,
    BigInt,
    Float,
    Date,
    Timestamp,
    /// A timestamp with an offset (`+07:00`, `Z`).
    TimestampTz,
    Text,
}

impl Guess {
    pub fn label(self) -> &'static str {
        match self {
            Guess::Bool => "bool",
            Guess::Int => "int",
            Guess::BigInt => "bigint",
            Guess::Float => "float",
            Guess::Date => "date",
            Guess::Timestamp => "timestamp",
            Guess::TimestampTz => "timestamp with time zone",
            Guess::Text => "text",
        }
    }
}

const TRUE_WORDS: [&str; 4] = ["true", "t", "yes", "y"];
const FALSE_WORDS: [&str; 4] = ["false", "f", "no", "n"];

fn is_bool(v: &str) -> bool {
    let l = v.to_ascii_lowercase();
    TRUE_WORDS.contains(&l.as_str()) || FALSE_WORDS.contains(&l.as_str())
}

/// Integers without leading zeros ("007" is a code, kept as text).
fn int_value(v: &str) -> Option<i64> {
    let digits = v.strip_prefix(['-', '+']).unwrap_or(v);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if digits.len() > 1 && digits.starts_with('0') {
        return None;
    }
    v.parse::<i64>().ok()
}

fn is_float(v: &str) -> bool {
    let body = v.strip_prefix(['-', '+']).unwrap_or(v);
    let int_part = body.split(['.', 'e', 'E']).next().unwrap_or("");
    if int_part.len() > 1 && int_part.starts_with('0') {
        return false;
    }
    body.chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit() || c == '.')
        && body
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '-' | '+'))
        && v.parse::<f64>().is_ok_and(f64::is_finite)
}

fn digits(s: &str, n: usize) -> bool {
    s.len() == n && s.bytes().all(|b| b.is_ascii_digit())
}

/// `YYYY-MM-DD` with a plausible month and day.
fn is_date(v: &str) -> bool {
    let p: Vec<&str> = v.split('-').collect();
    p.len() == 3
        && digits(p[0], 4)
        && digits(p[1], 2)
        && digits(p[2], 2)
        && (1..=12).contains(&p[1].parse::<u32>().unwrap_or(0))
        && (1..=31).contains(&p[2].parse::<u32>().unwrap_or(0))
}

/// `YYYY-MM-DD[ T]HH:MM[:SS[.fff]][Z|±HH[:MM]]`.
fn is_timestamp(v: &str) -> bool {
    if v.len() < 16 || !v.is_ascii() || !is_date(&v[..10]) {
        return false;
    }
    let sep = v.as_bytes()[10];
    if sep != b' ' && sep != b'T' {
        return false;
    }
    let mut rest = &v[11..];
    if let Some(r) = rest.strip_suffix('Z') {
        rest = r;
    } else if let Some(i) = rest.rfind(['+', '-']).filter(|&i| i >= 5) {
        let off = &rest[i + 1..];
        let ok = digits(off, 2) || digits(off, 4) || (off.len() == 5 && &off[2..3] == ":");
        if !ok {
            return false;
        }
        rest = &rest[..i];
    }
    let (time, frac) = match rest.split_once('.') {
        Some((t, f)) => (t, Some(f)),
        None => (rest, None),
    };
    if frac.is_some_and(|f| f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit())) {
        return false;
    }
    let t: Vec<&str> = time.split(':').collect();
    (t.len() == 2 || t.len() == 3)
        && t.iter().all(|x| digits(x, 2))
        && t[0].parse::<u32>().unwrap_or(99) < 24
        && t[1].parse::<u32>().unwrap_or(99) < 60
}

/// The narrowest kind of one non-null value.
pub fn value_kind(v: &str) -> Guess {
    if let Some(i) = int_value(v) {
        return if i32::try_from(i).is_ok() {
            Guess::Int
        } else {
            Guess::BigInt
        };
    }
    if is_float(v) {
        return Guess::Float;
    }
    if is_bool(v) {
        return Guess::Bool;
    }
    if is_date(v) {
        return Guess::Date;
    }
    if is_timestamp(v) {
        // Behind the date, only an offset has a sign or a `Z`.
        return if v[11..].contains(['+', '-', 'Z']) {
            Guess::TimestampTz
        } else {
            Guess::Timestamp
        };
    }
    Guess::Text
}

/// What the sample says about one column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnGuess {
    pub guess: Guess,
    pub nullable: bool,
    /// Longest value, in characters.
    pub max_len: usize,
}

/// Merge the kinds of a column's values: ints widen to bigint and float,
/// dates to timestamps; anything else mixed is text. Values equal to
/// `null_text` (and empty cells) are NULL.
pub fn guess_column<'a>(values: impl Iterator<Item = &'a str>, null_text: &str) -> ColumnGuess {
    let mut guess: Option<Guess> = None;
    let mut nullable = false;
    let mut max_len = 0;
    for v in values {
        if v.is_empty() || v == null_text {
            nullable = true;
            continue;
        }
        max_len = max_len.max(v.chars().count());
        let k = value_kind(v);
        guess = Some(match (guess, k) {
            (None, k) => k,
            (Some(a), b) if a == b => a,
            (Some(a), b) => {
                let (lo, hi) = if a < b { (a, b) } else { (b, a) };
                match (lo, hi) {
                    (Guess::Int, Guess::BigInt | Guess::Float) => hi,
                    (Guess::BigInt, Guess::Float) => Guess::Float,
                    (Guess::Date, Guess::Timestamp | Guess::TimestampTz)
                    | (Guess::Timestamp, Guess::TimestampTz) => hi,
                    // "1" / "0" next to true/false stays text: ambiguous.
                    _ => Guess::Text,
                }
            }
        });
    }
    ColumnGuess {
        guess: guess.unwrap_or(Guess::Text),
        nullable,
        max_len,
    }
}

/// The column type a new table gets for a guess, per engine.
pub fn sql_type(engine: Engine, g: &ColumnGuess) -> String {
    let s = match (engine, g.guess) {
        (Engine::Postgres, Guess::Bool) => "boolean",
        (Engine::Postgres, Guess::Int) => "integer",
        (Engine::Postgres, Guess::BigInt) => "bigint",
        (Engine::Postgres, Guess::Float) => "numeric",
        (Engine::Postgres, Guess::Date) => "date",
        (Engine::Postgres, Guess::Timestamp) => "timestamp",
        // A plain `timestamp` drops the offset without a word.
        (Engine::Postgres, Guess::TimestampTz) => "timestamptz",
        (Engine::Postgres, Guess::Text) => "text",
        (Engine::Mysql, Guess::Bool) => "boolean",
        (Engine::Mysql, Guess::Int) => "int",
        (Engine::Mysql, Guess::BigInt) => "bigint",
        (Engine::Mysql, Guess::Float) => "double",
        (Engine::Mysql, Guess::Date) => "date",
        (Engine::Mysql, Guess::Timestamp | Guess::TimestampTz) => "datetime(6)",
        (Engine::Mysql, Guess::Text) => {
            return if g.max_len <= 255 {
                "varchar(255)".into()
            } else {
                "text".into()
            };
        }
        (Engine::Sqlite, Guess::Bool | Guess::Int | Guess::BigInt) => "INTEGER",
        (Engine::Sqlite, Guess::Float) => "REAL",
        (Engine::Sqlite, Guess::Date) => "DATE",
        (Engine::Sqlite, Guess::Timestamp | Guess::TimestampTz) => "TIMESTAMP",
        (Engine::Sqlite, Guess::Text) => "TEXT",
        (Engine::Duckdb, Guess::Bool) => "BOOLEAN",
        (Engine::Duckdb, Guess::Int) => "INTEGER",
        (Engine::Duckdb, Guess::BigInt) => "BIGINT",
        (Engine::Duckdb, Guess::Float) => "DOUBLE",
        (Engine::Duckdb, Guess::Date) => "DATE",
        (Engine::Duckdb, Guess::Timestamp) => "TIMESTAMP",
        (Engine::Duckdb, Guess::TimestampTz) => "TIMESTAMPTZ",
        (Engine::Duckdb, Guess::Text) => "VARCHAR",
    };
    s.to_owned()
}

/// Types offered in the mapping grid for a new table.
pub fn type_choices(engine: Engine) -> &'static [&'static str] {
    match engine {
        Engine::Postgres => &[
            "integer",
            "bigint",
            "numeric",
            "double precision",
            "boolean",
            "date",
            "timestamp",
            "timestamptz",
            "text",
            "varchar(255)",
            "jsonb",
        ],
        Engine::Mysql => &[
            "int",
            "bigint",
            "decimal(18,4)",
            "double",
            "boolean",
            "date",
            "datetime(6)",
            "varchar(255)",
            "text",
            "json",
        ],
        Engine::Sqlite => &[
            "INTEGER",
            "REAL",
            "NUMERIC",
            "DATE",
            "TIMESTAMP",
            "TEXT",
            "BLOB",
        ],
        Engine::Duckdb => &[
            "INTEGER",
            "BIGINT",
            "DECIMAL(18,4)",
            "DOUBLE",
            "BOOLEAN",
            "DATE",
            "TIMESTAMP",
            "TIMESTAMPTZ",
            "VARCHAR",
            "JSON",
        ],
    }
}

/// A cell as the server should get it: NULL for the null text / empty
/// cell, booleans as `1` / `0` where the engine stores them as integers.
pub fn cell_value(v: &str, null_text: &str, guess: Guess, engine: Engine) -> Option<String> {
    if v.is_empty() || v == null_text {
        return None;
    }
    if guess == Guess::Bool && engine != Engine::Postgres {
        let l = v.to_ascii_lowercase();
        if TRUE_WORDS.contains(&l.as_str()) {
            return Some("1".into());
        }
        if FALSE_WORDS.contains(&l.as_str()) {
            return Some("0".into());
        }
    }
    Some(v.to_owned())
}

/// A file column name as a table column name: trimmed, `col<N>` when empty.
pub fn column_name(header: Option<&str>, index: usize) -> String {
    match header.map(str::trim).filter(|h| !h.is_empty()) {
        Some(h) => h.to_owned(),
        None => format!("col{}", index + 1),
    }
}

/// A table name from a file name: lower case, anything but letters,
/// digits and `_` becomes `_`, never starting with a digit.
pub fn table_name_for(path: &Path) -> String {
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut s: String = stem
        .chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_lowercase().next().unwrap_or(c)
            } else {
                '_'
            }
        })
        .collect();
    while s.contains("__") {
        s = s.replace("__", "_");
    }
    let s = s.trim_matches('_').to_owned();
    match s.chars().next() {
        None => "imported".into(),
        Some(c) if c.is_ascii_digit() => format!("t_{s}"),
        Some(_) => s,
    }
}

// ------------------------------------------------------------------ plan

/// One column the import writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Index of the column in the file.
    pub file_col: usize,
    /// Column in the table.
    pub name: String,
    /// Its SQL type (new table: what CREATE TABLE says; existing table:
    /// the column's type, for the PostgreSQL parameter cast).
    pub type_name: String,
    /// The guess of the file column (decides boolean conversion).
    pub guess: Guess,
    pub nullable: bool,
}

/// Everything the worker needs to run an import.
#[derive(Debug, Clone)]
pub struct Job {
    pub path: PathBuf,
    pub csv: CsvOptions,
    pub engine: Engine,
    /// `schema.table`, quoted for the dialect.
    pub table: String,
    pub columns: Vec<Target>,
    /// CREATE TABLE / TRUNCATE, run first in the same transaction.
    pub prelude: Vec<String>,
    /// Use `COPY … FROM STDIN` where the driver has it.
    pub copy: bool,
    pub batch_rows: usize,
}

/// Rows per INSERT for `cols` columns: `want`, capped so one statement
/// stays under the engine's bind-parameter limit.
pub fn batch_size(engine: Engine, cols: usize, want: usize) -> usize {
    let limit = match engine {
        // u16 parameter count in the wire protocols.
        Engine::Postgres | Engine::Mysql => 65_000,
        // SQLITE_MAX_VARIABLE_NUMBER (32766 since 3.32).
        Engine::Sqlite => 32_000,
        // DuckDB has no hard limit; big statements only bind slowly.
        Engine::Duckdb => 32_000,
    };
    (limit / cols.max(1)).clamp(1, want.max(1))
}

/// `create table … (…)` for a new table.
pub fn create_table_sql(d: &dyn Dialect, table: &str, cols: &[Target]) -> String {
    let body: Vec<String> = cols
        .iter()
        .map(|c| {
            let null = if c.nullable { "" } else { " not null" };
            format!("    {} {}{null}", d.quote_ident(&c.name), c.type_name)
        })
        .collect();
    format!("create table {table} (\n{}\n)", body.join(",\n"))
}

/// `truncate table …`; `delete from …` on SQLite (has no TRUNCATE) and on
/// MySQL, where TRUNCATE commits at once and a failed import could not
/// bring the old rows back (review H6).
pub fn truncate_sql(engine: Engine, table: &str) -> String {
    match engine {
        Engine::Sqlite | Engine::Mysql => format!("delete from {table}"),
        _ => format!("truncate table {table}"),
    }
}

/// One multi-row INSERT for `rows` with its parameters (row-major). On
/// PostgreSQL every placeholder carries a cast to the column type, since
/// parameters are sent as text.
pub fn insert_sql(d: &dyn Dialect, table: &str, cols: &[Target], rows: usize) -> String {
    let names: Vec<String> = cols.iter().map(|c| d.quote_ident(&c.name)).collect();
    let pg = d.engine() == Engine::Postgres;
    let mut n = 0usize;
    let tuples: Vec<String> = (0..rows)
        .map(|_| {
            let ph: Vec<String> = cols
                .iter()
                .map(|c| {
                    n += 1;
                    if pg && !c.type_name.is_empty() {
                        format!("{}::{}", d.placeholder(n), cast_type(&c.type_name))
                    } else {
                        d.placeholder(n)
                    }
                })
                .collect();
            format!("({})", ph.join(", "))
        })
        .collect();
    format!(
        "insert into {table} ({}) values {}",
        names.join(", "),
        tuples.join(", ")
    )
}

/// The type of a parameter's cast. Without the length of a character type:
/// an explicit cast to `varchar(5)` cuts a longer value silently, storing it
/// in the column is an error.
fn cast_type(ty: &str) -> String {
    let base = ty.split('(').next().unwrap_or(ty).trim();
    match base.to_ascii_lowercase().as_str() {
        "varchar" | "character varying" | "char" | "character" | "bpchar" if ty.contains('(') => {
            format!(
                "varchar{}",
                if ty.trim_end().ends_with("[]") {
                    "[]"
                } else {
                    ""
                }
            )
        }
        _ => ty.to_owned(),
    }
}

/// The parameters of one record for `cols`.
pub fn record_params(rec: &[String], cols: &[Target], job: &Job) -> Vec<Option<String>> {
    let d = crate::dialect::dialect(job.engine);
    cols.iter()
        .map(|c| {
            // `Y` / `N` of a text column are words, not booleans.
            let guess = match d.kind_of(&c.type_name) {
                TypeKind::Bool | TypeKind::Number => c.guess,
                _ if c.guess == Guess::Bool => Guess::Text,
                _ => c.guess,
            };
            let v = rec.get(c.file_col).map(String::as_str).unwrap_or("");
            cell_value(v, &job.csv.null_text, guess, job.engine)
        })
        .collect()
}

/// `copy … from stdin` matching [`copy_chunk`]'s text.
pub fn copy_sql(d: &dyn Dialect, table: &str, cols: &[Target]) -> String {
    let names: Vec<String> = cols.iter().map(|c| d.quote_ident(&c.name)).collect();
    format!(
        "copy {table} ({}) from stdin with (format csv, null '\\N')",
        names.join(", ")
    )
}

/// Records as COPY CSV text: every value quoted, NULL as an unquoted `\N`
/// (so a cell holding the text `\N` stays text).
pub fn copy_chunk(recs: &[Vec<String>], cols: &[Target], job: &Job) -> Vec<u8> {
    let mut out = String::new();
    for rec in recs {
        let line: Vec<String> = record_params(rec, cols, job)
            .into_iter()
            .map(|v| match v {
                None => "\\N".to_owned(),
                Some(s) => format!("\"{}\"", s.replace('"', "\"\"")),
            })
            .collect();
        out.push_str(&line.join(","));
        out.push('\n');
    }
    out.into_bytes()
}

/// The data records of a whole file (header row dropped).
pub fn data_records(text: &str, csv: &CsvOptions) -> Vec<Vec<String>> {
    let mut recs = parse(text, csv.delimiter, csv.quote, None);
    if csv.header && !recs.is_empty() {
        recs.remove(0);
    }
    recs
}

/// The first statements of an import for the confirmation dialog.
pub fn preview_sql(d: &dyn Dialect, job: &Job, rows: usize) -> String {
    let mut s: Vec<String> = job.prelude.iter().map(|p| format!("{p};")).collect();
    if job.copy && job.engine == Engine::Postgres {
        s.push(format!(
            "{};  -- {rows} rows",
            copy_sql(d, &job.table, &job.columns)
        ));
    } else {
        let per = batch_size(job.engine, job.columns.len(), job.batch_rows);
        s.push(format!(
            "{};  -- {} statement{} for {rows} rows",
            insert_sql(d, &job.table, &job.columns, 1),
            rows.div_ceil(per).max(1),
            if rows.div_ceil(per) <= 1 { "" } else { "s" }
        ));
    }
    s.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_run_refuses_a_file_over_the_cap() {
        let dir = std::env::temp_dir().join(format!("dbreak-s5b-csv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("big.csv");
        std::fs::write(&p, "a,b\n1,2\n".repeat(1000)).unwrap();
        let e = read_for_import(&p, 1024).unwrap_err();
        assert!(e.contains("limit"), "{e}");
        assert!(read_for_import(&p, 1 << 20).unwrap().starts_with("a,b\n"));
        std::fs::remove_dir_all(&dir).ok();
    }
    use crate::dialect::dialect;

    const SAMPLE: &str = "id,name,price,in_stock,added\n\
                          1,ข้าวไข่เจียว,45.5,true,2026-12-01\n\
                          2,\"Toast, butter\",39,false,2026-12-02\n\
                          3,,52.25,yes,\n";

    #[test]
    fn bom_is_stripped_and_bad_bytes_flagged() {
        let (s, lossy) = decode(b"\xEF\xBB\xBFa,b\n");
        assert_eq!(s, "a,b\n");
        assert!(!lossy);
        let (_, lossy) = decode(b"a,\xFF\n");
        assert!(lossy);
    }

    #[test]
    fn parser_handles_quotes_newlines_and_crlf() {
        let r = parse(
            "a,\"b,c\",\"say \"\"hi\"\"\"\r\n1,\"two\nlines\",\r\n\n",
            ',',
            '"',
            None,
        );
        assert_eq!(
            r,
            vec![
                vec!["a".to_owned(), "b,c".into(), "say \"hi\"".into()],
                vec!["1".into(), "two\nlines".into(), "".into()],
            ]
        );
        assert_eq!(parse("x\ny\nz", ',', '"', Some(2)).len(), 2);
        // An empty quoted field is still a field.
        assert_eq!(parse("\"\"", ',', '"', None), vec![vec![String::new()]]);
    }

    #[test]
    fn sniffer_finds_delimiter_quote_and_header() {
        let s = sniff(SAMPLE);
        assert_eq!((s.delimiter, s.quote, s.header), (',', '"', true));
        let s = sniff("1;2,5;x\n3;4,5;y\n");
        assert_eq!(s.delimiter, ';');
        assert!(!s.header);
        assert_eq!(sniff("a\tb\n1\t2\n").delimiter, '\t');
        assert_eq!(sniff("a|b|c\n1|2|3\n").delimiter, '|');
        assert_eq!(sniff("'a b',c\n'x, y',1\n").quote, '\'');
    }

    #[test]
    fn header_needs_distinct_text_names() {
        let rows = |t: &str| parse(t, ',', '"', None);
        assert!(looks_like_header(&rows("name,city\nAnn,Bangkok\n")));
        assert!(!looks_like_header(&rows("1,2\n3,4\n")));
        assert!(!looks_like_header(&rows("a,a\n1,2\n")));
        assert!(!looks_like_header(&rows("a,\n1,2\n")));
    }

    #[test]
    fn value_kinds() {
        assert_eq!(value_kind("42"), Guess::Int);
        assert_eq!(value_kind("-7"), Guess::Int);
        assert_eq!(value_kind("9000000000"), Guess::BigInt);
        assert_eq!(value_kind("007"), Guess::Text);
        assert_eq!(value_kind("3.14"), Guess::Float);
        assert_eq!(value_kind("1e3"), Guess::Float);
        assert_eq!(value_kind("1,234"), Guess::Text);
        assert_eq!(value_kind("TRUE"), Guess::Bool);
        assert_eq!(value_kind("no"), Guess::Bool);
        assert_eq!(value_kind("2026-12-06"), Guess::Date);
        assert_eq!(value_kind("2026-13-06"), Guess::Text);
        assert_eq!(value_kind("2026-12-06 08:30"), Guess::Timestamp);
        assert_eq!(value_kind("2026-12-06T08:30:00.123Z"), Guess::TimestampTz);
        assert_eq!(value_kind("2026-12-06T08:30:00+07:00"), Guess::TimestampTz);
        assert_eq!(value_kind("2026-12-06 25:00"), Guess::Text);
        assert_eq!(value_kind("ข้าว"), Guess::Text);
        // Longer than a timestamp, multi-byte at byte 10: no slicing panic.
        assert_eq!(value_kind("ข้าวไข่เจียวหมูสับ"), Guess::Text);
        assert_eq!(value_kind("inf"), Guess::Text);
    }

    #[test]
    fn column_guesses_widen_and_track_nulls() {
        let g = guess_column(["1", "2", ""].into_iter(), "");
        assert_eq!((g.guess, g.nullable), (Guess::Int, true));
        assert_eq!(
            guess_column(["1", "2.5"].into_iter(), "").guess,
            Guess::Float
        );
        assert_eq!(
            guess_column(["2026-01-01", "2026-01-01 10:00"].into_iter(), "").guess,
            Guess::Timestamp
        );
        assert_eq!(
            guess_column(["1", "yes"].into_iter(), "").guess,
            Guess::Text
        );
        let g = guess_column(["NULL", "ข้าวไข่เจียว"].into_iter(), "NULL");
        assert_eq!((g.guess, g.nullable, g.max_len), (Guess::Text, true, 12));
        assert_eq!(guess_column(std::iter::empty(), "").guess, Guess::Text);
    }

    #[test]
    fn types_per_engine() {
        let g = |guess, max_len| ColumnGuess {
            guess,
            nullable: false,
            max_len,
        };
        assert_eq!(sql_type(Engine::Postgres, &g(Guess::Float, 4)), "numeric");
        assert_eq!(sql_type(Engine::Mysql, &g(Guess::Text, 20)), "varchar(255)");
        assert_eq!(sql_type(Engine::Mysql, &g(Guess::Text, 300)), "text");
        assert_eq!(sql_type(Engine::Sqlite, &g(Guess::Bool, 4)), "INTEGER");
        assert_eq!(
            cell_value("Yes", "", Guess::Bool, Engine::Mysql).as_deref(),
            Some("1")
        );
        assert_eq!(
            cell_value("Yes", "", Guess::Bool, Engine::Postgres).as_deref(),
            Some("Yes")
        );
        assert_eq!(
            cell_value("NULL", "NULL", Guess::Text, Engine::Sqlite),
            None
        );
        assert_eq!(cell_value("", "NULL", Guess::Text, Engine::Sqlite), None);
    }

    fn job(engine: Engine) -> Job {
        let t = |i, n: &str, ty: &str, guess| Target {
            file_col: i,
            name: n.into(),
            type_name: ty.into(),
            guess,
            nullable: true,
        };
        Job {
            path: PathBuf::from("x.csv"),
            csv: CsvOptions::default(),
            engine,
            table: "public.menu_import".into(),
            columns: vec![
                t(0, "id", "integer", Guess::Int),
                t(1, "ชื่อ", "text", Guess::Text),
                t(3, "in_stock", "boolean", Guess::Bool),
            ],
            prelude: Vec::new(),
            copy: false,
            batch_rows: 500,
        }
    }

    #[test]
    fn statements_for_postgres_cast_every_parameter() {
        let j = job(Engine::Postgres);
        let d = dialect(Engine::Postgres);
        assert_eq!(
            insert_sql(d, &j.table, &j.columns, 2),
            "insert into public.menu_import (id, \"ชื่อ\", in_stock) values \
             ($1::integer, $2::text, $3::boolean), ($4::integer, $5::text, $6::boolean)"
        );
        let create = create_table_sql(d, &j.table, &j.columns[..1]);
        assert_eq!(
            create,
            "create table public.menu_import (\n    id integer\n)"
        );
        assert_eq!(
            copy_sql(d, &j.table, &j.columns),
            "copy public.menu_import (id, \"ชื่อ\", in_stock) from stdin with (format csv, null '\\N')"
        );
    }

    #[test]
    fn statements_for_mysql_and_sqlite_use_plain_placeholders() {
        let j = job(Engine::Mysql);
        let sql = insert_sql(dialect(Engine::Mysql), &j.table, &j.columns, 1);
        assert!(sql.ends_with("values (?, ?, ?)"), "{sql}");
        assert_eq!(truncate_sql(Engine::Sqlite, "main.t"), "delete from main.t");
        assert_eq!(truncate_sql(Engine::Mysql, "db.t"), "delete from db.t");
        assert_eq!(truncate_sql(Engine::Postgres, "s.t"), "truncate table s.t");
    }

    #[test]
    fn params_and_copy_text_follow_the_mapping() {
        let j = job(Engine::Sqlite);
        let rec: Vec<String> = ["7", "ข้าว, ไข่", "x", "no"].map(String::from).to_vec();
        assert_eq!(
            record_params(&rec, &j.columns, &j),
            vec![Some("7".into()), Some("ข้าว, ไข่".into()), Some("0".into())]
        );
        let j = job(Engine::Postgres);
        let recs = vec![rec, ["8", "", "x", "say \"hi\""].map(String::from).to_vec()];
        let text = String::from_utf8(copy_chunk(&recs, &j.columns, &j)).unwrap();
        assert_eq!(
            text,
            "\"7\",\"ข้าว, ไข่\",\"no\"\n\"8\",\\N,\"say \"\"hi\"\"\"\n"
        );
    }

    #[test]
    fn a_word_that_looks_like_a_boolean_stays_a_word_in_a_text_column() {
        let mut j = job(Engine::Mysql);
        j.columns = vec![
            Target {
                file_col: 0,
                name: "grade".into(),
                type_name: "varchar(5)".into(),
                guess: Guess::Bool,
                nullable: true,
            },
            Target {
                file_col: 0,
                name: "ok".into(),
                type_name: "boolean".into(),
                guess: Guess::Bool,
                nullable: true,
            },
        ];
        assert_eq!(
            record_params(&["Y".into()], &j.columns, &j),
            vec![Some("Y".into()), Some("1".into())]
        );
    }

    #[test]
    fn a_length_is_not_part_of_the_cast() {
        // `'abcdef'::varchar(5)` would store `abcde` without an error.
        assert_eq!(cast_type("varchar(5)"), "varchar");
        assert_eq!(cast_type("character varying(5)[]"), "varchar[]");
        assert_eq!(cast_type("numeric(10,2)"), "numeric(10,2)");
        assert_eq!(cast_type("char"), "char");
    }

    #[test]
    fn an_offset_makes_a_timestamp_with_time_zone() {
        let g = |v: &[&str]| guess_column(v.iter().copied(), "");
        for v in ["2026-01-01T10:00:00Z", "2026-01-01 10:00:00+07:00"] {
            assert_eq!(g(&[v]).guess, Guess::TimestampTz, "{v}");
            assert_eq!(
                g(&["2026-01-01", "2026-01-01 10:00", v]).guess,
                Guess::TimestampTz
            );
        }
        let tz = g(&["2026-01-01T10:00:00Z"]);
        assert_eq!(sql_type(Engine::Postgres, &tz), "timestamptz");
        assert_eq!(g(&["2026-01-01 10:00:00"]).guess, Guess::Timestamp);
        assert_eq!(g(&["2026-01-01T10:00:00Z", "x"]).guess, Guess::Text);
    }

    #[test]
    fn batches_respect_parameter_limits() {
        assert_eq!(batch_size(Engine::Postgres, 5, 500), 500);
        assert_eq!(batch_size(Engine::Postgres, 200, 500), 325);
        assert_eq!(batch_size(Engine::Sqlite, 100, 500), 320);
        assert_eq!(batch_size(Engine::Mysql, 0, 0), 1);
    }

    #[test]
    fn names_from_files_and_headers() {
        assert_eq!(
            table_name_for(Path::new("demo/Import Sample.csv")),
            "import_sample"
        );
        assert_eq!(table_name_for(Path::new("2026-sales.csv")), "t_2026_sales");
        assert_eq!(table_name_for(Path::new("เมนู.csv")), "เมนู");
        assert_eq!(column_name(Some("  price "), 0), "price");
        assert_eq!(column_name(None, 2), "col3");
        assert_eq!(column_name(Some(""), 0), "col1");
    }

    #[test]
    fn data_records_drop_the_header() {
        let recs = data_records(SAMPLE, &CsvOptions::default());
        assert_eq!(recs.len(), 3);
        assert_eq!(recs[1][1], "Toast, butter");
        assert_eq!(recs[2][1], "");
    }
}
