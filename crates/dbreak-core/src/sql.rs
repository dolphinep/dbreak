//! Statement splitting and "what should Ctrl+Enter run" selection.
//!
//! Behaviour (observed from DataGrip, re-implemented independently):
//! * a script is a sequence of statements separated by `;` outside strings,
//!   quoted identifiers and comments;
//! * with a selection, every statement that overlaps the selection runs, in
//!   order; without one, the statement under the caret runs;
//! * a caret sitting in whitespace right after a statement still picks that
//!   statement, so a trailing newline does not make Ctrl+Enter a no-op.

use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    /// Byte range of the statement text inside the script (without the `;`).
    pub range: Range<usize>,
    pub text: String,
}

/// Split a script into statements. Empty statements (e.g. `;;`) are dropped.
pub fn split(script: &str) -> Vec<Statement> {
    let bytes = script.as_bytes();
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    let n = bytes.len();

    while i < n {
        match bytes[i] {
            b'\'' => i = skip_string(bytes, i),
            // `name` is a quoted identifier in MySQL / SQLite (an error
            // anywhere else): a `;` inside never ends the statement.
            b'"' | b'`' => i = skip_quoted(bytes, i, bytes[i]),
            b'$' => {
                // Dollar-quoted string: $tag$ ... $tag$
                if let Some(tag_end) = dollar_tag_end(bytes, i) {
                    let tag = &bytes[i..=tag_end];
                    let mut j = tag_end + 1;
                    loop {
                        if j + tag.len() > n {
                            j = n;
                            break;
                        }
                        if &bytes[j..j + tag.len()] == tag {
                            j += tag.len();
                            break;
                        }
                        j += 1;
                    }
                    i = j;
                } else {
                    i += 1;
                }
            }
            b'-' if i + 1 < n && bytes[i + 1] == b'-' => {
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < n && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(n);
            }
            b';' => {
                push_trimmed(script, start..i, &mut out);
                i += 1;
                start = i;
            }
            _ => i += 1,
        }
    }
    push_trimmed(script, start..n, &mut out);
    out
}

/// v0.2 security: `sql` is one statement with nothing any engine could lex
/// differently from [`split`]: no comment markers (`--`, `#`, `/*`), no
/// dollar quotes, no backslashes (MySQL / `E''` escapes). For read-only
/// sessions whose server cannot count the statements itself.
pub fn plain_single(sql: &str) -> bool {
    !sql.contains(['#', '$', '\\'])
        && !sql.contains("--")
        && !sql.contains("/*")
        && split(sql).len() <= 1
}

/// The closing `$` of a dollar-quote tag (`$$`, `$tag$`) opening at
/// `bytes[i]`, or None. A `$` right after an identifier character is part
/// of that identifier (PostgreSQL / SQLite / DuckDB lex `a$b$` as one name),
/// and a tag never starts with a digit (`$1` is a parameter).
pub(crate) fn dollar_tag_end(bytes: &[u8], i: usize) -> Option<usize> {
    if i > 0 && ident_byte(bytes[i - 1]) {
        return None;
    }
    if bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let mut j = i + 1;
    while j < bytes.len() {
        match bytes[j] {
            b'$' => return Some(j),
            c if c.is_ascii_alphanumeric() || c == b'_' => j += 1,
            _ => return None,
        }
    }
    None
}

/// A byte that continues an identifier (`$` included, as the engines do).
fn ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

/// `text` with every comment (`-- …`, `/* … */`) replaced by one space;
/// strings, quoted names and dollar-quotes are kept as they are. For checks
/// that look for text an engine would see (S2 review #8: a comment between
/// `FROM` and a path).
pub fn without_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut last = 0;
    let mut i = 0;
    while i < n {
        match bytes[i] {
            b'\'' => i = skip_string(bytes, i),
            b'"' | b'`' => i = skip_quoted(bytes, i, bytes[i]),
            b'$' => match dollar_tag_end(bytes, i) {
                Some(tag_end) => {
                    let tag = &bytes[i..=tag_end];
                    let mut j = tag_end + 1;
                    while j + tag.len() <= n && &bytes[j..j + tag.len()] != tag {
                        j += 1;
                    }
                    i = (j + tag.len()).min(n);
                }
                None => i += 1,
            },
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                out.push_str(&text[last..i]);
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
                out.push(' ');
                last = i;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                out.push_str(&text[last..i]);
                i += 2;
                while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(n);
                out.push(' ');
                last = i;
            }
            _ => i += 1,
        }
    }
    out.push_str(&text[last.min(n)..]);
    out
}

/// A dollar-quoted string that never closes: the engine and DBreak could
/// read the rest of the text differently, so guards refuse such text.
pub fn has_unterminated_dollar_quote(text: &str) -> bool {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i < n {
        match bytes[i] {
            b'\'' => i = skip_string(bytes, i),
            b'"' => i = skip_quoted(bytes, i, b'"'),
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(n);
            }
            b'$' => match dollar_tag_end(bytes, i) {
                Some(tag_end) => {
                    let tag = &bytes[i..=tag_end];
                    let mut j = tag_end + 1;
                    while j + tag.len() <= n && &bytes[j..j + tag.len()] != tag {
                        j += 1;
                    }
                    if j + tag.len() > n {
                        return true;
                    }
                    i = j + tag.len();
                }
                None => i += 1,
            },
            _ => i += 1,
        }
    }
    false
}

/// Past the string literal that opens at `bytes[i]` (a `'`). Review #37:
/// a PostgreSQL escape string `E'…'` (the `E` / `e` a token of its own)
/// takes backslash escapes, so `E'\''` is one string, not two.
fn skip_string(bytes: &[u8], i: usize) -> usize {
    let ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'$';
    let escape = i >= 1 && matches!(bytes[i - 1], b'e' | b'E') && (i < 2 || !ident(bytes[i - 2]));
    if !escape {
        return skip_quoted(bytes, i, b'\'');
    }
    let mut j = i + 1;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => j += 2,
            b'\'' if bytes.get(j + 1) == Some(&b'\'') => j += 2,
            b'\'' => return j + 1,
            _ => j += 1,
        }
    }
    bytes.len()
}

fn skip_quoted(bytes: &[u8], mut i: usize, quote: u8) -> usize {
    i += 1;
    while i < bytes.len() {
        if bytes[i] == quote {
            if i + 1 < bytes.len() && bytes[i + 1] == quote {
                i += 2;
                continue;
            }
            return i + 1;
        }
        i += 1;
    }
    i
}

fn push_trimmed(script: &str, range: Range<usize>, out: &mut Vec<Statement>) {
    let raw = &script[range.clone()];
    let lead = raw.len() - raw.trim_start().len();
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return;
    }
    let start = range.start + lead;
    out.push(Statement {
        range: start..start + trimmed.len(),
        text: trimmed.to_owned(),
    });
}

/// Pick the statements to execute for a caret position and optional selection
/// (both as byte offsets).
pub fn select_to_run(
    script: &str,
    caret: usize,
    selection: Option<Range<usize>>,
) -> Vec<Statement> {
    let statements = split(script);
    if let Some(sel) = selection.filter(|s| s.start != s.end) {
        let picked: Vec<Statement> = statements
            .iter()
            .filter(|s| s.range.start < sel.end && s.range.end > sel.start)
            .cloned()
            .collect();
        if !picked.is_empty() {
            return picked;
        }
    }
    // Statement under the caret, else the nearest one before it.
    if let Some(s) = statements
        .iter()
        .find(|s| s.range.start <= caret && caret <= s.range.end)
    {
        return vec![s.clone()];
    }
    if let Some(s) = statements.iter().rev().find(|s| s.range.end <= caret) {
        // Only if nothing but whitespace/comments sits between it and the caret.
        let between = &script[s.range.end..caret.min(script.len())];
        if between
            .trim_matches(|c: char| c.is_whitespace() || c == ';')
            .is_empty()
        {
            return vec![s.clone()];
        }
    }
    statements.into_iter().next().into_iter().collect()
}

