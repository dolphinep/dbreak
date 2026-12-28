//! W4a: SQL formatter (pure, UI-free).
//!
//! Rules (our own house style, close to what database IDEs do by default):
//! * keywords upper- or lower-cased per setting (or left alone); identifiers,
//!   function names, strings, quoted names and comments are never touched;
//! * one clause per line (`SELECT`, `FROM`, `WHERE`, `GROUP BY`, …); a clause
//!   whose body is a single short item stays on its line (`FROM orders o`);
//! * select lists / `SET` / `GROUP BY` / `ORDER BY` / `VALUES` / `RETURNING`
//!   put one item per line, indented, the comma at the end of the line;
//! * `WHERE` / `HAVING` conditions one per line, `AND` / `OR` leading (the
//!   `AND` of `BETWEEN … AND …` stays put); joins one per line under `FROM`,
//!   extra join conditions indented under their join;
//! * a parenthesised subquery (`(SELECT …`, `(WITH …`, `(VALUES …`) opens a
//!   block one level deeper and closes on its own line; other parentheses
//!   (calls, `IN (1, 2)`, window specs) stay inline;
//! * CTEs: `WITH a AS (` … `),` / `b AS (` … `)` at the statement's level;
//!   `CREATE TABLE t (` puts one column / constraint per line;
//! * comments stay where they were relative to their neighbours: a comment that
//!   started its own line keeps its own line, a trailing one stays at the end of
//!   the line it followed (a `,` still goes in front of it);
//! * statements are separated by `;` and one blank line;
//! * `:name`, `$1`, `?` parameters and `::` casts are single tokens.
//!
//! Every decision is made from the tokens (never from the input's spacing),
//! so formatting twice gives the same text (tested over the fixtures).

use std::ops::Range;

/// How keywords are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeywordCase {
    #[default]
    Upper,
    Lower,
    /// Leave keywords as typed.
    Keep,
}

impl KeywordCase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Upper => "UPPER",
            Self::Lower => "lower",
            Self::Keep => "as typed",
        }
    }
}

/// Lexical flavour of the engine (quoting and comment rules differ).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Flavor {
    #[default]
    Postgres,
    /// Backticks, `#` comments, backslash escapes in strings.
    Mysql,
    /// Backticks, `?` / `?1` parameters.
    Sqlite,
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub case: KeywordCase,
    pub flavor: Flavor,
    /// Spaces per indent level.
    pub indent: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            case: KeywordCase::Upper,
            flavor: Flavor::Postgres,
            indent: 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Word,
    /// `"name"` / `` `name` ``.
    Quoted,
    /// `'…'`, `E'…'`, `$tag$…$tag$`.
    Str,
    Num,
    /// `:name`, `$1`, `?`, `?1`.
    Param,
    Op,
    Open,
    Close,
    Comma,
    Semi,
    Dot,
    LBracket,
    RBracket,
    LineComment,
    BlockComment,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: Kind,
    pub range: Range<usize>,
    /// A line break separates this token from the previous one (or it is the
    /// first token).
    pub own_line: bool,
}

fn ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

fn ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

/// Multi-character operators, longest first.
const OPS: &[&str] = &[
    "->>", "#>>", "!~*", "<=>", "::", "<>", "!=", "<=", ">=", "||", "->", "#>", "@>", "<@", "&&",
    "!~", "~*", "<<", ">>", ":=", "=>", "?|", "?&",
];

