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

use crate::lex::{Flavor, Kind, Lexer, Rules, Token, lex};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Statement {
    /// Byte range of the statement text inside the script (without the `;`).
    pub range: Range<usize>,
    pub text: String,
}

/// Split a script into statements. Empty statements (e.g. `;;`) are dropped.
/// The body of a `CREATE TRIGGER / PROCEDURE / FUNCTION / EVENT … BEGIN …
/// END` is one statement with the `;` inside it.
pub fn split(f: Flavor, script: &str) -> Vec<Statement> {
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut body = Body::default();
    for t in Lexer::new(script, f) {
        if t.kind == Kind::Semi {
            if body.open() {
                body.held.push(t.range.start);
                continue;
            }
            push_trimmed(script, start..t.range.start, &mut out);
            start = t.range.end;
            body = Body::default();
        } else if !t.kind.is_comment() {
            body.token(f, t.kind, &script[t.range]);
        }
    }
    if body.open() {
        // No END (still being typed): every `;` ends a statement after all.
        for at in body.held {
            push_trimmed(script, start..at, &mut out);
            start = at + 1;
        }
    }
    push_trimmed(script, start..script.len(), &mut out);
    out
}

/// Where a statement stands in its `BEGIN … END` body (see [`split`]).
#[derive(Default)]
struct Body {
    /// The words so far matter: the statement starts with CREATE.
    create: bool,
    seen: bool,
    routine: bool,
    depth: usize,
    /// The word before was `begin` (PostgreSQL wants `begin atomic`).
    begin: bool,
    /// The word before was `end`; `end if` closes no block.
    end: bool,
    /// The token before was a `.`: `new.end` is a column.
    dot: bool,
    held: Vec<usize>,
}

impl Body {
    fn open(&mut self) -> bool {
        if std::mem::take(&mut self.end) {
            self.close();
        }
        self.depth > 0
    }

    fn close(&mut self) {
        self.depth = self.depth.saturating_sub(1);
        if self.depth == 0 {
            self.held.clear();
        }
    }

    fn token(&mut self, f: Flavor, kind: Kind, text: &str) {
        let column = std::mem::replace(&mut self.dot, kind == Kind::Dot);
        let is = |w: &str| kind == Kind::Word && !column && text.eq_ignore_ascii_case(w);
        if !self.seen {
            self.seen = kind != Kind::Other;
            self.create = is("create");
            return;
        }
        if !self.create {
            return;
        }
        if std::mem::take(&mut self.end) {
            if ["if", "loop", "while", "repeat"].iter().any(|w| is(w)) {
                return;
            }
            self.close();
            if is("case") {
                return;
            }
        }
        if self.depth == 0 {
            if self.routine && f.pg_like() {
                if std::mem::take(&mut self.begin) && is("atomic") {
                    self.depth = 1;
                }
                self.begin = is("begin");
            } else if self.routine && is("begin") {
                self.depth = 1;
            }
            self.routine |= ["trigger", "procedure", "function", "event"]
                .iter()
                .any(|w| is(w));
        } else if is("begin") || is("case") {
            self.depth += 1;
        } else if is("end") {
            self.end = true;
        }
    }
}

/// v0.2 security: `sql` is one statement with nothing any engine could lex
/// differently from [`split`]: no comment markers (`--`, `#`, `/*`), no
/// dollar quotes, no backslashes (MySQL / `E''` escapes). For read-only
/// sessions whose server cannot count the statements itself.
pub fn plain_single(f: Flavor, sql: &str) -> bool {
    !sql.contains(['#', '$', '\\'])
        && !sql.contains("--")
        && !sql.contains("/*")
        && split(f, sql).len() <= 1
}

/// `text` with every comment replaced by one space; strings, quoted names
/// and dollar-quotes are kept as they are. For checks that look for text an
/// engine would see (S2 review #8: a comment between `FROM` and a path).
pub fn without_comments(f: Flavor, text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for t in Lexer::new(text, f).filter(|t| t.kind.is_comment()) {
        out.push_str(&text[last..t.range.start]);
        out.push(' ');
        last = t.range.end;
    }
    out.push_str(&text[last..]);
    out
}