/// True when the statement most likely returns rows (used for grid vs. "N rows affected").
pub fn looks_like_query(text: &str) -> bool {
    let head = text.trim_start().to_ascii_lowercase();
    ["select", "with", "show", "explain", "table", "values"]
        .iter()
        .any(|k| head.starts_with(k))
        || head.contains(" returning ")
}

/// `select * from [schema.]table [where …] [order by …]` → the table it reads.
///
/// Such a console result is editable like a table opened from the explorer
/// (the rows come straight from one table, so every column maps to it).
pub fn simple_table(text: &str) -> Option<(Option<String>, String)> {
    let lower = text.trim().trim_end_matches(';').to_ascii_lowercase();
    let mut words = lower.split_whitespace();
    if words.next()? != "select" || words.next()? != "*" || words.next()? != "from" {
        return None;
    }
    words.next()?; // the table name
    // Anything after the table name must be a WHERE / ORDER BY tail, not a join.
    let rest: Vec<&str> = words.collect();
    if let Some(first) = rest.first()
        && !["where", "order", "limit", "offset"].contains(first)
    {
        return None;
    }
    if rest.contains(&"join") {
        return None;
    }
    // Rows of a set operation or a grouping do not map 1:1 onto the first
    // table: an edit would go to whatever row there has the same key.
    if self::words(text).iter().any(|w| {
        matches!(
            w.as_str(),
            "union" | "intersect" | "except" | "minus" | "group" | "having" | "window"
        )
    }) {
        return None;
    }
    let orig = text.trim().trim_end_matches(';');
    let target_orig = orig.split_whitespace().nth(3)?;
    let mut parts = target_orig.split('.').map(unquote_ident);
    let a = parts.next()?;
    match parts.next() {
        Some(b) => Some((Some(a), b)),
        None => Some((None, a)),
    }
}

/// W3a: words PostgreSQL / SQLite / standard SQL reserve, which an
/// identifier must be quoted for in DDL (`"user"`, `"order"`).
const RESERVED: &[&str] = &[
    "add",
    "all",
    "alter",
    "analyse",
    "analyze",
    "and",
    "any",
    "array",
    "as",
    "asc",
    "asymmetric",
    "authorization",
    "between",
    "binary",
    "both",
    "by",
    "case",
    "cast",
    "check",
    "collate",
    "collation",
    "column",
    "commit",
    "concurrently",
    "constraint",
    "create",
    "cross",
    "current_catalog",
    "current_date",
    "current_role",
    "current_schema",
    "current_time",
    "current_timestamp",
    "current_user",
    "default",
    "deferrable",
    "delete",
    "desc",
    "distinct",
    "do",
    "drop",
    "else",
    "end",
    "escape",
    "except",
    "exists",
    "false",
    "fetch",
    "for",
    "foreign",
    "freeze",
    "from",
    "full",
    "glob",
    "grant",
    "group",
    "having",
    "ilike",
    "in",
    "index",
    "initially",
    "inner",
    "insert",
    "intersect",
    "into",
    "is",
    "isnull",
    "join",
    "lateral",
    "leading",
    "left",
    "like",
    "limit",
    "localtime",
    "localtimestamp",
    "natural",
    "not",
    "notnull",
    "null",
    "offset",
    "on",
    "only",
    "or",
    "order",
    "outer",
    "overlaps",
    "placing",
    "primary",
    "references",
    "returning",
    "right",
    "select",
    "session_user",
    "set",
    "similar",
    "some",
    "symmetric",
    "table",
    "tablesample",
    "then",
    "to",
    "trailing",
    "true",
    "union",
    "unique",
    "update",
    "user",
    "using",
    "values",
    "variadic",
    "verbose",
    "when",
    "where",
    "window",
    "with",
];

/// Is `s` (any case) a reserved SQL word?
pub fn is_reserved(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    RESERVED.binary_search(&l.as_str()).is_ok()
}

/// Quote an identifier the way the server wants it (only when needed). A
/// reserved word needs it: bare `user` is the current user, not a column.
pub fn quote_ident(s: &str) -> String {
    if !is_reserved(s)
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        && s.chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c == '_')
    {
        s.to_owned()
    } else {
        format!("\"{}\"", s.replace('"', "\"\""))
    }
}

fn unquote_ident(s: &str) -> String {
    let t = s.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        t[1..t.len() - 1].replace("\"\"", "\"")
    } else {
        t.to_ascii_lowercase()
    }
}

/// Render a text-format value as a SQL literal (for the DML preview only;
/// the real statements always use bind parameters).
pub fn literal(v: Option<&str>) -> String {
    match v {
        None => "NULL".into(),
        Some(s) => format!("'{}'", s.replace('\'', "''")),
    }
}

/// Named parameters `:name` in a statement (outside strings, quoted
/// identifiers, comments and `::casts`), in order of first appearance.
pub fn parameters(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < n {
        match bytes[i] {
            b'\'' => i = skip_quoted(bytes, i, b'\''),
            b'"' | b'`' => i = skip_quoted(bytes, i, bytes[i]),
            b'-' if i + 1 < n && bytes[i + 1] == b'-' => {
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < n && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(n);
            }
            b':' => {
                // `::` is a cast, `:name` a parameter (letters/underscore first).
                if i + 1 < n && bytes[i + 1] == b':' {
                    i += 2;
                    continue;
                }
                if i > 0 && bytes[i - 1] == b':' {
                    i += 1;
                    continue;
                }
                let start = i + 1;
                let mut j = start;
                while j < n && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                    j += 1;
                }
                if j > start && (bytes[start].is_ascii_alphabetic() || bytes[start] == b'_') {
                    let name = text[start..j].to_owned();
                    if !out.contains(&name) {
                        out.push(name);
                    }
                }
                i = j.max(i + 1);
            }
            _ => i += 1,
        }
    }
    out
}

/// Replace `:name` parameters with quoted literals (same scanning rules).
pub fn bind_parameters(text: &str, values: &std::collections::BTreeMap<String, String>) -> String {
    bind_parameters_with(text, values, literal)
}

/// [`bind_parameters`] with the literal syntax of a dialect.
pub fn bind_parameters_with(
    text: &str,
    values: &std::collections::BTreeMap<String, String>,
    literal: impl Fn(Option<&str>) -> String,
) -> String {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut i = 0;
    while i < n {
        let start = i;
        match bytes[i] {
            b'\'' => i = skip_quoted(bytes, i, b'\''),
            b'"' | b'`' => i = skip_quoted(bytes, i, bytes[i]),
            b'-' if i + 1 < n && bytes[i + 1] == b'-' => {
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < n && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(n);
            }
            b':' if i + 1 < n && bytes[i + 1] == b':' => i += 2,
            b':' if i == 0 || bytes[i - 1] != b':' => {
                let s = i + 1;
                let mut j = s;
                while j < n && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                    j += 1;
                }
                if j > s
                    && (bytes[s].is_ascii_alphabetic() || bytes[s] == b'_')
                    && let Some(v) = values.get(&text[s..j])
                {
                    out.push_str(&literal(Some(v)));
                    i = j;
                    continue;
                }
                i += 1;
            }
            _ => i += 1,
        }
        out.push_str(&text[start..i]);
    }
    out
}