/// Split `text` into tokens (whitespace dropped, comments kept).
pub fn tokenize(text: &str, flavor: Flavor) -> Vec<Token> {
    let b = text.as_bytes();
    let n = b.len();
    let mut out = Vec::new();
    let mut i = 0;
    let mut newline = true;
    let quoted_end = |mut j: usize, q: u8, backslash: bool| -> usize {
        // j is just after the opening quote.
        while j < n {
            if backslash && b[j] == b'\\' {
                j += 2;
                continue;
            }
            if b[j] == q {
                if j + 1 < n && b[j + 1] == q {
                    j += 2;
                    continue;
                }
                return j + 1;
            }
            j += 1;
        }
        n
    };
    while i < n {
        let c = b[i];
        if c.is_ascii_whitespace() {
            if c == b'\n' {
                newline = true;
            }
            i += 1;
            continue;
        }
        let start = i;
        let next = b.get(i + 1).copied();
        let kind = if c == b'-' && next == Some(b'-') || c == b'#' && flavor == Flavor::Mysql {
            while i < n && b[i] != b'\n' {
                i += 1;
            }
            Kind::LineComment
        } else if c == b'/' && next == Some(b'*') {
            i += 2;
            while i < n && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                i += 1;
            }
            i = (i + 2).min(n);
            Kind::BlockComment
        } else if c == b'\'' {
            i = quoted_end(i + 1, b'\'', flavor == Flavor::Mysql);
            Kind::Str
        } else if matches!(c, b'e' | b'E' | b'n' | b'N' | b'x' | b'X' | b'b' | b'B')
            && next == Some(b'\'')
            && !(i > 0 && ident_byte(b[i - 1]))
        {
            let backslash = matches!(c, b'e' | b'E') || flavor == Flavor::Mysql;
            i = quoted_end(i + 2, b'\'', backslash);
            Kind::Str
        } else if c == b'"' {
            i = quoted_end(i + 1, b'"', false);
            Kind::Quoted
        } else if c == b'`' {
            i = quoted_end(i + 1, b'`', false);
            Kind::Quoted
        } else if c == b'$' && next.is_some_and(|d| d.is_ascii_digit()) {
            i += 1;
            while i < n && b[i].is_ascii_digit() {
                i += 1;
            }
            Kind::Param
        } else if c == b'$'
            && let Some(end) = dollar_tag_end(b, i)
        {
            let tag = &b[i..=end];
            let mut j = end + 1;
            loop {
                if j + tag.len() > n {
                    j = n;
                    break;
                }
                if &b[j..j + tag.len()] == tag {
                    j += tag.len();
                    break;
                }
                j += 1;
            }
            i = j;
            Kind::Str
        } else if c == b':' && matches!(next, Some(b':' | b'=')) {
            i += 2;
            Kind::Op
        } else if c == b':' && next.is_some_and(ident_start) {
            i += 1;
            while i < n && ident_byte(b[i]) {
                i += 1;
            }
            Kind::Param
        } else if c == b'@'
            && flavor == Flavor::Mysql
            && next.is_some_and(|d| ident_start(d) || d == b'@')
        {
            i += 1;
            while i < n && (ident_byte(b[i]) || b[i] == b'@') {
                i += 1;
            }
            Kind::Word
        } else if c == b'?' && flavor != Flavor::Postgres {
            i += 1;
            while i < n && b[i].is_ascii_digit() {
                i += 1;
            }
            Kind::Param
        } else if c.is_ascii_digit() || c == b'.' && next.is_some_and(|d| d.is_ascii_digit()) {
            while i < n && (b[i].is_ascii_digit() || b[i] == b'.') {
                i += 1;
            }
            if i < n && matches!(b[i], b'e' | b'E') {
                let mut j = i + 1;
                if j < n && matches!(b[j], b'+' | b'-') {
                    j += 1;
                }
                if j < n && b[j].is_ascii_digit() {
                    i = j;
                    while i < n && b[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            Kind::Num
        } else if ident_start(c) {
            while i < n && ident_byte(b[i]) {
                i += 1;
            }
            Kind::Word
        } else {
            match c {
                b'(' => {
                    i += 1;
                    Kind::Open
                }
                b')' => {
                    i += 1;
                    Kind::Close
                }
                b',' => {
                    i += 1;
                    Kind::Comma
                }
                b';' => {
                    i += 1;
                    Kind::Semi
                }
                b'.' => {
                    i += 1;
                    Kind::Dot
                }
                b'[' => {
                    i += 1;
                    Kind::LBracket
                }
                b']' => {
                    i += 1;
                    Kind::RBracket
                }
                _ if b"+-*/<>=~!@#%^&|?:".contains(&c) => {
                    let rest = &text[i..];
                    let len = OPS
                        .iter()
                        .find(|o| rest.starts_with(**o))
                        .map(|o| o.len())
                        .unwrap_or(1);
                    i += len;
                    Kind::Op
                }
                _ => {
                    i += text[i..].chars().next().map(char::len_utf8).unwrap_or(1);
                    Kind::Other
                }
            }
        };
        let mut end = i;
        if kind == Kind::LineComment {
            end = start + text[start..i].trim_end().len();
        }
        out.push(Token {
            kind,
            range: start..end,
            own_line: newline,
        });
        newline = false;
    }
    out
}

/// End index (the closing `$`) of a `$tag$` opener at `i` (the rule of
/// [`crate::sql`]: never right after an identifier character).
fn dollar_tag_end(b: &[u8], i: usize) -> Option<usize> {
    crate::sql::dollar_tag_end(b, i)
}

/// Words cased as keywords (only when not qualified with a `.`).
const KEYWORDS: &[&str] = &[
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
    "on",
    "join",
    "inner",
    "left",
    "right",
    "full",
    "outer",
    "cross",
    "natural",
    "using",
    "group",
    "by",
    "order",
    "having",
    "limit",
    "offset",
    "fetch",
    "union",
    "all",
    "intersect",
    "except",
    "distinct",
    "insert",
    "into",
    "values",
    "update",
    "set",
    "delete",
    "returning",
    "with",
    "recursive",
    "case",
    "when",
    "then",
    "else",
    "end",
    "asc",
    "desc",
    "nulls",
    "like",
    "ilike",
    "between",
    "exists",
    "over",
    "partition",
    "window",
    "cast",
    "coalesce",
    "nullif",
    "true",
    "false",
    "conflict",
    "do",
    "nothing",
    "create",
    "table",
    "alter",
    "drop",
    "add",
    "primary",
    "foreign",
    "references",
    "unique",
    "constraint",
    "if",
    "replace",
    "lateral",
    "interval",
    "any",
    "some",
    "escape",
    "similar",
    "materialized",
    "temporary",
    "truncate",
    "begin",
    "commit",
    "rollback",
    "explain",
    "analyze",
    "default",
    "cascade",
    "restrict",
    "only",
    "straight_join",
    "ignore",
    "view",
    "index",
    "check",
    "for",
];

/// Keywords that read like functions: no space before their `(`.
const FUNC_KEYWORDS: &[&str] = &[
    "cast", "coalesce", "nullif", "left", "right", "replace", "any", "some",
];

/// First words of a parenthesised block (subquery).
const BLOCK_STARTS: &[&str] = &["select", "with", "values", "insert", "update", "delete"];

/// A token with what the formatter needs to know about it.
#[derive(Clone, Debug)]
struct T<'a> {
    kind: Kind,
    text: &'a str,
    lower: String,
    own_line: bool,
    kw: bool,
    unary: bool,
}

impl T<'_> {
    fn sig(&self) -> bool {
        !matches!(self.kind, Kind::LineComment | Kind::BlockComment)
    }

    fn is(&self, word: &str) -> bool {
        self.kw && self.lower == word
    }
}