/// A string, quoted name or comment that never closes: the engine and
/// DBreak could read the rest of the text differently, so guards refuse
/// such text. Returns what is open.
pub fn unterminated(f: Flavor, text: &str) -> Option<&'static str> {
    let t = Lexer::new(text, f).find(|t| !t.closed)?;
    Some(match t.kind {
        Kind::BlockComment => "comment",
        Kind::Quoted => "quoted name",
        _ if text[t.range].starts_with('$') => "dollar-quoted string",
        _ => "string",
    })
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
    f: Flavor,
    script: &str,
    caret: usize,
    selection: Option<Range<usize>>,
) -> Vec<Statement> {
    let statements = split(f, script);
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
pub fn simple_table(f: Flavor, text: &str) -> Option<(Option<String>, String)> {
    let toks = code(f, text);
    let word =
        |t: &Token, w: &str| t.kind == Kind::Word && text[t.range.clone()].eq_ignore_ascii_case(w);
    let mut it = toks.iter().peekable();
    if !word(it.next()?, "select")
        || &text[it.next()?.range.clone()] != "*"
        || !word(it.next()?, "from")
    {
        return None;
    }
    let mut path = vec![name_of(text, it.next()?)?];
    while it.next_if(|t| t.kind == Kind::Dot).is_some() {
        path.push(name_of(text, it.next()?)?);
    }
    it.next_if(|t| t.kind == Kind::Semi);
    // Anything after the table name must be a WHERE / ORDER BY tail, not a
    // join or an alias.
    if let Some(t) = it.peek()
        && !["where", "order", "limit", "offset"]
            .iter()
            .any(|w| word(t, w))
    {
        return None;
    }
    // Rows of a set operation or a grouping do not map 1:1 onto the first
    // table: an edit would go to whatever row there has the same key.
    const NOT_ROWS: &[&str] = &[
        "join",
        "union",
        "intersect",
        "except",
        "minus",
        "group",
        "having",
        "window",
    ];
    if it.any(|t| NOT_ROWS.iter().any(|w| word(t, w))) {
        return None;
    }
    let name = path.pop()?;
    match (path.pop(), path.is_empty()) {
        (schema, true) => Some((schema, name)),
        _ => None,
    }
}

/// The tokens of `text` without its comments.
fn code(rules: impl Into<Rules>, text: &str) -> Vec<Token> {
    let mut toks = lex(text, rules);
    toks.retain(|t| !t.kind.is_comment());
    toks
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

/// The name a token spells: quoted as it is, a bare one in lower case.
fn name_of(text: &str, t: &Token) -> Option<String> {
    let raw = &text[t.range.clone()];
    match t.kind {
        Kind::Word => Some(raw.to_ascii_lowercase()),
        Kind::Quoted if t.closed => {
            let (body, q) = (&raw[1..raw.len() - 1], &raw[raw.len() - 1..]);
            Some(body.replace(&q.repeat(2), q))
        }
        _ => None,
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

/// The `:name` parameters of a statement (outside strings, quoted
/// identifiers, comments and `::casts`): where, and the name.
fn named(f: Flavor, text: &str) -> impl Iterator<Item = (Range<usize>, &str)> {
    Lexer::new(text, f).filter_map(|t| {
        let name = text[t.range.clone()].strip_prefix(':')?;
        (t.kind == Kind::Param).then_some((t.range, name))
    })
}

/// Named parameters `:name` in a statement, in order of first appearance.
pub fn parameters(f: Flavor, text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (_, name) in named(f, text) {
        if !out.iter().any(|n| n == name) {
            out.push(name.to_owned());
        }
    }
    out
}

/// Replace `:name` parameters with quoted literals.
pub fn bind_parameters(
    f: Flavor,
    text: &str,
    values: &std::collections::BTreeMap<String, String>,
) -> String {
    bind_parameters_with(f, text, values, literal)
}

/// [`bind_parameters`] with the literal syntax of a dialect.
pub fn bind_parameters_with(
    f: Flavor,
    text: &str,
    values: &std::collections::BTreeMap<String, String>,
    literal: impl Fn(Option<&str>) -> String,
) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (r, name) in named(f, text) {
        if let Some(v) = values.get(name) {
            out.push_str(&text[last..r.start]);
            out.push_str(&literal(Some(v)));
            last = r.end;
        }
    }
    out.push_str(&text[last..]);
    out
}

/// Replace `:name` parameters with bind placeholders made by `ph(n)` (n is
/// 1-based). Returns the statement and the parameter name of each
/// placeholder in order. Numbered styles (`$1`) reuse a number for a repeated
/// name; positional `?` gets one entry per occurrence.
pub fn to_placeholders(
    f: Flavor,
    text: &str,
    ph: impl Fn(usize) -> String,
) -> (String, Vec<String>) {
    let numbered = ph(1) != ph(2);
    let mut out = String::with_capacity(text.len());
    let mut names: Vec<String> = Vec::new();
    let mut last = 0;
    for (r, name) in named(f, text) {
        let k = match names.iter().position(|x| x == name) {
            Some(k) if numbered => k + 1,
            _ => {
                names.push(name.to_owned());
                names.len()
            }
        };
        out.push_str(&text[last..r.start]);
        out.push_str(&ph(k));
        last = r.end;
    }
    out.push_str(&text[last..]);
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

pub fn classify(f: Flavor, text: &str) -> Access {
    if class_of(f, text).effect == Effect::Read {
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

/// Review #12: a session / transaction command that switches the server's
/// read-only guard off (`set default_transaction_read_only = off`, `begin
/// read write`, MySQL `set session transaction read write`,
/// `set_config('transaction_read_only', …)`). The server-side read-only
/// session is the second guard of a read-only source; these would remove it
/// while the classifier called them reads.
pub(crate) fn turns_writes_on<S: AsRef<str>>(w: &[S]) -> bool {
    w.iter().any(|x| {
        matches!(
            x.as_ref(),
            "set_config"
                | "default_transaction_read_only"
                | "transaction_read_only"
                | "tx_read_only"
                | "query_only"
        )
    }) || w
        .windows(2)
        .any(|p| p[0].as_ref() == "read" && p[1].as_ref() == "write")
}

/// Review #14: whether a `PRAGMA` sets something: `pragma x = v`, or the
/// call form `pragma x(v)` unless `x` is one of the pragmas whose argument
/// only names what to read (`table_info(t)`, `index_list(t)`, …).
pub fn pragma_sets(f: Flavor, sql: &str) -> bool {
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
    let before = words(f, &sql[..paren]);
    let name = before.last().map(String::as_str).unwrap_or("");
    !READ_CALLS.contains(&name)
}

/// X9: the class of a statement, from its words outside strings, quoted
/// identifiers and comments. Decided by the first keyword, refined where the
/// first keyword lies: `select … into` creates a table, `select … for
/// update` locks rows, a `with` that contains a DML verb writes, `explain
/// analyze` runs the statement it explains, `copy … to stdout` only reads.
/// Engine rules on top of this live in `Dialect::class_of`.
pub fn class_of(rules: impl Into<Rules>, text: &str) -> Class {
    let rules = rules.into();
    let toks = code(rules, text);
    class_words(rules.flavor, &spoken(text, &toks))
}

/// A word of a statement as the classifier sees it.
struct Spoken {
    word: String,
    /// Parentheses open around it.
    depth: usize,
    /// A quoted name stands between this word and the one before, inside
    /// parentheses.
    quoted_before: bool,
}

fn spoken(text: &str, toks: &[Token]) -> Vec<Spoken> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut quoted_before = false;
    for t in toks {
        match t.kind {
            Kind::Open => depth += 1,
            Kind::Close => depth = depth.saturating_sub(1),
            Kind::Quoted => quoted_before |= depth > 0,
            Kind::Word | Kind::Num => out.push(Spoken {
                word: spelled(&text[t.range.clone()]),
                depth,
                quoted_before: std::mem::take(&mut quoted_before),
            }),
            _ => {}
        }
    }
    out
}

fn class_words(f: Flavor, w: &[Spoken]) -> Class {
    let Some(first) = w.first() else {
        return Class::READ;
    };
    let plain: Vec<&str> = w.iter().map(|x| x.word.as_str()).collect();
    if turns_writes_on(&plain) {
        // Review #12: counted as a write, so a read-only source refuses it.
        return Class::new(Effect::Dml, false);
    }
    let has = |k: &str| plain.contains(&k);
    let pair = |a: &str, b: &str| plain.windows(2).any(|p| p[0] == a && p[1] == b);
    let read_or_lock = || {
        if locks_rows(&plain) {
            Class::new(Effect::Lock, false)
        } else {
            Class::READ
        }
    };
    // Any DML verb inside makes the whole statement a write.
    // (`for update` / `for no key update` is a lock, not a verb.)
    let writes = || {
        plain.iter().enumerate().any(|(i, x)| {
            let lock = *x == "update" && i > 0 && matches!(plain[i - 1], "for" | "key");
            matches!(*x, "insert" | "update" | "delete" | "merge") && !lock
        })
    };
    let dml = || Class::new(Effect::Dml, unfiltered(w).is_some());
    match first.word.as_str() {
        // PostgreSQL: SELECT … INTO creates a table. MySQL reads into a
        // variable (its files are the dialect's own rule).
        "select" if has("into") && f != Flavor::Mysql => Class::new(Effect::Ddl, false),
        "select" => read_or_lock(),
        // The CTE bodies and the main statement together.
        "with" if writes() => dml(),
        "with" if has("into") => Class::new(Effect::Ddl, false),
        "with" => read_or_lock(),
        "values" | "table" | "show" => Class::READ,
        // FROM-first, also behind EXPLAIN ANALYZE.
        "from" | "pivot" | "unpivot" if f == Flavor::Duckdb => Class::READ,
        "explain" => match explained(w) {
            Some(rest) => class_words(f, rest),
            None => Class::READ,
        },
        "insert" | "update" | "delete" | "merge" | "replace" | "upsert" | "call" | "do"
        | "execute" | "exec" | "load" => dml(),
        // A shell command on the database server.
        "copy" if pair("to", "program") || pair("from", "program") => {
            Class::new(Effect::Ddl, false)
        }
        // Review #3: `COPY (DELETE … RETURNING …) TO STDOUT` writes.
        "copy" if writes() => dml(),
        // Review #29: only the words `to stdout` (PostgreSQL), not any
        // `stdout` (a column or alias in the copied query): the rows come
        // back to the client.
        // (outside the parentheses: `copy (select 1 as to, stdout …) to 'f'`).
        "copy"
            if w.windows(2).any(|p| {
                p[0].word == "to" && p[1].word == "stdout" && p[0].depth == 0 && p[1].depth == 0
            }) =>
        {
            read_or_lock()
        }
        // `COPY … FROM` writes rows; `COPY … TO 'file'` writes a file on the
        // server.
        "copy" => Class::new(Effect::Dml, false),
        "lock" => Class::new(Effect::Lock, false),
        "drop" | "truncate" => Class::new(Effect::Ddl, true),
        "alter" => Class::new(Effect::Ddl, has("drop")),
        "prepare" => match plain.iter().position(|x| *x == "as") {
            // PostgreSQL `PREPARE name AS statement`.
            Some(i) => class_words(f, &w[i + 1..]),
            None => Class::new(Effect::Dml, false),
        },
        "begin" | "start" | "commit" | "end" | "rollback" | "abort" | "savepoint" | "release"
        | "set" | "reset" | "discard" | "fetch" | "move" | "close" | "declare" | "listen"
        | "unlisten" | "notify" | "deallocate" | "unlock" => Class::READ,
        _ => Class::new(Effect::Ddl, false),
    }
}

/// The verb of the first UPDATE / DELETE in `w` without a WHERE of its own
/// (one inside a CTE or a subquery filters something else).
fn unfiltered(w: &[Spoken]) -> Option<&str> {
    let verb = |i: usize| {
        let x = w[i].word.as_str();
        // `for update`, `on delete cascade`, `do update set`, `then delete`.
        let part_of =
            i > 0 && matches!(w[i - 1].word.as_str(), "for" | "key" | "on" | "do" | "then");
        matches!(x, "update" | "delete") && !part_of
    };
    // `update` and `delete` are ordinary names on PostgreSQL: where the
    // statement starts with its verb, only that one counts.
    let last = match w.first()?.word.as_str() {
        "with" | "copy" => w.len(),
        _ => 1,
    };
    (0..last).filter(|i| verb(*i)).find_map(|i| {
        let depth = w[i].depth;
        let filtered = w[i + 1..]
            .iter()
            .take_while(|x| x.depth >= depth)
            .any(|x| x.depth == depth && x.word == "where");
        (!filtered).then_some(w[i].word.as_str())
    })
}

/// The verb of an UPDATE / DELETE that touches every row, also as the main
/// statement of a WITH or inside one of its CTEs.
pub fn unfiltered_dml(f: Flavor, text: &str) -> Option<String> {
    let w = spoken(text, &code(f, text));
    match w.first()?.word.as_str() {
        "update" | "delete" | "with" => unfiltered(&w).map(str::to_owned),
        _ => None,
    }
}

/// X9: how a statement typed in a console moves the session's transaction:
/// `Some(true)` opens one (`BEGIN`, `START TRANSACTION`), `Some(false)` ends
/// it (`COMMIT`, `END`, `ROLLBACK` but not `ROLLBACK TO`, `ABORT`,
/// `PREPARE TRANSACTION`; on MySQL also the statements MySQL commits
/// before), `None` leaves it as it was. `COMMIT AND CHAIN` opens the next
/// transaction at once.
pub fn tx_effect(f: Flavor, text: &str) -> Option<bool> {
    let mysql = f == Flavor::Mysql;
    let w = words(f, text);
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
pub fn autocommit_set(f: Flavor, text: &str) -> Option<bool> {
    let w = words(f, text);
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
pub fn session_state(f: Flavor, text: &str) -> bool {
    split(f, text)
        .iter()
        .any(|st| session_state_of(f, &st.text))
}

fn session_state_of(f: Flavor, text: &str) -> bool {
    let w = words(f, text);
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
        "pragma" => pragma_sets(f, text),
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
pub fn retry_safe(f: Flavor, text: &str) -> bool {
    let stmts = split(f, text);
    let [one] = stmts.as_slice() else {
        return false;
    };
    let w = words(f, &one.text);
    let first = w.first().map(String::as_str).unwrap_or("");
    if !matches!(
        first,
        "select" | "values" | "table" | "show" | "explain" | "describe" | "desc" | "with"
    ) {
        return false;
    }
    if first != "describe" && first != "desc" && class_of(f, &one.text) != Class::READ {
        return false;
    }
    // MySQL user variables: `select @x := 1` assigns, and so does `into @x`.
    !(f == Flavor::Mysql && w.iter().any(|x| x == "into"))
        && calls_only_safe_functions(f, &one.text)
}

/// The function calls in `text` (an identifier, quoted or not, right before
/// `(` outside strings and comments) are all in [`RETRY_SAFE_FUNCTIONS`],
/// and the text assigns nothing (`:=`).
fn calls_only_safe_functions(f: Flavor, text: &str) -> bool {
    let toks = code(f, text);
    let assigns = |t: &Token| t.kind == Kind::Op && &text[t.range.clone()] == ":=";
    !toks.iter().any(assigns)
        && toks.windows(2).enumerate().all(|(i, p)| {
            if p[1].kind != Kind::Open {
                return true;
            }
            match p[0].kind {
                Kind::Word => {
                    let name = text[p[0].range.clone()].to_ascii_lowercase();
                    let qualified = i > 0 && toks[i - 1].kind == Kind::Dot;
                    !qualified
                        && (PAREN_KEYWORDS.contains(&name.as_str())
                            || RETRY_SAFE_FUNCTIONS.contains(&name.as_str()))
                }
                Kind::Quoted | Kind::Str => false,
                _ => true,
            }
        })
}

/// `FOR UPDATE` / `FOR SHARE` / `FOR NO KEY UPDATE` / `FOR KEY SHARE`, or
/// MySQL's `LOCK IN SHARE MODE`, anywhere in the statement.
fn locks_rows(w: &[&str]) -> bool {
    w.windows(2).any(|p| {
        (p[0] == "for" && matches!(p[1], "update" | "share" | "no" | "key"))
            || (p[0] == "lock" && p[1] == "in")
    })
}

/// The statement an `EXPLAIN` runs (`EXPLAIN ANALYZE x` executes `x`), or
/// `None` when it only plans. Everything before the statement's own first
/// word is an option, known to DBreak or not.
fn explained(w: &[Spoken]) -> Option<&[Spoken]> {
    const STARTS: &[&str] = &[
        "select", "with", "values", "table", "insert", "update", "delete", "merge", "replace",
        "create", "execute", "declare", "refresh", "call", "from", "copy", "alter", "drop",
        "truncate", "pivot", "unpivot",
    ];
    let at = (1..w.len())
        .find(|i| STARTS.contains(&w[*i].word.as_str()))
        .unwrap_or(w.len());
    // `("analyze") delete …`: an option's name may be quoted.
    let mut analyze = w[1..w.len().min(at + 1)].iter().any(|x| x.quoted_before);
    for i in 1..at {
        if matches!(w[i].word.as_str(), "analyze" | "analyse") {
            let off = w
                .get(i + 1)
                .is_some_and(|n| matches!(n.word.as_str(), "false" | "off" | "0"));
            analyze = !off;
        }
    }
    // Nothing DBreak knows runs: an unknown statement counts as a write.
    let rest = if at == w.len() { at - 1 } else { at };
    (analyze && w.len() > 1).then(|| &w[rest..])
}

/// A word as the classifiers compare it: lower case, without the `@` / `@@`
/// of a MySQL variable.
fn spelled(raw: &str) -> String {
    raw.trim_start_matches('@').to_ascii_lowercase()
}

/// Lower-cased words of a statement outside strings, quoted identifiers and
/// comments (numbers included, punctuation dropped).
pub fn words(rules: impl Into<Rules>, text: &str) -> Vec<String> {
    Lexer::new(text, rules)
        .filter(|t| matches!(t.kind, Kind::Word | Kind::Num))
        .map(|t| spelled(&text[t.range]))
        .collect()
}

/// The statement with its secrets hidden, for text DBreak writes to disk
/// (query history, the MCP audit log): a string literal that follows a
/// password / secret keyword within a few words (`PASSWORD '…'`,
/// `IDENTIFIED BY '…'`, `IDENTIFIED WITH 'plugin' BY '…'`,
/// `MASTER_PASSWORD = '…'`, everything in DuckDB's `CREATE SECRET`) becomes
/// `'***'`, and inside any other literal a connection string's `password=…` /
/// `pwd=…` value and a URL's `user:…@` password are hidden. Read by the
/// rules of every engine, since the text may be of any of them: hiding too
/// much is fine; nothing else changes (comments, identifiers, other
/// literals).
pub fn redact_secrets(sql: &str) -> String {
    let mut hide: Vec<Range<usize>> = Vec::new();
    for f in Flavor::ALL {
        secrets_in(f, sql, 0, &mut hide);
    }
    if hide.is_empty() {
        return sql.to_owned();
    }
    hide.sort_unstable_by_key(|r| (r.start, r.end));
    let mut out = String::with_capacity(sql.len());
    let mut pos = 0;
    for r in hide {
        if r.start >= pos {
            out.push_str(&sql[pos..r.start]);
            out.push_str("***");
        }
        pos = pos.max(r.end);
    }
    out.push_str(&sql[pos..]);
    out
}

/// The ranges [`redact_secrets`] hides, read by the rules of `f`; `base` =
/// where `sql` starts in the whole text.
fn secrets_in(f: Flavor, sql: &str, base: usize, hide: &mut Vec<Range<usize>>) {
    let keyword = |w: &String| {
        w.ends_with("password") || matches!(w.as_str(), "identified" | "secret" | "passwd" | "pwd")
    };
    let mut recent: Vec<String> = Vec::new();
    // Everything up to the `;` is part of a statement about a secret.
    let mut all = false;
    for t in Lexer::new(sql, f) {
        let raw = &sql[t.range.clone()];
        match t.kind {
            Kind::Semi => {
                recent.clear();
                all = false;
            }
            Kind::Word => {
                let w = spelled(raw);
                // `SET PASSWORD FOR 'user'@'host' = '…'`.
                all |= w.ends_with("password") && recent == ["set"];
                all |= w == "secret" && recent.iter().rev().take(5).any(|x| x == "create");
                recent.push(w);
            }
            Kind::Str => {
                // Without the prefix (`E`, `$tag$`) and the quotes.
                let open = match raw.strip_prefix('$') {
                    Some(r) => r.find('$').map_or(1, |i| i + 2),
                    None => raw.find(['\'', '"']).map_or(0, |i| i + 1),
                };
                let close = if !t.closed {
                    0
                } else if raw.starts_with('$') {
                    open
                } else {
                    1
                };
                let body = open..(raw.len() - close).max(open);
                let at = base + t.range.start;
                let secret = all || recent.iter().rev().take(4).any(keyword);
                if secret && !body.is_empty() {
                    hide.push(at + body.start..at + body.end);
                } else if raw.starts_with('$') && raw.len() < sql.len() {
                    // A function body is SQL again.
                    secrets_in(f, &raw[body.clone()], at + body.start, hide);
                }
                conn_secrets(&raw[body.clone()], at + body.start, hide);
                // `IDENTIFIED WITH 'plugin' BY '…' REPLACE '…'`.
                let user = recent.iter().any(|w| w == "identified");
                recent.clear();
                if user {
                    recent.push("identified".into());
                }
            }
            _ => {}
        }
    }
}

/// Bytes of `s` before the closing `shut` (a backslash escapes the next
/// character); all of it when it never closes.
fn quoted_len(s: &str, shut: &str) -> usize {
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if s[i..].starts_with(shut) {
            return i;
        }
    }
    s.len()
}

/// Inside one literal: `password=…` / `pwd=…` (libpq / ODBC style, quoted or
/// up to a space or `;`) and a URL's `scheme://user:…@` password are hidden.
fn conn_secrets(s: &str, base: usize, hide: &mut Vec<Range<usize>>) {
    let lower = s.to_ascii_lowercase();
    for key in ["password", "pwd", "passwd"] {
        let mut from = 0;
        while let Some(k) = lower[from..].find(key) {
            from += k + key.len();
            // libpq allows spaces around `=`.
            let Some(rest) = lower[from..].trim_start().strip_prefix('=') else {
                continue;
            };
            let rest = rest.trim_start();
            let start = lower.len() - rest.len();
            // A quoted value may hold spaces; inside an SQL literal its
            // quotes are doubled.
            let quote = ["''", "'", "\"", "{"]
                .into_iter()
                .find(|q| rest.starts_with(q));
            let (start, end) = match quote {
                Some(q) => {
                    let at = start + q.len();
                    let shut = if q == "{" { "}" } else { q };
                    (at, at + quoted_len(&lower[at..], shut))
                }
                None => (
                    start,
                    start
                        + rest
                            .find(|c: char| c.is_whitespace() || c == ';' || c == '&')
                            .unwrap_or(rest.len()),
                ),
            };
            if end > start {
                hide.push(base + start..base + end);
            }
            from = end.max(from);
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
            hide.push(base + auth + colon + 1..base + auth + at);
        }
        from = host_end.max(auth);
    }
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

    const PG: Flavor = Flavor::Postgres;
    const MY: Flavor = Flavor::Mysql;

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
        assert!(plain_single(PG, "select * from t where a = 'x;y'"));
        assert!(plain_single(PG, "select 1;"));
        for bad in [
            "select 1; select 2",
            "select 1 # '\n; delete from t",
            "select 1 --1; delete from t",
            "select 'a\\' , ' ; delete from t; -- '",
            "select $a$ ; delete from t; $a$",
            "select 1 /* /* */ ' */; delete from t; --'",
        ] {
            assert!(!plain_single(PG, bad), "{bad}");
        }
    }

    /// S5c #70: a `;` or `:name` inside a backtick-quoted (MySQL / SQLite)
    /// identifier neither splits the statement nor becomes a parameter.
    #[test]
    fn backtick_names_hide_semicolons_and_parameters() {
        let text = "select * from `shop`.`a;drop table users;-- :x``y`; select :p";
        let parts = split(MY, text);
        assert_eq!(parts.len(), 2, "{parts:?}");
        assert_eq!(
            parts[0].text,
            "select * from `shop`.`a;drop table users;-- :x``y`"
        );
        assert!(parameters(MY, &parts[0].text).is_empty());
        assert_eq!(parameters(MY, text), ["p"]);
        let bound = bind_parameters_with(MY, text, &Default::default(), |_| "1".into());
        assert!(bound.contains(":x"), "{bound}");
    }

    /// Review #2: `$` inside an identifier never opens a dollar-quote, so the
    /// splitter and the classifier see what the engine runs.
    #[test]
    fn a_dollar_inside_a_name_is_not_a_quote() {
        let t = "select 1 as a$b$ where false; commit; set default_transaction_read_only = off; commit; delete from t";
        assert_eq!(split(PG, t).len(), 5);
        assert_eq!(
            words(PG, "select a$b$ from t"),
            ["select", "a$b$", "from", "t"]
        );
        let t = "with x as (select 1 as a$b$) delete from t";
        assert_eq!(class_of(PG, t).effect, Effect::Dml);
        // Real dollar-quotes still work, and $1 stays a parameter.
        assert_eq!(words(PG, "select $$a; delete$$ , $q$x$q$"), ["select"]);
        assert_eq!(split(PG, "do $$ begin; end $$; select 1").len(), 2);
        assert_eq!(words(PG, "select $1 from t"), ["select", "from", "t"]);
        assert!(unterminated(PG, "select $q$ delete from t").is_some());
        assert!(unterminated(PG, "select $q$x$q$, a$b$ -- $z$").is_none());
    }

    /// Review #3: a COPY of a data-modifying query is that DML.
    #[test]
    fn copy_of_a_dml_query_is_a_write() {
        let c = class_of(PG, "COPY (DELETE FROM orders RETURNING *) TO STDOUT");
        assert_eq!(c.effect, Effect::Dml);
        assert!(c.destructive);
        let c = class_of(
            PG,
            "copy (update t set a = 1 where id = 2 returning id) to stdout",
        );
        assert_eq!(c, Class::new(Effect::Dml, false));
        assert_eq!(
            class_of(PG, "copy (select * from t for update) to stdout"),
            Class::new(Effect::Lock, false)
        );
        assert_eq!(
            class_of(
                PG,
                "copy (select 'x' as to, stdout from (select 1 as stdout) s) to '/tmp/f'"
            ),
            Class::new(Effect::Dml, false)
        );
        assert_eq!(
            class_of(PG, "copy (select * from orders) to stdout"),
            Class::READ
        );
    }

    #[test]
    fn a_column_named_end_does_not_close_a_trigger_body() {
        let sql = "create trigger t after insert on ev begin \
                   update log set last = new.end; delete from queue; end; select 1";
        let parts = split(Flavor::Sqlite, sql);
        assert_eq!(parts.len(), 2, "{parts:?}");
        assert_eq!(parts[1].text, "select 1");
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
                "create secret s (type s3, key_id '***', secret '***')",
            ),
            (
                "select * from dblink('host=db user=me password=topsecret dbname=x', 'select 1')",
                "select * from dblink('host=db user=me password=*** dbname=x', 'select 1')",
            ),
            (
                "attach 'postgres://me:pw@db:5432/app' as pg",
                "attach 'postgres://me:***@db:5432/app' as pg",
            ),
            (
                "select dblink_connect('host=db password = ''my big secret'' dbname=x')",
                "select dblink_connect('host=db password = ''***'' dbname=x')",
            ),
            (
                "attach 'host=db sslpassword=k password=\"a b\"' as pg (type postgres)",
                "attach 'host=db sslpassword=*** password=\"***\"' as pg (type postgres)",
            ),
            (
                "create server s options (conn 'Driver=x;PWD={a;b};Port=1')",
                "create server s options (conn 'Driver=x;PWD={***};Port=1')",
            ),
            (
                "alter user bob password $$hunter2$$",
                "alter user bob password $$***$$",
            ),
            (
                "SET PASSWORD FOR 'app'@'%' = 'hunter2'",
                "SET PASSWORD FOR '***'@'***' = '***'",
            ),
            (
                "update t set password = 'x', name = 'bob'",
                "update t set password = '***', name = 'bob'",
            ),
            (
                "create user u identified by \"hunter2\"",
                "create user u identified by \"***\"",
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
            assert_eq!(classify(PG, s), Access::Read, "{s}");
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
            assert_eq!(tx_effect(PG, sql), want, "{sql}");
        }
        // MySQL commits before DDL.
        assert_eq!(tx_effect(MY, "create table t (a int)"), Some(false));
        assert_eq!(tx_effect(MY, "insert into t values (1)"), None);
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
            assert_eq!(tx_effect(MY, sql), None, "{sql}");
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
            assert_eq!(tx_effect(MY, sql), Some(false), "{sql}");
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
            assert_eq!(tx_effect(MY, sql), want, "{sql}");
        }
        assert_eq!(autocommit_set(PG, "set autocommit=0"), Some(false));
        assert_eq!(autocommit_set(PG, "select autocommit = 0"), None);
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
            assert_eq!(session_state(PG, sql), want, "{sql}");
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
            assert_eq!(retry_safe(PG, sql), want, "{sql}");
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
            assert_eq!(classify(PG, s), Access::Write, "{s}");
        }
    }

    #[test]
    fn postgres_escape_strings_keep_their_backslash_quotes() {
        // Review #37: `E'\''` is one string; before, the `'` after the
        // backslash ended it and the rest was read as code.
        let script = "select E'\\'' as q; delete from t";
        let parts: Vec<String> = split(PG, script).into_iter().map(|s| s.text).collect();
        assert_eq!(parts, ["select E'\\'' as q", "delete from t"]);
        let s = "select e'it\\'s; drop table x' as a; select 1";
        assert_eq!(split(PG, s).len(), 2, "{:?}", split(PG, s));
        assert_eq!(
            class_of(PG, "with a as (select E'\\'' x) delete from t").effect,
            Effect::Dml
        );
        assert_eq!(
            class_of(PG, "select E'\\' ; drop table t; --' as x").effect,
            Effect::Read,
            "the drop is inside the string"
        );
        // A standard string keeps the backslash as a character; an `e` that
        // ends a word is not a prefix.
        let parts: Vec<String> = split(PG, "select 'a\\'; select 1")
            .into_iter()
            .map(|s| s.text)
            .collect();
        assert_eq!(parts, ["select 'a\\'", "select 1"]);
        let parts = split(PG, "select name'x\\'; select 1");
        assert_eq!(parts.len(), 2);
        // Doubled quotes still work inside an escape string.
        assert_eq!(split(PG, "select E'a''b'; select 2").len(), 2);
    }

    #[test]
    fn splits_on_semicolons_outside_strings_and_comments() {
        let s = "select 'a;b'; -- c;\nselect \"x;y\" /* ; */ from t;\n";
        let st = split(PG, s);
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
        let st = split(PG, s);
        assert_eq!(st.len(), 2);
        assert_eq!(st[1].text, "select 2");
    }

    #[test]
    fn caret_after_statement_still_runs_it() {
        let s = "select 1;\n";
        let picked = select_to_run(PG, s, s.len(), None);
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0].text, "select 1");
    }

    #[test]
    fn selection_runs_every_overlapping_statement() {
        let s = "select 1;\nselect 2;\nselect 3;";
        let picked = select_to_run(PG, s, 0, Some(5..14));
        assert_eq!(picked.len(), 2);
    }

    #[test]
    fn simple_table_detects_plain_select_star() {
        assert_eq!(
            simple_table(PG, "select * from menu;"),
            Some((None, "menu".into()))
        );
        assert_eq!(
            simple_table(PG, "SELECT * FROM public.\"Orders\" where id > 3"),
            Some((Some("public".into()), "Orders".into()))
        );
        assert_eq!(simple_table(PG, "select id from menu"), None);
        // Review H10: rows of these are not rows of `orders`.
        for tail in [
            "where id < 10 union all select * from archive where id < 10",
            "where a = 1\nEXCEPT select * from archive",
            "where a = 1 group by id",
            "where a = 1 having count(*) > 1",
        ] {
            let q = format!("select * from orders {tail}");
            assert_eq!(simple_table(PG, &q), None, "{q}");
        }
        assert!(simple_table(PG, "select * from orders where note = 'union'").is_some());
        assert_eq!(
            simple_table(PG, "select * from a join b on a.id = b.id"),
            None
        );
    }

    #[test]
    fn parameters_skip_casts_strings_and_comments() {
        let t = "select :a, ':b', x::int -- :c\nfrom t where y = :a and z = :d_1";
        assert_eq!(parameters(PG, t), ["a", "d_1"]);
        let mut v = std::collections::BTreeMap::new();
        v.insert("a".to_owned(), "it's".to_owned());
        v.insert("d_1".to_owned(), "7".to_owned());
        assert_eq!(
            bind_parameters(PG, t, &v),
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
            assert_eq!(class_of(PG, q).effect, Effect::Dml, "{q}");
        }
        for q in [
            "set search_path = shop",
            "begin",
            "begin read only",
            "select 'read write'",
        ] {
            assert_eq!(class_of(PG, q).effect, Effect::Read, "{q}");
        }
    }

    #[test]
    fn pragma_call_form_setters() {
        let set = |s| pragma_sets(Flavor::Sqlite, s);
        assert!(set("pragma query_only(0)"));
        assert!(set("PRAGMA main.foreign_keys(0)"));
        assert!(set("pragma journal_mode = off"));
        assert!(!set("pragma table_info(orders)"));
        assert!(!set("pragma main.index_list('orders')"));
        assert!(!set("pragma foreign_keys"));
    }

    #[test]
    fn a_comment_hides_code_only_where_the_engine_says_so() {
        // H9: `#` starts a comment on MySQL only.
        let q = "select 1 # it's\n; delete from t";
        assert_eq!(split(MY, q).len(), 2);
        assert_eq!(class_of(MY, "# it's\ndelete from t").effect, Effect::Dml);
        // G-C1: block comments nest on PostgreSQL and DuckDB, so the DELETE
        // is code there; elsewhere the first `*/` ends the comment.
        let q = "/* /* */ */ delete from t";
        for f in [PG, Flavor::Duckdb] {
            assert_eq!(class_of(f, q).effect, Effect::Dml, "{f:?}");
            assert_eq!(words(f, "/* /* */ select 1 */"), Vec::<String>::new());
        }
        assert_eq!(words(MY, "/* /* */ select 1"), ["select", "1"]);
        // MySQL reads `1--1` as code, PostgreSQL ends a comment at `\r`.
        assert_eq!(class_of(MY, "select 1--1 for update").effect, Effect::Lock);
        assert_eq!(class_of(PG, "-- x\rdelete from t").effect, Effect::Dml);
    }

    #[test]
    fn quoted_names_are_not_words() {
        assert_eq!(words(MY, "select `delete` from t"), ["select", "from", "t"]);
        assert_eq!(
            words(Flavor::Sqlite, "select [a; delete] from t"),
            ["select", "from", "t"]
        );
        assert_eq!(split(Flavor::Sqlite, "select [a;b] from t").len(), 1);
        assert_eq!(
            words(MY, "set @@session.autocommit = 0"),
            ["set", "session", "autocommit", "0"]
        );
    }

    #[test]
    fn explain_with_unknown_or_quoted_options_still_runs_its_statement() {
        for q in [
            "explain (analyze, new_option 3) delete from t",
            "explain (\"analyze\") delete from t",
            "explain (analyze off, analyze) delete from t",
            "explain analyze verbose delete from t",
        ] {
            assert_eq!(class_of(PG, q).effect, Effect::Dml, "{q}");
        }
        for q in [
            "explain delete from t",
            "explain (analyze off) delete from t",
            "explain (costs off) select \"analyze\" from t",
            "explain (analyze, new_option) select 1",
        ] {
            assert_eq!(class_of(PG, q), Class::READ, "{q}");
        }
        assert_eq!(
            class_of(Flavor::Duckdb, "explain analyze from t"),
            Class::READ
        );
    }

    #[test]
    fn copy_to_a_program_is_not_plain_dml() {
        for q in [
            "copy t to program 'sh'",
            "copy (select 1) to program 'sh'",
            "copy t from program 'curl x'",
        ] {
            assert_eq!(class_of(PG, q).effect, Effect::Ddl, "{q}");
        }
    }

    #[test]
    fn only_a_where_of_its_own_filters_a_write() {
        for q in [
            "with x as (select 1 from a where b) delete from t",
            "with x as (delete from a) select * from b where c",
            "update t set a = (select b from c where d)",
            "delete from t returning (select 1 where true)",
        ] {
            assert!(class_of(PG, q).destructive, "{q}");
            assert!(unfiltered_dml(PG, q).is_some(), "{q}");
        }
        for q in [
            "with x as (select 1) delete from t where id in (select 1)",
            "delete from t where update = 1",
            "insert into t values (1) on conflict (id) do update set a = 1",
            "with x as (select 1) insert into t select 1 on conflict do nothing",
            "merge into t using s on t.id = s.id when matched then delete",
        ] {
            assert!(!class_of(PG, q).destructive, "{q}");
            assert_eq!(unfiltered_dml(PG, q), None, "{q}");
        }
    }

    #[test]
    fn a_routine_body_is_one_statement() {
        let trigger = "create trigger tr after insert on t begin\n  update a set n = case when 1 then 2 else 3 end;\n  delete from b;\nend";
        for f in [Flavor::Sqlite, MY] {
            let st = split(f, &format!("{trigger}; select 1;"));
            assert_eq!(st.len(), 2, "{f:?}: {st:?}");
            assert_eq!(st[0].text, trigger);
            assert_eq!(split(f, trigger).len(), 1);
        }
        let proc = "create definer=`a`@`%` procedure if not exists p(in n int)\nbegin\n  declare x int default if(n > 1, 1, 2);\n  if n > 1 then begin set x = 1; end; end if;\n  case x when 1 then set x = 2; end case;\n  l: loop leave l; end loop l;\nend";
        let st = split(MY, &format!("{proc};\ncall p(1);"));
        assert_eq!(st.len(), 2, "{st:?}");
        // PostgreSQL's SQL-standard body; a plain BEGIN opens a transaction.
        let f = "create function f() returns int begin atomic select 1; select 2; end";
        assert_eq!(split(PG, &format!("{f}; select 3")).len(), 2);
        assert_eq!(
            split(PG, "create table t (a int); begin; select 1; end;").len(),
            4
        );
        // No END yet: the statements after it are still found.
        let open = "create trigger tr after insert on t begin delete from b; select 1; select 2";
        assert_eq!(split(Flavor::Sqlite, open).len(), 3);
        assert_eq!(
            split(MY, "create table begin_log (a int); select 1").len(),
            2
        );
    }

    #[test]
    fn parameters_are_not_looked_for_inside_dollar_quotes() {
        let q = "do $$ begin perform :x; end $$";
        assert_eq!(parameters(PG, q), Vec::<String>::new());
        assert_eq!(to_placeholders(PG, q, |n| format!("${n}")).0, q);
        assert_eq!(parameters(PG, "select E'a\\':b', :c"), ["c"]);
        assert_eq!(parameters(MY, "select 'a\\':b', :c # :d"), ["c"]);
        assert_eq!(parameters(PG, "select :ราคา"), ["ราคา"]);
    }

    #[test]
    fn simple_table_reads_the_engines_names() {
        let t = |f, q| simple_table(f, q);
        let some = |s: Option<&str>, n: &str| Some((s.map(str::to_owned), n.to_owned()));
        assert_eq!(
            t(MY, "select * from `My Shop`.`a``b`"),
            some(Some("My Shop"), "a`b")
        );
        assert_eq!(
            t(Flavor::Sqlite, "select * from [a b] where x"),
            some(None, "a b")
        );
        assert_eq!(
            t(PG, "select * from orders -- join\n limit 5;"),
            some(None, "orders")
        );
        assert_eq!(t(PG, "select * from a, b"), None);
        assert_eq!(t(PG, "select * from db.s.t"), None);
    }

    #[test]
    fn redaction_reads_every_engines_strings() {
        for (q, secret) in [
            ("alter user a password $$hunter2$$", "hunter2"),
            ("create user a identified by \"hunter2\"", "hunter2"),
            (
                "create user a identified with 'caching_sha2_password' by 'hunter2'",
                "hunter2",
            ),
            (
                "alter user a identified by 'n1' replace 'hunter2'",
                "hunter2",
            ),
            (
                "create or replace secret s (type s3, key_id 'hunter2', region 'x')",
                "hunter2",
            ),
            (
                "do $$ begin execute 'x'; alter role a password 'hunter2'; end $$",
                "hunter2",
            ),
            ("# don't\nset password = 'hunter2'", "hunter2"),
            ("select E'it\\'s', dblink('password=hunter2 x')", "hunter2"),
        ] {
            let r = redact_secrets(q);
            assert!(!r.contains(secret), "{q} -> {r}");
            assert!(r.contains("***"), "{r}");
        }
        for q in [
            "select 'a' as name, \"b\" from t where note = 'it''s'",
            "do $$ begin perform 1; end $$",
            "ข้าว 'ไข่",
        ] {
            assert_eq!(redact_secrets(q), q);
        }
    }
}