/// Replace `:name` parameters with bind placeholders made by `ph(n)` (n is
/// 1-based), same scanning rules as [`bind_parameters`] plus backquoted
/// identifiers. Returns the statement and the parameter name of each
/// placeholder in order. Numbered styles (`$1`) reuse a number for a repeated
/// name; positional `?` gets one entry per occurrence.
pub fn to_placeholders(text: &str, ph: impl Fn(usize) -> String) -> (String, Vec<String>) {
    let numbered = ph(1) != ph(2);
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut names: Vec<String> = Vec::new();
    let mut i = 0;
    while i < n {
        let start = i;
        match bytes[i] {
            b'\'' => i = skip_quoted(bytes, i, b'\''),
            b'"' => i = skip_quoted(bytes, i, b'"'),
            b'`' => i = skip_quoted(bytes, i, b'`'),
            b'-' if i + 1 < n && bytes[i + 1] == b'-' => {
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < n && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(n);
            }
            b':' if i + 1 < n && bytes[i + 1] == b':' => i += 2,
            b':' if i == 0 || bytes[i - 1] != b':' => {
                let s = i + 1;
                let mut j = s;
                while j < n && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                    j += 1;
                }
                if j > s && (bytes[s].is_ascii_alphabetic() || bytes[s] == b'_') {
                    let name = &text[s..j];
                    let k = match names.iter().position(|x| x == name) {
                        Some(k) if numbered => k + 1,
                        _ => {
                            names.push(name.to_owned());
                            names.len()
                        }
                    };
                    out.push_str(&ph(k));
                    i = j;
                    continue;
                }
                i += 1;
            }
            _ => i += 1,
        }
        out.push_str(&text[start..i]);
    }
    (out, names)
}

/// Does a statement only read, or may it change data / schema? The two-way
/// answer the older callers use; X9: derived from [`class_of`], so a
/// locking read (`SELECT … FOR UPDATE`) is a write here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

pub fn classify(text: &str) -> Access {
    if class_of(text).effect == Effect::Read {
        Access::Read
    } else {
        Access::Write
    }
}

/// X9: what a statement may do, mildest first. The access modes of a data
/// source (`docs/SAFETY.md`) allow up to one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Effect {
    /// Only reads. Transaction and session commands (`begin`, `commit`,
    /// `set`, …) count as reads: they change nothing on disk by themselves.
    Read,
    /// Reads but takes row or table locks (`SELECT … FOR UPDATE`, `LOCK`):
    /// refused where only reads are allowed.
    Lock,
    /// Changes rows: INSERT / UPDATE / DELETE / MERGE, `COPY … FROM`, and
    /// `CALL` / `DO` / `EXECUTE`, whose effect cannot be seen from the text.
    Dml,
    /// Changes schema, privileges or the server: CREATE / ALTER / DROP /
    /// TRUNCATE / GRANT / VACUUM, and every statement the classifier does
    /// not know.
    Ddl,
}

/// X9: the class of one statement: its [`Effect`] and whether it destroys
/// data for good (DROP, TRUNCATE, `ALTER … DROP`, UPDATE / DELETE without
/// WHERE).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Class {
    pub effect: Effect,
    pub destructive: bool,
}

impl Class {
    pub const READ: Class = Class::new(Effect::Read, false);

    pub const fn new(effect: Effect, destructive: bool) -> Self {
        Self {
            effect,
            destructive,
        }
    }

    /// Anything but a plain read.
    pub fn writes(self) -> bool {
        self.effect != Effect::Read
    }

    /// "read", "locking read", "DML", "DDL", with "destructive " in front
    /// when it is.
    pub fn label(self) -> String {
        let base = match self.effect {
            Effect::Read => "read",
            Effect::Lock => "locking read",
            Effect::Dml => "DML",
            Effect::Ddl => "DDL",
        };
        if self.destructive {
            format!("destructive {base}")
        } else {
            base.to_owned()
        }
    }
}

/// X9: the class of a statement, from its words outside strings, quoted
/// identifiers and comments. Decided by the first keyword, refined where the
/// first keyword lies: `select … into` creates a table, `select … for
/// update` locks rows, a `with` that contains a DML verb writes, `explain
/// analyze` runs the statement it explains, `copy … to stdout` only reads.
/// Engine rules on top of this live in `Dialect::class_of`.
/// Review #12: a session / transaction command that switches the server's
/// read-only guard off (`set default_transaction_read_only = off`, `begin
/// read write`, MySQL `set session transaction read write`,
/// `set_config('transaction_read_only', …)`). The server-side read-only
/// session is the second guard of a read-only source; these would remove it
/// while the classifier called them reads.
pub fn turns_writes_on(w: &[String]) -> bool {
    w.iter().any(|x| {
        matches!(
            x.as_str(),
            "set_config"
                | "default_transaction_read_only"
                | "transaction_read_only"
                | "tx_read_only"
                | "query_only"
        )
    }) || w.windows(2).any(|p| p[0] == "read" && p[1] == "write")
}

/// Review #14: whether a `PRAGMA` sets something: `pragma x = v`, or the
/// call form `pragma x(v)` unless `x` is one of the pragmas whose argument
/// only names what to read (`table_info(t)`, `index_list(t)`, …).
pub fn pragma_sets(sql: &str) -> bool {
    const READ_CALLS: &[&str] = &[
        "table_info",
        "table_xinfo",
        "table_list",
        "index_list",
        "index_info",
        "index_xinfo",
        "foreign_key_list",
        "foreign_key_check",
        "integrity_check",
        "quick_check",
        "storage_info",
        "show",
    ];
    if sql.contains('=') {
        return true;
    }
    // words: ["pragma", (schema,)? name, args…]; the name is the word
    // right before the first `(`.
    let Some(paren) = sql.find('(') else {
        return false;
    };
    let before = words(&sql[..paren]);
    let name = before.last().map(String::as_str).unwrap_or("");
    !READ_CALLS.contains(&name)
}

pub fn class_of(text: &str) -> Class {
    class_words(&words(text))
}

/// [`class_of`] on the words of a statement (see [`words`]).
pub fn class_words(w: &[String]) -> Class {
    let Some(first) = w.first() else {
        return Class::READ;
    };
    if turns_writes_on(w) {
        // Review #12: counted as a write, so a read-only source refuses it.
        return Class::new(Effect::Dml, false);
    }
    let has = |k: &str| w.iter().any(|x| x == k);
    let read_or_lock = || {
        if locks_rows(w) {
            Class::new(Effect::Lock, false)
        } else {
            Class::READ
        }
    };
    match first.as_str() {
        "select" => {
            if has("into") {
                // PostgreSQL: SELECT … INTO creates a table.
                Class::new(Effect::Ddl, false)
            } else {
                read_or_lock()
            }
        }
        "with" => {
            // The CTE bodies and the main statement together: any DML verb
            // makes the whole statement a write.
            // (`for update` / `for no key update` is a lock, not a verb.)
            let verb = w.iter().enumerate().find_map(|(i, x)| {
                let lock = x == "update" && i > 0 && matches!(w[i - 1].as_str(), "for" | "key");
                (matches!(x.as_str(), "insert" | "update" | "delete" | "merge") && !lock)
                    .then_some(x.as_str())
            });
            match verb {
                Some(v) => dml_class(v, w),
                None if has("into") => Class::new(Effect::Ddl, false),
                None => read_or_lock(),
            }
        }
        "values" | "table" | "show" => Class::READ,
        "explain" => match explained(w) {
            Some(rest) => class_words(rest),
            None => Class::READ,
        },
        "insert" | "update" | "delete" | "merge" | "replace" | "upsert" | "call" | "do"
        | "execute" | "exec" | "load" => dml_class(first, w),
        "copy" => {
            // Review #3: `COPY (DELETE … RETURNING …) TO STDOUT` writes:
            // a DML verb in the copied query decides, as under WITH.
            let verb = w.iter().enumerate().find_map(|(i, x)| {
                let lock = x == "update" && i > 0 && matches!(w[i - 1].as_str(), "for" | "key");
                (matches!(x.as_str(), "insert" | "update" | "delete" | "merge") && !lock)
                    .then_some(x.as_str())
            });
            if let Some(v) = verb {
                return dml_class(v, w);
            }
            // Review #29: only the words `to stdout` (PostgreSQL), not any
            // `stdout` (a column or alias in the copied query).
            if w.windows(2).any(|p| p[0] == "to" && p[1] == "stdout") {
                // `COPY … TO STDOUT`: the rows come back to the client.
                Class::READ
            } else {
                // `COPY … FROM` writes rows; `COPY … TO 'file'` writes a
                // file on the server.
                Class::new(Effect::Dml, false)
            }
        }
        "lock" => Class::new(Effect::Lock, false),
        "drop" | "truncate" => Class::new(Effect::Ddl, true),
        "alter" => Class::new(Effect::Ddl, has("drop")),
        "prepare" => match w.iter().position(|x| x == "as") {
            // PostgreSQL `PREPARE name AS statement`.
            Some(i) => class_words(&w[i + 1..]),
            None => Class::new(Effect::Dml, false),
        },
        "begin" | "start" | "commit" | "end" | "rollback" | "abort" | "savepoint" | "release"
        | "set" | "reset" | "discard" | "fetch" | "move" | "close" | "declare" | "listen"
        | "unlisten" | "notify" | "deallocate" | "unlock" => Class::READ,
        _ => Class::new(Effect::Ddl, false),
    }
}