fn prepare<'a>(text: &'a str, toks: &[Token]) -> Vec<T<'a>> {
    let mut v: Vec<T<'a>> = toks
        .iter()
        .map(|t| {
            let s = &text[t.range.clone()];
            T {
                kind: t.kind,
                text: s,
                lower: if t.kind == Kind::Word {
                    s.to_ascii_lowercase()
                } else {
                    String::new()
                },
                own_line: t.own_line,
                kw: false,
                unary: false,
            }
        })
        .collect();
    let sig: Vec<usize> = (0..v.len()).filter(|&i| v[i].sig()).collect();
    for (k, &i) in sig.iter().enumerate() {
        let prev = k.checked_sub(1).map(|p| sig[p]);
        let next = sig.get(k + 1).copied();
        if v[i].kind == Kind::Word {
            let dotted = prev.is_some_and(|p| v[p].kind == Kind::Dot)
                || next.is_some_and(|q| v[q].kind == Kind::Dot);
            let pl = prev.map(|p| v[p].lower.clone()).unwrap_or_default();
            let w = v[i].lower.as_str();
            let contextual = (matches!(w, "first" | "last") && pl == "nulls")
                || (w == "key" && matches!(pl.as_str(), "primary" | "foreign" | "duplicate"))
                || (w == "duplicate" && pl == "on")
                || (matches!(w, "rows" | "row") && matches!(pl.as_str(), "first" | "next"));
            v[i].kw = !dotted && (KEYWORDS.contains(&w) || contextual);
        }
        if v[i].kind == Kind::Op && matches!(v[i].text, "-" | "+") {
            v[i].unary = match prev {
                None => true,
                Some(p) => match v[p].kind {
                    Kind::Op | Kind::Open | Kind::Comma | Kind::LBracket | Kind::Semi => true,
                    Kind::Word => {
                        v[p].kw && !matches!(v[p].lower.as_str(), "end" | "null" | "true" | "false")
                    }
                    _ => false,
                },
            };
        }
    }
    v
}

/// The deepest parenthesis nesting (unclosed groups count).
fn paren_depth(toks: &[T]) -> usize {
    let (mut depth, mut max) = (0usize, 0usize);
    for t in toks {
        match t.kind {
            Kind::Open => {
                depth += 1;
                max = max.max(depth);
            }
            Kind::Close => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    max
}

/// Index of the `)` matching the `(` at `open` (or `toks.len()`).
fn matching(toks: &[T], open: usize) -> usize {
    let mut depth = 0usize;
    for (j, t) in toks.iter().enumerate().skip(open) {
        match t.kind {
            Kind::Open => depth += 1,
            Kind::Close => {
                depth -= 1;
                if depth == 0 {
                    return j;
                }
            }
            _ => {}
        }
    }
    toks.len()
}

/// Indices of the significant tokens at paren depth 0 (groups skipped).
fn top_level(toks: &[T]) -> Vec<usize> {
    let mut v = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        if toks[i].sig() {
            v.push(i);
        }
        if toks[i].kind == Kind::Open {
            i = matching(toks, i) + 1;
        } else {
            i += 1;
        }
    }
    v
}

fn is_block(inner: &[T]) -> bool {
    inner
        .iter()
        .find(|t| t.sig())
        .is_some_and(|t| t.kind == Kind::Word && BLOCK_STARTS.contains(&t.lower.as_str()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClauseKind {
    /// Tokens before the first clause keyword (EXPLAIN, CREATE …).
    Lead,
    /// One item per line.
    List,
    /// Conditions, AND / OR leading.
    Cond,
    From,
    With,
    /// Body inline after the keyword.
    Plain,
    /// INSERT: `t (a, b)` keeps the space before the column list.
    Insert,
    /// UNION / INTERSECT / EXCEPT on its own line.
    Alone,
}

struct Clause {
    kind: ClauseKind,
    head: Range<usize>,
    body: Range<usize>,
}

/// Does a clause start at top-level index `k` (into `top`)? Returns its kind
/// and the token index just past its keyword phrase.
fn clause_at(toks: &[T], top: &[usize], k: usize) -> Option<(ClauseKind, usize)> {
    let t = &toks[top[k]];
    if !t.kw {
        return None;
    }
    let prev = k.checked_sub(1).map(|p| &toks[top[p]]);
    let prev_w = prev
        .filter(|p| p.kw)
        .map(|p| p.lower.as_str())
        .unwrap_or("");
    let at = |d: usize| top.get(k + d).map(|&i| &toks[i]);
    let word = |d: usize, w: &str| at(d).is_some_and(|x| x.kind == Kind::Word && x.lower == w);
    let end = |d: usize| top.get(k + d).map(|&i| i + 1).unwrap_or(toks.len());
    let w = t.lower.as_str();
    Some(match w {
        "select" => {
            let mut d = 0;
            if word(1, "distinct") || word(1, "all") {
                d = 1;
                if word(1, "distinct")
                    && word(2, "on")
                    && at(3).is_some_and(|x| x.kind == Kind::Open)
                {
                    // DISTINCT ON (…): the group is one top-level entry.
                    let open = top[k + 3];
                    return Some((ClauseKind::List, matching(toks, open) + 1));
                }
            }
            (ClauseKind::List, end(d))
        }
        "from" if !matches!(prev_w, "distinct" | "delete") => (ClauseKind::From, end(0)),
        "where" => (ClauseKind::Cond, end(0)),
        "having" => (ClauseKind::Cond, end(0)),
        "group" | "order" if word(1, "by") => (ClauseKind::List, end(1)),
        "limit" | "offset" => (ClauseKind::Plain, end(0)),
        "fetch" if word(1, "first") || word(1, "next") => (ClauseKind::Plain, end(0)),
        "union" | "intersect" | "except" => {
            if word(1, "all") || word(1, "distinct") {
                (ClauseKind::Alone, end(1))
            } else {
                (ClauseKind::Alone, end(0))
            }
        }
        "insert" if prev_w != "on" => (ClauseKind::Insert, end(0)),
        "values"
            if prev_w != "default"
                && !prev.is_some_and(|p| matches!(p.kind, Kind::Op | Kind::Comma)) =>
        {
            (ClauseKind::List, end(0))
        }
        "update" if !matches!(prev_w, "do" | "for" | "key" | "on") => (ClauseKind::Plain, end(0)),
        "set" if !(word(1, "null") || word(1, "default")) => (ClauseKind::List, end(0)),
        "delete" if prev_w != "on" => {
            if word(1, "from") {
                (ClauseKind::Plain, end(1))
            } else {
                (ClauseKind::Plain, end(0))
            }
        }
        "returning" => (ClauseKind::List, end(0)),
        "with" if k == 0 => {
            if word(1, "recursive") {
                (ClauseKind::With, end(1))
            } else {
                (ClauseKind::With, end(0))
            }
        }
        "on" if word(1, "conflict") => (ClauseKind::Plain, end(1)),
        "on" if word(1, "duplicate") && word(2, "key") && word(3, "update") => {
            (ClauseKind::List, end(3))
        }
        "window" => (ClauseKind::Plain, end(0)),
        _ => return None,
    })
}

fn split_clauses(toks: &[T]) -> Vec<Clause> {
    let top = top_level(toks);
    let mut out: Vec<Clause> = Vec::new();
    let mut k = 0;
    let mut lead_start = 0;
    let mut first = true;
    while k < top.len() {
        if let Some((kind, head_end)) = clause_at(toks, &top, k) {
            let start = top[k];
            if let Some(last) = out.last_mut() {
                last.body.end = start;
            } else if first && start > 0 {
                out.push(Clause {
                    kind: ClauseKind::Lead,
                    head: 0..0,
                    body: lead_start..start,
                });
            }
            first = false;
            out.push(Clause {
                kind,
                head: start..head_end,
                body: head_end..toks.len(),
            });
            while k < top.len() && top[k] < head_end {
                k += 1;
            }
            lead_start = head_end;
            continue;
        }
        k += 1;
    }
    if out.is_empty() {
        out.push(Clause {
            kind: ClauseKind::Lead,
            head: 0..0,
            body: 0..toks.len(),
        });
    }
    out
}

/// Split at top-level tokens matching `at` (the separators are dropped).
/// Each part comes with whether a separator followed it.
fn split_top<'s, 'a>(toks: &'s [T<'a>], at: impl Fn(&T) -> bool) -> Vec<(&'s [T<'a>], bool)> {
    let mut parts = Vec::new();
    let mut start = 0;
    for i in top_level(toks) {
        if at(&toks[i]) {
            parts.push((&toks[start..i], true));
            start = i + 1;
        }
    }
    parts.push((&toks[start..], false));
    parts
}

/// Split conditions before each top-level AND / OR (keeping the AND / OR at
/// the start of its part); the AND of `BETWEEN x AND y` is not a split.
fn split_conds<'s, 'a>(toks: &'s [T<'a>]) -> Vec<&'s [T<'a>]> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut between = false;
    for i in top_level(toks) {
        let t = &toks[i];
        if t.is("between") {
            between = true;
        } else if t.is("and") && between {
            between = false;
        } else if (t.is("and") || t.is("or")) && i > start {
            // Comments right before the AND stay with the previous part.
            parts.push(&toks[start..i]);
            start = i;
        }
    }
    parts.push(&toks[start..]);
    parts.retain(|p| !p.is_empty());
    parts
}

const JOIN_WORDS: &[&str] = &[
    "join",
    "inner",
    "left",
    "right",
    "full",
    "outer",
    "cross",
    "natural",
    "straight_join",
];

/// Split a FROM body into items: top-level commas (dropped, remembered) and
/// join phrases (kept, starting their item).
fn split_from<'s, 'a>(toks: &'s [T<'a>]) -> Vec<(&'s [T<'a>], bool)> {
    let top = top_level(toks);
    let mut parts = Vec::new();
    let mut start = 0;
    let mut k = 0;
    while k < top.len() {
        let i = top[k];
        let t = &toks[i];
        if t.kind == Kind::Comma {
            parts.push((&toks[start..i], true));
            start = i + 1;
        } else if t.kw && JOIN_WORDS.contains(&t.lower.as_str()) && i > start {
            // A join phrase ends with JOIN (or is STRAIGHT_JOIN).
            let mut d = k;
            while d < top.len()
                && toks[top[d]].kw
                && JOIN_WORDS.contains(&toks[top[d]].lower.as_str())
                && !matches!(toks[top[d]].lower.as_str(), "join" | "straight_join")
            {
                d += 1;
            }
            let joins = d < top.len()
                && toks[top[d]].kw
                && matches!(toks[top[d]].lower.as_str(), "join" | "straight_join");
            if joins {
                parts.push((&toks[start..i], false));
                start = i;
                k = d + 1;
                continue;
            }
        }
        k += 1;
    }
    parts.push((&toks[start..], false));
    parts.retain(|(p, sep)| !p.is_empty() || *sep);
    parts
}

/// What the spacing rules need to know about the previous token.
struct Prev {
    kind: Kind,
    kw: bool,
    lower: String,
    text: String,
    unary: bool,
}

/// Output buffer: lines, the line being built, a pending break.
struct Out {
    unit: usize,
    lines: Vec<String>,
    code: String,
    comment: Option<String>,
    indent: usize,
    pending: Option<usize>,
    blank: bool,
    /// Previous code token on this line.
    prev: Option<Prev>,
}

impl Out {
    fn new(unit: usize) -> Self {
        Self {
            unit,
            lines: Vec::new(),
            code: String::new(),
            comment: None,
            indent: 0,
            pending: None,
            blank: false,
            prev: None,
        }
    }

    fn flush(&mut self) {
        if self.code.is_empty() && self.comment.is_none() {
            return;
        }
        let mut line = " ".repeat(self.indent * self.unit);
        line.push_str(&self.code);
        if let Some(c) = self.comment.take() {
            if !self.code.is_empty() {
                line.push(' ');
            }
            line.push_str(&c);
        }
        self.lines.push(line);
        self.code.clear();
        self.prev = None;
    }

    fn start_line(&mut self, indent: usize) {
        self.flush();
        if self.blank && !self.lines.is_empty() {
            self.lines.push(String::new());
        }
        self.blank = false;
        self.indent = indent;
        self.pending = None;
    }