/// X9: how a statement typed in a console moves the session's transaction:
/// `Some(true)` opens one (`BEGIN`, `START TRANSACTION`), `Some(false)` ends
/// it (`COMMIT`, `END`, `ROLLBACK` but not `ROLLBACK TO`, `ABORT`,
/// `PREPARE TRANSACTION`; with `mysql`, the statements MySQL commits
/// before), `None` leaves it as it was. `COMMIT AND CHAIN` opens the next
/// transaction at once.
pub fn tx_effect(text: &str, mysql: bool) -> Option<bool> {
    let w = words(text);
    let first = w.first()?.as_str();
    let second = w.get(1).map(String::as_str).unwrap_or("");
    match first {
        "begin" => Some(true),
        "start" if second == "transaction" => Some(true),
        // `COMMIT PREPARED 'x'` is about another transaction.
        "commit" | "rollback" if second == "prepared" => None,
        "rollback" if w.iter().any(|x| x == "to") => None,
        "commit" | "end" | "abort" | "rollback" => {
            Some(w.windows(2).any(|p| p[0] == "and" && p[1] == "chain"))
        }
        "prepare" if second == "transaction" => Some(false),
        // X15 review R1: MySQL `set autocommit = 0` opens a transaction
        // (every later statement runs in one until COMMIT); `= 1` commits.
        "set" if mysql && second == "password" => Some(false),
        "set" => autocommit_words(&w).map(|on| !on),
        _ if mysql && mysql_commits(&w) => Some(false),
        _ => None,
    }
}

/// Review H5: does MySQL commit the open transaction before this statement
/// (its manual, "Statements That Cause an Implicit Commit")? Only what is
/// known to commit: calling an open transaction ended would hide the
/// Commit button and lose the work at disconnect, the other way round costs
/// one idle Commit.
fn mysql_commits(w: &[String]) -> bool {
    let second = w.get(1).map(String::as_str).unwrap_or("");
    match w.first().map(String::as_str).unwrap_or("") {
        "create" => {
            !(w.iter().take(4).any(|x| x == "temporary") && w.iter().take(5).any(|x| x == "table"))
        }
        "drop" => second != "temporary",
        "alter" | "rename" | "truncate" | "grant" | "revoke" | "analyze" | "optimize"
        | "repair" | "check" | "cache" | "flush" | "install" | "uninstall" => true,
        "reset" => second != "persist",
        "lock" => matches!(second, "tables" | "table"),
        "load" => second == "index",
        "start" | "stop" => matches!(second, "replica" | "slave" | "group_replication"),
        "change" => matches!(second, "master" | "replication"),
        _ => false,
    }
}

/// X15 review R1: the autocommit value a `set [session] [@@]autocommit =
/// v` statement switches to (`Some(false)` = autocommit off), `None` for
/// any other statement. MySQL only; PostgreSQL refuses the statement.
pub fn autocommit_set(text: &str) -> Option<bool> {
    let w = words(text);
    (w.first().map(String::as_str) == Some("set"))
        .then(|| autocommit_words(&w))
        .flatten()
}

fn autocommit_words(w: &[String]) -> Option<bool> {
    let at = w.iter().position(|x| x == "autocommit")?;
    match w.get(at + 1).map(String::as_str)? {
        "0" | "off" | "false" => Some(false),
        "1" | "on" | "true" => Some(true),
        _ => None,
    }
}

/// X15 review R1: does a statement leave state behind in the session (not
/// in the database) that a new connection would not have? `SET` (search
/// path, role, variables, `autocommit`; not `SET LOCAL` / `SET TRANSACTION`,
/// which end with the transaction), MySQL `USE`, temporary tables / views /
/// triggers, named `PREPARE`, `DECLARE … WITH HOLD`, `LISTEN`, SQLite
/// `ATTACH` and a `PRAGMA` that sets something. Such a session is never
/// closed for being idle, and a reconnect says the state was lost
/// (`docs/CONNECTIONS.md`).
pub fn session_state(text: &str) -> bool {
    split(text).iter().any(|st| session_state_of(&st.text))
}

fn session_state_of(text: &str) -> bool {
    let w = words(text);
    let Some(first) = w.first().map(String::as_str) else {
        return false;
    };
    let second = w.get(1).map(String::as_str).unwrap_or("");
    match first {
        "set" => !matches!(second, "local" | "transaction"),
        "use" | "listen" | "attach" => true,
        "prepare" => second != "transaction",
        "declare" => w.windows(2).any(|p| p[0] == "with" && p[1] == "hold"),
        // PostgreSQL `SELECT … INTO TEMP t`, `set_config('search_path', …)`.
        "select" | "with" => {
            w.iter().any(|x| x == "set_config")
                || w.windows(2)
                    .any(|p| p[0] == "into" && matches!(p[1].as_str(), "temp" | "temporary"))
        }
        "pragma" => pragma_sets(text),
        // The words between CREATE and the object kind.
        "create" => w[1..]
            .iter()
            .take_while(|x| !matches!(x.as_str(), "table" | "view" | "sequence" | "trigger"))
            .any(|x| matches!(x.as_str(), "temp" | "temporary")),
        // MySQL `LOCK TABLES` holds its locks until `UNLOCK TABLES`.
        // (PostgreSQL's `LOCK [TABLE] t IN … MODE` ends with its transaction.)
        "lock" => {
            second == "tables"
                || (second == "table"
                    && w.iter().any(|x| x == "read" || x == "write")
                    && !w.iter().any(|x| x == "mode"))
        }
        _ => false,
    }
}

/// X15 review R3: the functions a statement may call and still be run a
/// second time after a reconnect ([`retry_safe`]): aggregates and a few
/// pure helpers. Keep the list small; anything else may have side effects
/// (`nextval`, `setval`, `pg_*`, `get_lock`, `sleep`, user functions).
pub const RETRY_SAFE_FUNCTIONS: &[&str] = &[
    "avg", "coalesce", "count", "length", "lower", "max", "min", "now", "sum", "upper",
];

/// Keywords that may stand right before `(` without being a function call.
const PAREN_KEYWORDS: &[&str] = &[
    "all",
    "and",
    "any",
    "array",
    "as",
    "between",
    "by",
    "case",
    "else",
    "except",
    "exists",
    "explain",
    "filter",
    "from",
    "having",
    "in",
    "intersect",
    "is",
    "join",
    "lateral",
    "not",
    "on",
    "or",
    "over",
    "recursive",
    "row",
    "select",
    "some",
    "then",
    "union",
    "using",
    "values",
    "when",
    "where",
    "with",
    "within",
];