    fn brk(&mut self, indent: usize) {
        self.pending = Some(indent);
    }

    fn take_pending(&mut self) {
        if let Some(ind) = self.pending.take() {
            self.start_line(ind);
        }
    }

    /// Emit a code token with the spacing rules.
    fn word(&mut self, t: &T, text: &str, ident_paren_space: bool) {
        let punct = matches!(t.kind, Kind::Comma | Kind::Semi);
        if !punct {
            if self.comment.is_some() && self.pending.is_none() {
                // A line comment ends the line.
                self.pending = Some(self.indent);
            }
            self.take_pending();
        }
        if !self.code.is_empty() && self.space_before(t, ident_paren_space) {
            self.code.push(' ');
        }
        self.code.push_str(text);
        self.prev = Some(Prev {
            kind: t.kind,
            kw: t.kw,
            lower: t.lower.clone(),
            text: text.to_owned(),
            unary: t.unary,
        });
    }

    fn space_before(&self, t: &T, ident_paren_space: bool) -> bool {
        use Kind::*;
        if matches!(t.kind, Comma | Semi | Close | RBracket | Dot) {
            return false;
        }
        let Some(p) = &self.prev else {
            return false;
        };
        if matches!(p.kind, Open | LBracket | Dot) || p.unary {
            return false;
        }
        if t.text == "::" || p.text == "::" || t.text == ":" || p.text == ":" {
            return false;
        }
        match t.kind {
            Open => match p.kind {
                Word if p.kw => !FUNC_KEYWORDS.contains(&p.lower.as_str()),
                Word | Quoted => ident_paren_space,
                _ => true,
            },
            LBracket => !matches!(p.kind, Word | Quoted | Close | RBracket | Param),
            _ => true,
        }
    }

    fn line_comment(&mut self, text: &str, own_line: bool) {
        if own_line {
            if self.pending.is_none() && (!self.code.is_empty() || self.comment.is_some()) {
                self.pending = Some(self.indent);
            }
            self.take_pending();
        } else if self.comment.is_some() {
            self.start_line(self.indent);
        } else if self.code.is_empty() {
            self.take_pending();
        }
        self.comment = Some(text.to_owned());
    }

    fn block_comment(&mut self, t: &T) {
        if t.own_line && !self.code.is_empty() && self.pending.is_none() {
            self.pending = Some(self.indent);
        }
        self.word(t, t.text, false);
    }

    fn finish(mut self) -> String {
        self.flush();
        self.lines.join("\n")
    }
}

#[derive(Clone, Copy, Default)]
struct Ctx {
    ident_paren_space: bool,
    /// The first top-level `(` lists one item per line (CREATE TABLE).
    list_paren: bool,
}

struct Fmt<'o> {
    opts: &'o Options,
    out: Out,
}

impl Fmt<'_> {
    fn text_of<'t>(&self, t: &'t T) -> std::borrow::Cow<'t, str> {
        if t.kw {
            match self.opts.case {
                KeywordCase::Upper => return t.text.to_ascii_uppercase().into(),
                KeywordCase::Lower => return t.text.to_ascii_lowercase().into(),
                KeywordCase::Keep => {}
            }
        }
        t.text.into()
    }

    fn emit(&mut self, t: &T, ctx: Ctx) {
        match t.kind {
            Kind::LineComment => self.out.line_comment(t.text, t.own_line),
            Kind::BlockComment => self.out.block_comment(t),
            _ => {
                let s = self.text_of(t);
                self.out.word(t, &s, ctx.ident_paren_space);
            }
        }
    }

    /// A single clause item stays on the clause's line unless it has comments.
    fn simple(toks: &[T]) -> bool {
        toks.iter().all(T::sig)
    }

    fn inline(&mut self, toks: &[T], mut ctx: Ctx) {
        let mut i = 0;
        while i < toks.len() {
            let t = &toks[i];
            if t.kind != Kind::Open {
                self.emit(t, ctx);
                i += 1;
                continue;
            }
            let close = matching(toks, i);
            let inner = &toks[i + 1..close.min(toks.len())];
            let closed = close < toks.len();
            if is_block(inner) {
                self.emit(t, ctx);
                let base = self.out.indent;
                self.statement(inner, base + 1);
                self.out.brk(base);
                if closed {
                    self.emit(&toks[close], ctx);
                }
            } else if ctx.list_paren {
                ctx.list_paren = false;
                self.emit(
                    t,
                    Ctx {
                        ident_paren_space: true,
                        ..ctx
                    },
                );
                let base = self.out.indent;
                let items = split_top(inner, |x| x.kind == Kind::Comma);
                for (item, comma) in items {
                    self.out.brk(base + 1);
                    self.inline(item, Ctx::default());
                    if comma {
                        self.comma();
                    }
                }
                self.out.brk(base);
                if closed {
                    self.emit(&toks[close], ctx);
                }
            } else {
                self.emit(t, ctx);
                self.inline(inner, Ctx::default());
                if closed {
                    self.emit(&toks[close], ctx);
                }
            }
            i = close + 1;
        }
    }

    fn comma(&mut self) {
        let t = T {
            kind: Kind::Comma,
            text: ",",
            lower: String::new(),
            own_line: false,
            kw: false,
            unary: false,
        };
        self.out.word(&t, ",", false);
    }

    fn statement(&mut self, toks: &[T], indent: usize) {
        let create_table = {
            let words: Vec<&T> = toks.iter().filter(|t| t.sig()).take(6).collect();
            words.first().is_some_and(|t| t.is("create")) && words.iter().any(|t| t.is("table"))
        };
        for cl in split_clauses(toks) {
            let head = &toks[cl.head.clone()];
            let body = &toks[cl.body.clone()];
            self.out.brk(indent);
            for t in head {
                self.emit(t, Ctx::default());
            }
            match cl.kind {
                ClauseKind::Lead => self.inline(
                    body,
                    Ctx {
                        list_paren: create_table,
                        ..Ctx::default()
                    },
                ),
                ClauseKind::Plain | ClauseKind::Alone => self.inline(body, Ctx::default()),
                ClauseKind::Insert => self.inline(
                    body,
                    Ctx {
                        ident_paren_space: true,
                        ..Ctx::default()
                    },
                ),
                ClauseKind::List => {
                    let items = split_top(body, |t| t.kind == Kind::Comma);
                    if items.len() == 1 && Self::simple(items[0].0) {
                        self.inline(items[0].0, Ctx::default());
                    } else {
                        for (item, comma) in items {
                            self.out.brk(indent + 1);
                            self.inline(item, Ctx::default());
                            if comma {
                                self.comma();
                            }
                        }
                    }
                }
                ClauseKind::Cond => {
                    let conds = split_conds(body);
                    if conds.len() <= 1 && conds.first().is_none_or(|c| Self::simple(c)) {
                        self.inline(body, Ctx::default());
                    } else {
                        for c in conds {
                            self.out.brk(indent + 1);
                            self.inline(c, Ctx::default());
                        }
                    }
                }
                ClauseKind::From => {
                    let items = split_from(body);
                    if items.len() == 1 && Self::simple(items[0].0) {
                        self.inline(items[0].0, Ctx::default());
                    } else {
                        for (item, comma) in items {
                            self.out.brk(indent + 1);
                            self.join_item(item, indent + 1);
                            if comma {
                                self.comma();
                            }
                        }
                    }
                }
                ClauseKind::With => {
                    let items = split_top(body, |t| t.kind == Kind::Comma);
                    for (k, (item, comma)) in items.into_iter().enumerate() {
                        if k > 0 {
                            self.out.brk(indent);
                        }
                        self.inline(item, Ctx::default());
                        if comma {
                            self.comma();
                        }
                    }
                }
            }
        }
    }

    /// `t JOIN u ON a = b` + extra conditions on their own lines.
    fn join_item(&mut self, item: &[T], indent: usize) {
        let on = top_level(item).into_iter().find(|&i| item[i].is("on"));
        let Some(on) = on else {
            self.inline(item, Ctx::default());
            return;
        };
        let conds = split_conds(&item[on + 1..]);
        let first_len = conds.first().map(|c| c.len()).unwrap_or(0);
        self.inline(&item[..on + 1 + first_len], Ctx::default());
        for c in conds.iter().skip(1) {
            self.out.brk(indent + 1);
            self.inline(c, Ctx::default());
        }
    }
}

/// Format a script (one or more statements). The result has no leading or
/// trailing blank lines; callers keep the whitespace around the range.
///
/// Text whose parentheses nest deeper than
/// [`MAX_NESTING`](crate::limits::MAX_NESTING) comes back unchanged: the
/// formatter recurses once per level (S5b #60).
pub fn format(text: &str, opts: &Options) -> String {
    let tokens = tokenize(text, opts.flavor);
    let toks = prepare(text, &tokens);
    if paren_depth(&toks) > crate::limits::MAX_NESTING {
        return text.to_owned();
    }
    let mut f = Fmt {
        opts,
        out: Out::new(opts.indent),
    };
    let mut start = 0;
    let mut first = true;
    let top = top_level(&toks);
    let mut cuts: Vec<usize> = top
        .into_iter()
        .filter(|&i| toks[i].kind == Kind::Semi)
        .collect();
    cuts.push(toks.len());
    for cut in cuts {
        let body = &toks[start..cut];
        if !body.is_empty() || cut < toks.len() {
            if !first {
                f.out.brk(0);
                f.out.blank = true;
            }
            first = false;
            // A trailing comment after the previous `;` stays on its line.
            let lead = body
                .iter()
                .take_while(|t| t.kind == Kind::LineComment && !t.own_line)
                .count();
            for t in &body[..lead] {
                f.out.line_comment(t.text, false);
            }
            f.statement(&body[lead..], 0);
            if cut < toks.len() {
                f.emit(&toks[cut], Ctx::default());
            }
        }
        start = cut + 1;
    }
    f.out.finish()
}