/// X15 review R3: may this statement run again after the connection broke
/// under it, without doing anything twice? Only one plain read (`SELECT`,
/// `VALUES`, `TABLE`, `SHOW`, `EXPLAIN` without ANALYZE of a write,
/// `DESCRIBE`, `WITH … SELECT`) that locks nothing and calls no function
/// outside [`RETRY_SAFE_FUNCTIONS`] (a schema-qualified or quoted call is
/// never safe). Never transaction control, `SET`, `NOTIFY`, `nextval`.
pub fn retry_safe(text: &str) -> bool {
    let stmts = split(text);
    let [one] = stmts.as_slice() else {
        return false;
    };
    let w = words(&one.text);
    let first = w.first().map(String::as_str).unwrap_or("");
    if !matches!(
        first,
        "select" | "values" | "table" | "show" | "explain" | "describe" | "desc" | "with"
    ) {
        return false;
    }
    if first != "describe" && first != "desc" && class_words(&w) != Class::READ {
        return false;
    }
    // MySQL user variables: `select @x := 1` assigns.
    calls_only_safe_functions(&one.text)
}

/// The function calls in `text` (an identifier, quoted or not, right before
/// `(` outside strings and comments) are all in [`RETRY_SAFE_FUNCTIONS`],
/// and the text assigns nothing (`:=`).
fn calls_only_safe_functions(text: &str) -> bool {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let next_is_paren = |mut j: usize| {
        while j < n && bytes[j].is_ascii_whitespace() {
            j += 1;
        }
        j < n && bytes[j] == b'('
    };
    let mut i = 0;
    while i < n {
        match bytes[i] {
            b'\'' => i = skip_string(bytes, i),
            b'"' | b'`' => {
                let end = skip_quoted(bytes, i, bytes[i]);
                if next_is_paren(end) {
                    return false;
                }
                i = end;
            }
            b'$' => match dollar_tag_end(bytes, i) {
                Some(tag_end) => {
                    let tag = &bytes[i..=tag_end];
                    let mut j = tag_end + 1;
                    while j + tag.len() <= n && &bytes[j..j + tag.len()] != tag {
                        j += 1;
                    }
                    i = (j + tag.len()).min(n);
                }
                None => i += 1,
            },
            b'-' if i + 1 < n && bytes[i + 1] == b'-' => {
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < n && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(n);
            }
            b':' if i + 1 < n && bytes[i + 1] == b'=' => return false,
            c if c.is_ascii_alphabetic() || c == b'_' => {
                let s = i;
                while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                if next_is_paren(i) {
                    let name = text[s..i].to_ascii_lowercase();
                    let qualified = s > 0 && bytes[s - 1] == b'.';
                    let keyword = PAREN_KEYWORDS.contains(&name.as_str());
                    let safe = RETRY_SAFE_FUNCTIONS.contains(&name.as_str());
                    if qualified || !(keyword || safe) {
                        return false;
                    }
                }
            }
            c if c.is_ascii_digit() => {
                while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    true
}

/// The DML class of verb `verb`: UPDATE / DELETE without any WHERE touch
/// every row (destructive).
fn dml_class(verb: &str, w: &[String]) -> Class {
    let destructive = matches!(verb, "update" | "delete") && !w.iter().any(|x| x == "where");
    Class::new(Effect::Dml, destructive)
}

/// `FOR UPDATE` / `FOR SHARE` / `FOR NO KEY UPDATE` / `FOR KEY SHARE`, or
/// MySQL's `LOCK IN SHARE MODE`, anywhere in the statement.
fn locks_rows(w: &[String]) -> bool {
    w.windows(2).any(|p| {
        (p[0] == "for" && matches!(p[1].as_str(), "update" | "share" | "no" | "key"))
            || (p[0] == "lock" && p[1] == "in")
    })
}

/// The statement an `EXPLAIN` runs (`EXPLAIN ANALYZE x` executes `x`), or
/// `None` when it only plans.
fn explained(w: &[String]) -> Option<&[String]> {
    const OPTS: &[&str] = &[
        "analyze",
        "analyse",
        "verbose",
        "costs",
        "buffers",
        "format",
        "json",
        "text",
        "xml",
        "yaml",
        "tree",
        "traditional",
        "settings",
        "wal",
        "timing",
        "summary",
        "memory",
        "serialize",
        "generic_plan",
        "true",
        "false",
        "on",
        "off",
        "1",
        "0",
        "none",
        "binary",
        "query",
        "plan",
    ];
    let mut analyze = false;
    let mut i = 1;
    while i < w.len() && OPTS.contains(&w[i].as_str()) {
        if w[i] == "analyze" || w[i] == "analyse" {
            let off = w
                .get(i + 1)
                .is_some_and(|n| matches!(n.as_str(), "false" | "off" | "0"));
            analyze = !off;
        }
        i += 1;
    }
    analyze.then(|| &w[i..])
}

/// Lower-cased words of a statement outside strings, quoted identifiers and
/// comments (numbers included, punctuation dropped).
pub fn words(text: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        match bytes[i] {
            b'\'' => i = skip_string(bytes, i),
            b'"' => i = skip_quoted(bytes, i, b'"'),
            b'$' => match dollar_tag_end(bytes, i) {
                Some(tag_end) => {
                    let tag = &bytes[i..=tag_end];
                    let mut j = tag_end + 1;
                    while j + tag.len() <= n && &bytes[j..j + tag.len()] != tag {
                        j += 1;
                    }
                    i = (j + tag.len()).min(n);
                }
                None => i += 1,
            },
            b'-' if i + 1 < n && bytes[i + 1] == b'-' => {
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if i + 1 < n && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(n);
            }
            c if c.is_ascii_alphanumeric() || c == b'_' => {
                let s = i;
                // Review #2: `$` inside a word belongs to it (`a$b$`).
                while i < n
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$')
                {
                    i += 1;
                }
                out.push(text[s..i].to_ascii_lowercase());
            }
            _ => i += 1,
        }
    }
    out
}

/// The statement with its secrets hidden, for text DBreak writes to disk
/// (query history, the MCP audit log): a string literal that follows a
/// password / secret keyword within a few words (`PASSWORD '…'`,
/// `IDENTIFIED BY '…'`, `IDENTIFIED WITH plugin AS '…'`,
/// `MASTER_PASSWORD = '…'`, DuckDB `SECRET '…'`) becomes `'***'`, and inside
/// any other literal a connection string's `password=…` / `pwd=…` value and
/// a URL's `user:…@` password are hidden. Over-hiding is fine; nothing else
/// changes (comments, identifiers, other literals).
pub fn redact_secrets(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut recent: Vec<String> = Vec::new();
    let mut last = 0;
    let mut i = 0;
    let keyword = |w: &str| {
        w.ends_with("password")
            || matches!(
                w,
                "identified" | "secret" | "passwd" | "pwd" | "password_secret"
            )
    };
    while i < n {
        match bytes[i] {
            b'\'' => {
                // To the closing quote; '' and \' do not close it (MySQL
                // escapes with a backslash: hiding too much is fine).
                let mut j = i + 1;
                while j < n {
                    match bytes[j] {
                        b'\\' => j += 2,
                        b'\'' if bytes.get(j + 1) == Some(&b'\'') => j += 2,
                        b'\'' => break,
                        _ => j += 1,
                    }
                }
                let end = j.min(n);
                let body = &sql[i + 1..end];
                out.push_str(&sql[last..=i]);
                if recent.iter().rev().take(4).any(|w| keyword(w)) {
                    out.push_str("***");
                } else {
                    out.push_str(&redact_conn_secrets(body));
                }
                last = end;
                i = end + 1;
                recent.clear();
            }
            b'"' | b'`' => i = skip_quoted(bytes, i, bytes[i]),
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(n);
            }
            c if c.is_ascii_alphanumeric() || c == b'_' => {
                let s = i;
                while i < n && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                recent.push(sql[s..i].to_ascii_lowercase());
            }
            b';' => {
                recent.clear();
                i += 1;
            }
            _ => i += 1,
        }
    }
    out.push_str(&sql[last.min(n)..]);
    out
}

/// Inside one literal: `password=…` / `pwd=…` (libpq / ODBC style, up to a
/// space or `;`) and a URL's `scheme://user:…@` password become `***`.
fn redact_conn_secrets(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let mut hide: Vec<(usize, usize)> = Vec::new();
    for key in ["password=", "pwd=", "passwd="] {
        let mut from = 0;
        while let Some(k) = lower[from..].find(key) {
            let start = from + k + key.len();
            let before = from + k;
            let word_start = before == 0 || !lower.as_bytes()[before - 1].is_ascii_alphanumeric();
            let end = lower[start..]
                .find(|c: char| c.is_whitespace() || c == ';' || c == '&')
                .map_or(lower.len(), |e| start + e);
            if word_start && end > start {
                hide.push((start, end));
            }
            from = end.max(start);
        }
    }
    let mut from = 0;
    while let Some(k) = lower[from..].find("://") {
        let auth = from + k + 3;
        let host_end = lower[auth..]
            .find(|c: char| c == '/' || c.is_whitespace())
            .map_or(lower.len(), |e| auth + e);
        if let Some(at) = lower[auth..host_end].rfind('@')
            && let Some(colon) = lower[auth..auth + at].find(':')
            && colon + 1 < at
        {
            hide.push((auth + colon + 1, auth + at));
        }
        from = host_end.max(auth);
    }
    if hide.is_empty() {
        return s.to_owned();
    }
    hide.sort_unstable();
    let mut out = String::with_capacity(s.len());
    let mut pos = 0;
    for (a, b) in hide {
        if a < pos {
            continue;
        }
        out.push_str(&s[pos..a]);
        out.push_str("***");
        pos = b;
    }
    out.push_str(&s[pos..]);
    out
}

/// A query plan with the planner's estimates hidden (`rows=`, `cost=`,
/// `width=`, MySQL JSON `rows_examined_per_scan` / `filtered` / `*_cost`,
/// DuckDB `~123` / `EC:` cardinalities). For AI privacy `schema_only`
/// (review #67): estimates for `where email = 'x'` come from the column's
/// most-common-value statistics, a yes / no oracle on row values.
pub fn strip_estimates(plan: &str) -> String {
    const KEYS: &[&str] = &[
        "rows=",
        "cost=",
        "width=",
        "\"rows_examined_per_scan\"",
        "\"rows_produced_per_join\"",
        "\"filtered\"",
        "\"read_cost\"",
        "\"eval_cost\"",
        "\"prefix_cost\"",
        "\"query_cost\"",
        "\"data_read_per_join\"",
        "\"rows\"",
        "ec:",
        "estimated cardinality:",
        "~",
    ];
    let lower = plan.to_ascii_lowercase();
    let b = plan.as_bytes();
    let mut out = String::with_capacity(plan.len());
    let mut i = 0;
    let mut last = 0;
    while i < b.len() {
        let Some(k) = KEYS
            .iter()
            .find(|k| lower.as_bytes()[i..].starts_with(k.as_bytes()))
        else {
            i += 1;
            continue;
        };
        let mut j = i + k.len();
        while j < b.len() && matches!(b[j], b' ' | b':' | b'"') {
            j += 1;
        }
        let num = j;
        while j < b.len()
            && (b[j].is_ascii_digit()
                || matches!(b[j], b'.' | b'e' | b'E' | b'+' | b'-' | b'K' | b'M' | b'G'))
        {
            j += 1;
        }
        if j > num && b[num].is_ascii_digit() {
            out.push_str(&plan[last..num]);
            out.push('?');
            last = j;
        }
        i = j.max(i + 1);
    }
    out.push_str(&plan[last..]);
    out
}

/// What a model may read of a database error when rows are not shared
/// (review H18): the error code or class the engine puts first and a fixed
/// sentence. The message itself is never shortened or masked: a query picks
/// what it says (`('"' || ssn)::int`), so any part of it can be a value.
pub fn withheld_error(msg: &str) -> String {
    let code = msg
        .trim_start()
        .strip_prefix('[')
        .and_then(|r| r.split_once(']'))
        .map(|(c, _)| c)
        .filter(|c| {
            c.len() <= 24
                && c.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_'))
        });
    // DuckDB: `Conversion Error: …`.
    let class = DUCK_ERRORS
        .iter()
        .find(|c| msg.trim_start().starts_with(*c));
    let state = code.and_then(|c| c.rsplit(' ').next()).unwrap_or_default();
    let what = match (state, class) {
        ("42P01" | "42S02", _) | (_, Some(&"Catalog Error")) => "no such table or function",
        ("42703" | "42S22", _) | (_, Some(&"Binder Error")) => "no such column, or wrong types",
        ("42601" | "42000", _) | (_, Some(&"Parser Error")) => "the statement was not accepted",
        ("42501", _) => "permission denied",
        ("57014", _) => "cancelled or timed out",
        (s, _) if s.starts_with("22") => "a value did not fit the type or operation",
        _ => "the database refused the statement",
    };
    let label = code.or(class.copied()).unwrap_or("database error");
    format!(
        "[{label}] {what}; the database's own message can hold row values and is shown to the user only"
    )
}

/// DuckDB's error classes, as its messages start.
const DUCK_ERRORS: [&str; 9] = [
    "Binder Error",
    "Catalog Error",
    "Constraint Error",
    "Conversion Error",
    "Invalid Input Error",
    "IO Error",
    "Not implemented Error",
    "Out of Range Error",
    "Parser Error",
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Review H18: nothing of the message passes, however it is quoted.
    #[test]
    fn a_withheld_error_carries_the_code_only() {
        for (m, code) in [
            (
                r#"[22P02] invalid input syntax for type integer: ""123-45-6789""#,
                "[22P02]",
            ),
            ("[1292 22007] Incorrect value 6789", "[1292 22007]"),
            (
                "Conversion Error: Could not convert 6789",
                "[Conversion Error]",
            ),
            (
                "[a 6789 long note that is no code at all] x",
                "[database error]",
            ),
            ("6789", "[database error]"),
        ] {
            let e = withheld_error(m);
            assert!(e.starts_with(code) && !e.contains("6789"), "{e}");
        }
        assert!(withheld_error("[42703] column x").contains("no such column"));
    }

    /// Review H8: a plan with Thai text (a filter on a string).
    #[test]
    fn strip_estimates_takes_any_text() {
        let plan = "Seq Scan on menu  (cost=0.00..1.00 rows=1 width=4)\n  Filter: (name = 'ผัดไทย'::text) rows=5";
        let s = strip_estimates(plan);
        assert!(s.contains("'ผัดไทย'::text") && s.ends_with("rows=?"), "{s}");
    }

    #[test]
    fn plain_single_accepts_only_text_every_engine_lexes_alike() {
        assert!(plain_single("select * from t where a = 'x;y'"));
        assert!(plain_single("select 1;"));
        for bad in [
            "select 1; select 2",
            "select 1 # '\n; delete from t",
            "select 1 --1; delete from t",
            "select 'a\\' , ' ; delete from t; -- '",
            "select $a$ ; delete from t; $a$",
            "select 1 /* /* */ ' */; delete from t; --'",
        ] {
            assert!(!plain_single(bad), "{bad}");
        }
    }

    /// S5c #70: a `;` or `:name` inside a backtick-quoted (MySQL / SQLite)
    /// identifier neither splits the statement nor becomes a parameter.
    #[test]
    fn backtick_names_hide_semicolons_and_parameters() {
        let text = "select * from `shop`.`a;drop table users;-- :x``y`; select :p";
        let parts = split(text);
        assert_eq!(parts.len(), 2, "{parts:?}");
        assert_eq!(
            parts[0].text,
            "select * from `shop`.`a;drop table users;-- :x``y`"
        );
        assert!(parameters(&parts[0].text).is_empty());
        assert_eq!(parameters(text), ["p"]);
        let bound = bind_parameters_with(text, &Default::default(), |_| "1".into());
        assert!(bound.contains(":x"), "{bound}");
    }

    /// Review #2: `$` inside an identifier never opens a dollar-quote, so the
    /// splitter and the classifier see what the engine runs.
    #[test]
    fn a_dollar_inside_a_name_is_not_a_quote() {
        let t = "select 1 as a$b$ where false; commit; set default_transaction_read_only = off; commit; delete from t";
        assert_eq!(split(t).len(), 5);
        assert_eq!(words("select a$b$ from t"), ["select", "a$b$", "from", "t"]);
        let t = "with x as (select 1 as a$b$) delete from t";
        assert_eq!(class_of(t).effect, Effect::Dml);
        // Real dollar-quotes still work, and $1 stays a parameter.
        assert_eq!(words("select $$a; delete$$ , $q$x$q$"), ["select"]);
        assert_eq!(split("do $$ begin; end $$; select 1").len(), 2);
        assert_eq!(words("select $1 from t"), ["select", "1", "from", "t"]);
        assert!(has_unterminated_dollar_quote("select $q$ delete from t"));
        assert!(!has_unterminated_dollar_quote(
            "select $q$x$q$, a$b$ -- $z$"
        ));
    }

    /// Review #3: a COPY of a data-modifying query is that DML.
    #[test]
    fn copy_of_a_dml_query_is_a_write() {
        let c = class_of("COPY (DELETE FROM orders RETURNING *) TO STDOUT");
        assert_eq!(c.effect, Effect::Dml);
        assert!(c.destructive);
        let c = class_of("copy (update t set a = 1 where id = 2 returning id) to stdout");
        assert_eq!(c, Class::new(Effect::Dml, false));
        assert_eq!(
            class_of("copy (select * from t for update) to stdout"),
            Class::READ
        );
        assert_eq!(
            class_of("copy (select * from orders) to stdout"),
            Class::READ
        );
    }

    #[test]
    fn redact_secrets_hides_passwords_and_keeps_the_rest() {
        let cases = [
            (
                "alter user bob with password 'hunter2'",
                "alter user bob with password '***'",
            ),
            (
                "CREATE ROLE a LOGIN ENCRYPTED PASSWORD 'md5abc' VALID UNTIL '2027-01-01'",
                "CREATE ROLE a LOGIN ENCRYPTED PASSWORD '***' VALID UNTIL '2027-01-01'",
            ),
            (
                "create user 'u'@'%' identified by 'p@ss''word'",
                "create user 'u'@'%' identified by '***'",
            ),
            (
                "alter user u identified with caching_sha2_password by 's3cret'",
                "alter user u identified with caching_sha2_password by '***'",
            ),
            (
                "CHANGE REPLICATION SOURCE TO SOURCE_PASSWORD = 'x\\'y'",
                "CHANGE REPLICATION SOURCE TO SOURCE_PASSWORD = '***'",
            ),
            (
                "create secret s (type s3, key_id 'AKIA', secret 'abc')",
                "create secret s (type s3, key_id 'AKIA', secret '***')",
            ),
            (
                "select * from dblink('host=db user=me password=topsecret dbname=x', 'select 1')",
                "select * from dblink('host=db user=me password=*** dbname=x', 'select 1')",
            ),
            (
                "attach 'postgres://me:pw@db:5432/app' as pg",
                "attach 'postgres://me:***@db:5432/app' as pg",
            ),
        ];
        for (sql, want) in cases {
            assert_eq!(redact_secrets(sql), want, "{sql}");
        }
        // Nothing secret: unchanged, Thai text and comments included.
        for sql in [
            "select 'ไข่ดาว', \"password\" from users where id = 1 -- password 'x'",
            "select password_hash from users where name = 'bob'",
            "",
        ] {
            assert_eq!(redact_secrets(sql), sql);
        }
        // An unterminated literal is hidden to the end.
        assert_eq!(
            redact_secrets("alter user a password 'abc"),
            "alter user a password '***"
        );
    }

    #[test]
    fn reserved_words_list_is_sorted_and_found() {
        assert!(RESERVED.windows(2).all(|w| w[0] < w[1]));
        assert!(is_reserved("User") && is_reserved("order") && !is_reserved("orders"));
    }

    #[test]
    fn classify_reads() {
        for s in [
            "select * from menu",
            "  (select 1)",
            "SELECT 'insert into x' as t",
            "with a as (select 1) select * from a",
            "values (1), (2)",
            "table menu",
            "show search_path",
            "explain select 1",
            "explain (format json) update menu set price = 1",
            "explain (analyze false) delete from menu",
            "explain analyze select 1",
            "begin",
            "commit",
            "set statement_timeout = 0",
            "-- update\nselect 1",
            "select $$delete$$",
            "",
        ] {
            assert_eq!(classify(s), Access::Read, "{s}");
        }
    }

    #[test]
    fn transaction_effect_of_console_statements() {
        for (sql, want) in [
            ("begin", Some(true)),
            ("BEGIN TRANSACTION ISOLATION LEVEL SERIALIZABLE", Some(true)),
            ("start transaction read only", Some(true)),
            ("commit", Some(false)),
            ("end", Some(false)),
            ("rollback", Some(false)),
            ("rollback to savepoint a", None),
            ("savepoint a", None),
            ("prepare transaction 'x'", Some(false)),
            ("commit and chain", Some(true)),
            ("rollback work and chain", Some(true)),
            ("commit and no chain", Some(false)),
            ("commit prepared 'x'", None),
            ("rollback prepared 'x'", None),
            ("select 1", None),
            ("-- begin\nselect 1", None),
            ("create table t (a int)", None),
        ] {
            assert_eq!(tx_effect(sql, false), want, "{sql}");
        }
        // MySQL commits before DDL.
        assert_eq!(tx_effect("create table t (a int)", true), Some(false));
        assert_eq!(tx_effect("insert into t values (1)", true), None);
        // Review H5: only what MySQL really commits before.
        for sql in [
            "describe t",
            "desc t",
            "use shop",
            "help 'select'",
            "select 1 into @v",
            "call p()",
            "do sleep(0)",
            "create temporary table t (a int)",
            "drop temporary table t",
            "handler t open",
            "kill query 7",
            "xa recover",
        ] {
            assert_eq!(tx_effect(sql, true), None, "{sql}");
        }
        for sql in [
            "truncate table t",
            "alter table t add b int",
            "rename table a to b",
            "analyze table t",
            "lock tables t write",
            "create or replace view v as select 1",
            "drop table t",
            "grant select on t to u",
            "set password = 'x'",
        ] {
            assert_eq!(tx_effect(sql, true), Some(false), "{sql}");
        }
        // X15 review R1: MySQL autocommit off opens a transaction.
        for (sql, want) in [
            ("set autocommit = 0", Some(true)),
            ("SET @@autocommit=OFF", Some(true)),
            ("set session autocommit = false", Some(true)),
            ("set autocommit = 1", Some(false)),
            ("set autocommit = on", Some(false)),
            ("set search_path = x", None),
        ] {
            assert_eq!(tx_effect(sql, true), want, "{sql}");
        }
        assert_eq!(autocommit_set("set autocommit=0"), Some(false));
        assert_eq!(autocommit_set("select autocommit = 0"), None);
    }

    #[test]
    fn statements_that_leave_session_state() {
        for (sql, want) in [
            ("set search_path = shop, public", true),
            ("SET ROLE reporting", true),
            ("set autocommit = 0", true),
            ("set @x = 1", true),
            ("set names utf8mb4", true),
            ("set local statement_timeout = 0", false),
            ("set transaction isolation level serializable", false),
            ("use shop", true),
            ("create temp table scratch (x int)", true),
            ("CREATE TEMPORARY TABLE scratch (x int)", true),
            ("create global temporary table g (x int)", true),
            ("create temp view v as select 1", true),
            ("create table t (temp int)", false),
            ("prepare q as select 1", true),
            ("prepare transaction 'x'", false),
            ("declare c cursor with hold for select 1", true),
            ("declare c cursor for select 1", false),
            ("listen jobs", true),
            ("attach database 'x.db' as x", true),
            ("pragma foreign_keys = on", true),
            ("pragma table_info(t)", false),
            ("lock tables t write", true),
            ("lock table t in exclusive mode", false),
            ("select 1", false),
            ("insert into t values (1)", false),
            ("select 1; set search_path = x", true),
            ("-- set x = 1\nselect 1", false),
        ] {
            assert_eq!(session_state(sql), want, "{sql}");
        }
    }

    #[test]
    fn statements_safe_to_run_twice_after_a_reconnect() {
        for (sql, want) in [
            ("select * from menu", true),
            (
                "SELECT count(*), max(price) FROM menu WHERE id IN (1, 2)",
                true,
            ),
            ("select coalesce(name, 'x'), lower(name) from menu", true),
            ("select now()", true),
            ("with a as (select 1) select * from a", true),
            ("values (1), (2)", true),
            ("table menu", true),
            ("show search_path", true),
            ("describe menu", true),
            ("explain select * from menu", true),
            ("select * from (select 1) s where exists (select 1)", true),
            ("select 'nextval(x)' as t", true),
            ("select 1 -- nextval(x)", true),
            ("select nextval('menu_id_seq')", false),
            ("select setval('s', 1)", false),
            ("select pg_terminate_backend(42)", false),
            ("select pg_catalog.count(*) from t", false),
            ("select \"f\"(1)", false),
            ("select sleep(5)", false),
            ("select get_lock('x', 1)", false),
            ("select my_func(1)", false),
            ("select price::numeric(10, 2) from menu", false),
            ("select @x := 1", false),
            ("select * from menu for update", false),
            ("select * into backup from menu", false),
            (
                "with d as (delete from t returning *) select * from d",
                false,
            ),
            ("explain analyze delete from menu", false),
            ("set search_path = x", false),
            ("begin", false),
            ("commit", false),
            ("notify jobs", false),
            ("listen jobs", false),
            ("declare c cursor for select 1", false),
            ("fetch 10 from c", false),
            ("insert into t values (1)", false),
            ("select 1; select 2", false),
            ("", false),
        ] {
            assert_eq!(retry_safe(sql), want, "{sql}");
        }
    }

    #[test]
    fn classify_writes() {
        for s in [
            "update menu set price = 1",
            "insert into menu values (1)",
            "delete from menu",
            "merge into t using s on true when matched then delete",
            "create table x (id int)",
            "drop table menu",
            "alter table menu add column x int",
            "truncate menu",
            "grant select on menu to public",
            "select * into backup from menu",
            "with d as (delete from menu returning *) select * from d",
            "explain analyze update menu set price = 1",
            "explain (analyze, buffers, format json) insert into t values (1)",
            "copy menu from stdin",
            "do $$ begin end $$",
            "call p()",
            "vacuum menu",
        ] {
            assert_eq!(classify(s), Access::Write, "{s}");
        }
    }

    #[test]
    fn postgres_escape_strings_keep_their_backslash_quotes() {
        // Review #37: `E'\''` is one string; before, the `'` after the
        // backslash ended it and the rest was read as code.
        let script = "select E'\\'' as q; delete from t";
        let parts: Vec<String> = split(script).into_iter().map(|s| s.text).collect();
        assert_eq!(parts, ["select E'\\'' as q", "delete from t"]);
        let s = "select e'it\\'s; drop table x' as a; select 1";
        assert_eq!(split(s).len(), 2, "{:?}", split(s));
        assert_eq!(
            class_of("with a as (select E'\\'' x) delete from t").effect,
            Effect::Dml
        );
        assert_eq!(
            class_of("select E'\\' ; drop table t; --' as x").effect,
            Effect::Read,
            "the drop is inside the string"
        );
        // A standard string keeps the backslash as a character; an `e` that
        // ends a word is not a prefix.
        let parts: Vec<String> = split("select 'a\\'; select 1")
            .into_iter()
            .map(|s| s.text)
            .collect();
        assert_eq!(parts, ["select 'a\\'", "select 1"]);
        let parts = split("select name'x\\'; select 1");
        assert_eq!(parts.len(), 2);
        // Doubled quotes still work inside an escape string.
        assert_eq!(split("select E'a''b'; select 2").len(), 2);
    }

    #[test]
    fn splits_on_semicolons_outside_strings_and_comments() {
        let s = "select 'a;b'; -- c;\nselect \"x;y\" /* ; */ from t;\n";
        let st = split(s);
        assert_eq!(st.len(), 2, "{st:?}");
        assert_eq!(st[0].text, "select 'a;b'");
        // A leading comment stays part of the statement (the server accepts it).
        assert!(
            st[1].text.contains("select \"x;y\" /* ; */ from t"),
            "{st:?}"
        );
    }

    #[test]
    fn dollar_quotes_hide_semicolons() {
        let s = "create function f() returns int as $$ select 1; $$ language sql; select 2";
        let st = split(s);
        assert_eq!(st.len(), 2);
        assert_eq!(st[1].text, "select 2");
    }

    #[test]
    fn caret_after_statement_still_runs_it() {
        let s = "select 1;\n";
        let picked = select_to_run(s, s.len(), None);
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].text, "select 1");
    }

    #[test]
    fn selection_runs_every_overlapping_statement() {
        let s = "select 1;\nselect 2;\nselect 3;";
        let picked = select_to_run(s, 0, Some(5..14));
        assert_eq!(picked.len(), 2);
    }

    #[test]
    fn simple_table_detects_plain_select_star() {
        assert_eq!(
            simple_table("select * from menu;"),
            Some((None, "menu".into()))
        );
        assert_eq!(
            simple_table("SELECT * FROM public.\"Orders\" where id > 3"),
            Some((Some("public".into()), "Orders".into()))
        );
        assert_eq!(simple_table("select id from menu"), None);
        // Review H10: rows of these are not rows of `orders`.
        for tail in [
            "where id < 10 union all select * from archive where id < 10",
            "where a = 1\nEXCEPT select * from archive",
            "where a = 1 group by id",
            "where a = 1 having count(*) > 1",
        ] {
            let q = format!("select * from orders {tail}");
            assert_eq!(simple_table(&q), None, "{q}");
        }
        assert!(simple_table("select * from orders where note = 'union'").is_some());
        assert_eq!(simple_table("select * from a join b on a.id = b.id"), None);
    }

    #[test]
    fn parameters_skip_casts_strings_and_comments() {
        let t = "select :a, ':b', x::int -- :c\nfrom t where y = :a and z = :d_1";
        assert_eq!(parameters(t), ["a", "d_1"]);
        let mut v = std::collections::BTreeMap::new();
        v.insert("a".to_owned(), "it's".to_owned());
        v.insert("d_1".to_owned(), "7".to_owned());
        assert_eq!(
            bind_parameters(t, &v),
            "select 'it''s', ':b', x::int -- :c\nfrom t where y = 'it''s' and z = '7'"
        );
    }

    #[test]
    fn switching_the_read_only_guard_off_is_a_write() {
        for q in [
            "set default_transaction_read_only = off",
            "SET transaction_read_only TO off",
            "begin read write",
            "start transaction read write",
            "select set_config('default_transaction_read_only', 'off', false)",
        ] {
            assert_eq!(class_of(q).effect, Effect::Dml, "{q}");
        }
        for q in [
            "set search_path = shop",
            "begin",
            "begin read only",
            "select 'read write'",
        ] {
            assert_eq!(class_of(q).effect, Effect::Read, "{q}");
        }
    }

    #[test]
    fn pragma_call_form_setters() {
        let set = pragma_sets;
        assert!(set("pragma query_only(0)"));
        assert!(set("PRAGMA main.foreign_keys(0)"));
        assert!(set("pragma journal_mode = off"));
        assert!(!set("pragma table_info(orders)"));
        assert!(!set("pragma main.index_list('orders')"));
        assert!(!set("pragma foreign_keys"));
    }
}