/// Format `range` of `text` (a selection or one statement), keeping the
/// whitespace around it and the indentation of its first line.
pub fn format_range(text: &str, range: Range<usize>, opts: &Options) -> (String, Range<usize>) {
    let r = range.start.min(text.len())..range.end.min(text.len());
    let part = &text[r.clone()];
    let lead = part.len() - part.trim_start().len();
    let trail = part.len() - part.trim_end().len();
    if part.trim().is_empty() {
        return (text.to_owned(), r);
    }
    let core = r.start + lead..r.end - trail;
    // Indent continuation lines like the first line's column.
    let line_start = text[..core.start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let pad: String = text[line_start..core.start]
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();
    let at_line_start = text[line_start..core.start].trim().is_empty();
    let formatted = format(&text[core.clone()], opts);
    let formatted = if at_line_start && !pad.is_empty() {
        // A line break inside a string or a quoted name is part of it.
        let inside: Vec<Range<usize>> = tokenize(&formatted, opts.flavor)
            .into_iter()
            .filter(|t| matches!(t.kind, Kind::Str | Kind::Quoted))
            .map(|t| t.range)
            .filter(|r| formatted[r.clone()].contains('\n'))
            .collect();
        let mut s = String::with_capacity(formatted.len());
        let mut at = 0;
        for l in formatted.split_inclusive('\n') {
            if at > 0
                && !l.trim_end_matches('\n').is_empty()
                && !inside.iter().any(|r| r.start < at && at < r.end)
            {
                s.push_str(&pad);
            }
            s.push_str(l);
            at += l.len();
        }
        s
    } else {
        formatted
    };
    let mut out = String::with_capacity(text.len() + formatted.len());
    out.push_str(&text[..core.start]);
    out.push_str(&formatted);
    out.push_str(&text[core.end..]);
    let new = core.start..core.start + formatted.len();
    (out, new)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deeply_nested_selects_come_back_unchanged_quickly() {
        let text = "select * from (".repeat(50_000);
        let t = std::time::Instant::now();
        assert_eq!(format(&text, &Options::default()), text);
        let closed = format!("{}1{}", "(select ".repeat(5_000), ")".repeat(5_000));
        assert_eq!(format(&closed, &Options::default()), closed);
        assert!(t.elapsed().as_secs() < 1);
    }

    fn pg() -> Options {
        Options::default()
    }

    fn fmt(s: &str) -> String {
        format(s, &pg())
    }

    /// Fixtures: (flavor, input, expected).
    fn fixtures() -> Vec<(Flavor, &'static str, &'static str)> {
        vec![
            (
                Flavor::Postgres,
                "select id, name from menu where price > 80 order by price desc",
                "SELECT\n    id,\n    name\nFROM menu\nWHERE price > 80\nORDER BY price DESC",
            ),
            (
                Flavor::Postgres,
                "select m.name, count(o.id) as orders from menu m left join orders o on o.menu_id = m.id and o.status = 'paid' where m.price between 10 and 20 and m.active group by m.name having count(*) > 2 order by orders desc limit 10",
                "SELECT\n    m.name,\n    count(o.id) AS orders\nFROM\n    menu m\n    LEFT JOIN orders o ON o.menu_id = m.id\n        AND o.status = 'paid'\nWHERE\n    m.price BETWEEN 10 AND 20\n    AND m.active\nGROUP BY m.name\nHAVING count(*) > 2\nORDER BY orders DESC\nLIMIT 10",
            ),
            (
                Flavor::Postgres,
                "with recent as (select * from orders where created_at > now() - interval '7 days'), top as (select menu_id, count(*) n from recent group by menu_id) select * from top order by n desc",
                "WITH recent AS (\n    SELECT *\n    FROM orders\n    WHERE created_at > now() - INTERVAL '7 days'\n),\ntop AS (\n    SELECT\n        menu_id,\n        count(*) n\n    FROM recent\n    GROUP BY menu_id\n)\nSELECT *\nFROM top\nORDER BY n DESC",
            ),
            (
                Flavor::Postgres,
                "select name, price, row_number() over (partition by category order by price desc) as rank from menu",
                "SELECT\n    name,\n    price,\n    row_number() OVER (PARTITION BY category ORDER BY price DESC) AS rank\nFROM menu",
            ),
            (
                Flavor::Postgres,
                "select * from menu where id in (select menu_id from orders where total > (select avg(total) from orders))",
                "SELECT *\nFROM menu\nWHERE id IN (\n    SELECT menu_id\n    FROM orders\n    WHERE total > (\n        SELECT avg(total)\n        FROM orders\n    )\n)",
            ),
            (
                Flavor::Mysql,
                "select `o`.`id`, `u`.`name` from `orders` `o` join `users` `u` on `u`.`id` = `o`.`user_id` # mysql comment\nwhere `o`.`note` = 'it\\'s' limit 5, 10",
                "SELECT\n    `o`.`id`,\n    `u`.`name`\nFROM\n    `orders` `o`\n    JOIN `users` `u` ON `u`.`id` = `o`.`user_id` # mysql comment\nWHERE `o`.`note` = 'it\\'s'\nLIMIT 5, 10",
            ),
            (
                Flavor::Sqlite,
                "insert or replace into kv(k, v) values (?1, ?2), (?3, ?4)",
                "INSERT OR REPLACE INTO kv (k, v)\nVALUES\n    (?1, ?2),\n    (?3, ?4)",
            ),
            (
                Flavor::Postgres,
                "-- price list\nselect * from menu where price > :min_price and id = $1; /* second */ update menu set price = price * 1.1, note = 'x' where id = $2 returning id",
                "-- price list\nSELECT *\nFROM menu\nWHERE\n    price > :min_price\n    AND id = $1;\n\n/* second */\nUPDATE menu\nSET\n    price = price * 1.1,\n    note = 'x'\nWHERE id = $2\nRETURNING id",
            ),
            (
                Flavor::Postgres,
                "select a, -- first\n b /* inline */, c::text, -1 as neg, data->>'k' from t",
                "SELECT\n    a, -- first\n    b /* inline */,\n    c::text,\n    -1 AS neg,\n    data ->> 'k'\nFROM t",
            ),
            (
                Flavor::Postgres,
                "insert into orders (menu_id, qty) values (1, 2) on conflict (id) do update set qty = excluded.qty",
                "INSERT INTO orders (menu_id, qty)\nVALUES (1, 2)\nON CONFLICT (id) DO UPDATE\nSET qty = excluded.qty",
            ),
            (
                Flavor::Postgres,
                "create table notes (id serial primary key, body text not null, created_at timestamptz default now())",
                "CREATE TABLE notes (\n    id serial PRIMARY KEY,\n    body text NOT NULL,\n    created_at timestamptz DEFAULT now()\n)",
            ),
            (
                Flavor::Postgres,
                "select 1 union all select 2",
                "SELECT 1\nUNION ALL\nSELECT 2",
            ),
            (
                Flavor::Postgres,
                "do $$ begin raise notice 'select from where'; end $$",
                "DO $$ begin raise notice 'select from where'; end $$",
            ),
            (
                Flavor::Sqlite,
                "select o.id, sum(i.qty * i.price) total from orders o, items i where i.order_id = o.id and o.status is not null group by o.id order by total desc nulls last",
                "SELECT\n    o.id,\n    sum(i.qty * i.price) total\nFROM\n    orders o,\n    items i\nWHERE\n    i.order_id = o.id\n    AND o.status IS NOT NULL\nGROUP BY o.id\nORDER BY total DESC NULLS LAST",
            ),
            (
                Flavor::Postgres,
                "delete from orders where id = any(:ids) and exists (select 1 from menu m where m.id = orders.menu_id)",
                "DELETE FROM orders\nWHERE\n    id = ANY(:ids)\n    AND EXISTS (\n        SELECT 1\n        FROM menu m\n        WHERE m.id = orders.menu_id\n    )",
            ),
        ]
    }

    #[test]
    fn formats_the_fixtures() {
        for (flavor, input, expected) in fixtures() {
            let o = Options { flavor, ..pg() };
            assert_eq!(format(input, &o), expected, "input: {input}");
        }
    }

    #[test]
    fn formatting_is_idempotent_over_the_fixtures() {
        for case in [KeywordCase::Upper, KeywordCase::Lower, KeywordCase::Keep] {
            for (flavor, input, _) in fixtures() {
                let o = Options {
                    flavor,
                    case,
                    ..pg()
                };
                let once = format(input, &o);
                let twice = format(&once, &o);
                assert_eq!(once, twice, "not idempotent ({case:?}): {input}");
            }
        }
    }

    #[test]
    fn odd_inputs_are_stable_too() {
        let odd = [
            "select -- a\n -- b\n x /* c */ from /* d */ t -- e\n where /* f */ a = 1 -- g\n and b",
            "select;;select 1; -- tail\n",
            "select (select 1) as a, (1 + 2) * 3, arr[1], x is distinct from y from t",
            "update t set a = 1 from u where u.id = t.id and u.x between 1 and 2 or u.y",
            "select a from t where (a = 1 or b = 2) and c in (1, 2, 3) order by 1 for update",
            "select 1 from t for update",
            "with x(a) as (values (1), (2)) select * from x natural join y cross join z",
            "insert into t select * from u on duplicate key update a = values(a), b = 2",
            "select '\n', \"a\nb\", $q$\n x \n$q$ from \"t\"",
            "(select 1) union (select 2) order by 1",
            "select count(",
            ") stray close",
        ];
        for flavor in [Flavor::Postgres, Flavor::Mysql, Flavor::Sqlite] {
            for input in odd {
                let o = Options { flavor, ..pg() };
                let once = format(input, &o);
                assert_eq!(format(&once, &o), once, "not idempotent: {input}");
            }
        }
    }

    #[test]
    fn for_update_stays_on_its_line() {
        assert_eq!(
            fmt("select a from t for update"),
            "SELECT a\nFROM t FOR UPDATE"
        );
    }

    #[test]
    fn lower_case_keywords() {
        let o = Options {
            case: KeywordCase::Lower,
            ..pg()
        };
        assert_eq!(
            format("SELECT Id FROM Menu WHERE Id = 1", &o),
            "select Id\nfrom Menu\nwhere Id = 1"
        );
    }

    #[test]
    fn keep_case_leaves_keywords_alone() {
        let o = Options {
            case: KeywordCase::Keep,
            ..pg()
        };
        assert_eq!(format("Select 1 From t", &o), "Select 1\nFrom t");
    }

    #[test]
    fn strings_comments_and_quoted_names_are_untouched() {
        let s = "select 'select  from' as \"Select\", e'a\\'b' from t -- keep   THIS\n";
        let out = fmt(s);
        assert!(out.contains("'select  from'"));
        assert!(out.contains("\"Select\""));
        assert!(out.contains("e'a\\'b'"));
        assert!(out.contains("-- keep   THIS"));
    }

    #[test]
    fn qualified_names_are_not_keywords() {
        assert_eq!(
            fmt("select t.order, t.from from t"),
            "SELECT\n    t.order,\n    t.from\nFROM t"
        );
    }

    #[test]
    fn line_comment_never_swallows_code() {
        let out = fmt("select a -- note\n, b from t");
        // The comma goes in front of the comment; b is on its own line.
        assert_eq!(out, "SELECT\n    a, -- note\n    b\nFROM t");
        let out = fmt("select count( -- c\n *) from t");
        for line in out.lines() {
            if let Some(at) = line.find("--") {
                assert!(!line[at..].contains('*'), "code after a comment: {line}");
            }
        }
        assert_eq!(fmt(&out), out);
    }

    #[test]
    fn own_line_comment_keeps_its_line() {
        let out = fmt("select a,\n-- about b\nb from t");
        assert_eq!(out, "SELECT\n    a,\n    -- about b\n    b\nFROM t");
    }

    #[test]
    fn tokenizer_keeps_parameters_and_casts_whole() {
        let text = "a = :name and b = $1 and c::int and d := 2";
        let toks = tokenize(text, Flavor::Postgres);
        let kinds: Vec<(Kind, &str)> = toks
            .iter()
            .map(|t| (t.kind, &text[t.range.clone()]))
            .collect();
        assert!(kinds.contains(&(Kind::Param, ":name")));
        assert!(kinds.contains(&(Kind::Param, "$1")));
        assert!(kinds.contains(&(Kind::Op, "::")));
        assert!(kinds.contains(&(Kind::Op, ":=")));
    }

    #[test]
    fn format_range_keeps_surroundings() {
        let text = "select 1;\n\n  select a, b from t;\n";
        let start = text.find("  select").unwrap();
        let end = text.rfind(';').unwrap();
        let (out, new) = format_range(text, start..end, &pg());
        assert_eq!(out, "select 1;\n\n  SELECT\n      a,\n      b\n  FROM t;\n");
        assert_eq!(&out[new], "SELECT\n      a,\n      b\n  FROM t");
    }

    #[test]
    fn format_range_never_indents_inside_a_string() {
        let text = "  select 'one\ntwo\n\nthree' as x, b from t";
        let (out, _) = format_range(text, 0..text.len(), &pg());
        assert!(out.contains("'one\ntwo\n\nthree'"), "{out}");
        assert!(out.contains("\n  FROM t"), "{out}");
    }
}
