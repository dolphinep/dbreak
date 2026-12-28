//! The one SQL lexer (review S1). Splitting, classifying, parameters, the
//! formatter, completion and highlighting all read a text through it, so
//! they cannot disagree about where a string or a comment ends, and each
//! engine's own rules are written down once, here.
//!
//! What differs by engine ([`Flavor`]):
//! * comments: `#` and `-- ` (with a space) on MySQL, `/* /* */ */` nests on
//!   PostgreSQL and DuckDB, MySQL runs the text of `/*! … */`;
//! * strings: a backslash escapes on MySQL and in `E'…'`, `"…"` is a string
//!   on MySQL, `$tag$ … $tag$` exists on PostgreSQL and DuckDB;
//! * names: `` `x` `` on MySQL and SQLite, `[x]` on SQLite;
//! * operators: PostgreSQL and DuckDB take the longest run of operator
//!   characters (`<->`, `@@`), the others have a fixed list.

use std::ops::Range;

use crate::model::Engine;

/// Lexical flavour of the engine (quoting and comment rules differ).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Flavor {
    #[default]
    Postgres,
    /// Backticks, `#` comments, backslash escapes in strings.
    Mysql,
    /// Backticks, `[name]`, `?` / `?1` / `$x` / `@x` parameters.
    Sqlite,
    /// PostgreSQL's rules, with `?` and `$name` parameters.
    Duckdb,
}

impl From<Engine> for Flavor {
    fn from(e: Engine) -> Self {
        match e {
            Engine::Postgres => Self::Postgres,
            Engine::Mysql => Self::Mysql,
            Engine::Sqlite => Self::Sqlite,
            Engine::Duckdb => Self::Duckdb,
        }
    }
}

impl Flavor {
    pub const ALL: [Self; 4] = [Self::Postgres, Self::Mysql, Self::Sqlite, Self::Duckdb];

    /// PostgreSQL, or DuckDB, whose parser comes from it.
    pub fn pg_like(self) -> bool {
        matches!(self, Self::Postgres | Self::Duckdb)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Word,
    /// `"name"` / `` `name` `` / `[name]`.
    Quoted,
    /// `'…'`, `E'…'`, `$tag$…$tag$`, MySQL `"…"`.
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

impl Kind {
    pub fn is_comment(self) -> bool {
        matches!(self, Self::LineComment | Self::BlockComment)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub kind: Kind,
    pub range: Range<usize>,
    /// A line break separates this token from the previous one (or it is the
    /// first token).
    pub own_line: bool,
    /// False when the text ended inside this string, name or comment.
    pub closed: bool,
}

/// How to read a text whose meaning depends on the server.
#[derive(Clone, Copy, Debug)]
pub struct Rules {
    pub flavor: Flavor,
    /// A backslash escapes in every string (MySQL, unless its `sql_mode` has
    /// `NO_BACKSLASH_ESCAPES`).
    pub backslash: bool,
    /// MySQL `/*! … */`, MariaDB `/*M! … */`: the body is code. Off: one
    /// comment (what a server older than its version number does).
    pub run_comments: bool,
}

impl From<Flavor> for Rules {
    fn from(flavor: Flavor) -> Self {
        let mysql = flavor == Flavor::Mysql;
        Self {
            flavor,
            backslash: mysql,
            run_comments: mysql,
        }
    }
}

/// A byte that continues an identifier (`$` included, as the engines do).
pub fn ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

/// A byte that starts an identifier.
pub fn ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b >= 0x80
}

/// Multi-character operators of the engines with a fixed list, longest first.
const OPS: &[&str] = &[
    "->>", "<=>", "<>", "!=", "<=", ">=", "||", "->", "&&", "<<", ">>", ":=", "==",
];

/// The characters PostgreSQL builds operators from.
const PG_OP: &[u8] = b"~!@#^&|`?+-*/%<>=";

/// Every token of `text` (whitespace dropped, comments kept).
pub fn lex(text: &str, rules: impl Into<Rules>) -> Vec<Token> {
    Lexer::new(text, rules).collect()
}

/// The tokens of a text one by one, without collecting them.
pub struct Lexer<'a> {
    text: &'a str,
    b: &'a [u8],
    r: Rules,
    i: usize,
    newline: bool,
    /// Inside a MySQL `/*! … */`: its `*/` is a token of its own.
    running: bool,
}

impl<'a> Lexer<'a> {
    pub fn new(text: &'a str, rules: impl Into<Rules>) -> Self {
        Self {
            text,
            b: text.as_bytes(),
            r: rules.into(),
            i: 0,
            newline: true,
            running: false,
        }
    }

    fn at(&self, i: usize) -> Option<u8> {
        self.b.get(i).copied()
    }

    /// Length of the whitespace character at `i`, 0 when there is none.
    fn space(&self, i: usize) -> usize {
        match self.b[i] {
            b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c => 1,
            // DuckDB reads Unicode spaces outside quotes as spaces.
            c if c >= 0x80 && self.r.flavor == Flavor::Duckdb => self.text[i..]
                .chars()
                .next()
                .filter(|c| c.is_whitespace())
                .map_or(0, char::len_utf8),
            _ => 0,
        }
    }

    /// From `j`, just after an opening `q`, to after the closing one.
    fn quoted(&self, mut j: usize, q: u8, backslash: bool) -> (usize, bool) {
        let b = self.b;
        while j < b.len() {
            if backslash && b[j] == b'\\' {
                j += 2;
            } else if b[j] == q {
                if self.at(j + 1) != Some(q) {
                    return (j + 1, true);
                }
                j += 2;
            } else {
                j += 1;
            }
        }
        (b.len(), false)
    }

    /// An `E'…'` string goes on after a line break: `E'a'\n'b'` is one
    /// literal and its second part takes backslash escapes too.
    fn escape_string(&self, start: usize) -> (usize, bool) {
        let mut end = self.quoted(start, b'\'', true);
        while end.1 {
            let mut j = end.0;
            let mut line = false;
            while j < self.b.len() {
                if self.line_comment(j) {
                    j = self.line_end(j);
                } else if self.space(j) > 0 {
                    line |= matches!(self.b[j], b'\n' | b'\r');
                    j += self.space(j);
                } else {
                    break;
                }
            }
            if !line || self.at(j) != Some(b'\'') {
                break;
            }
            end = self.quoted(j + 1, b'\'', true);
        }
        end
    }

    fn line_comment(&self, i: usize) -> bool {
        match (self.b[i], self.r.flavor) {
            (b'#', Flavor::Mysql) => true,
            // MySQL: `1--1` is one minus minus one.
            (b'-', Flavor::Mysql) => {
                self.at(i + 1) == Some(b'-')
                    && self
                        .at(i + 2)
                        .is_none_or(|c| c == b' ' || c.is_ascii_control())
            }
            (b'-', _) => self.at(i + 1) == Some(b'-'),
            _ => false,
        }
    }

    /// The line break that ends a comment (PostgreSQL also stops at `\r`).
    fn line_end(&self, i: usize) -> usize {
        let cr = self.r.flavor.pg_like();
        self.b[i..]
            .iter()
            .position(|c| *c == b'\n' || cr && *c == b'\r')
            .map_or(self.b.len(), |n| i + n)
    }

    fn block_comment(&self, i: usize) -> (usize, bool) {
        let nests = self.r.flavor.pg_like();
        let mut depth = 1;
        let mut j = i + 2;
        while j + 1 < self.b.len() {
            match (self.b[j], self.b[j + 1]) {
                (b'*', b'/') => {
                    depth -= 1;
                    j += 2;
                    if depth == 0 {
                        return (j, true);
                    }
                }
                (b'/', b'*') if nests => {
                    depth += 1;
                    j += 2;
                }
                _ => j += 1,
            }
        }
        (self.b.len(), false)
    }

    /// The marker of a comment MySQL runs: `/*!50000`, MariaDB `/*M!100100`.
    fn run_marker(&self, i: usize) -> Option<usize> {
        if self.r.flavor != Flavor::Mysql {
            return None;
        }
        let rest = &self.b[i + 2..];
        let len = match rest {
            [b'!', ..] => 1,
            [b'M' | b'm', b'!', ..] => 2,
            _ => return None,
        };
        let digits = rest[len..].iter().take_while(|c| c.is_ascii_digit());
        Some(i + 2 + len + digits.count())
    }

    /// The end of the number at `i` and whether it is a number after all
    /// (`1st` is a name on MySQL).
    fn number(&self, i: usize) -> (usize, Kind) {
        let b = self.b;
        let run = |mut j: usize, ok: fn(&u8) -> bool| {
            while j < b.len() && (ok(&b[j]) || b[j] == b'_' && b.get(j + 1).is_some_and(ok)) {
                j += 1;
            }
            j
        };
        let mut j = i;
        let radix: Option<fn(&u8) -> bool> = match (b[i], self.at(i + 1)) {
            (b'0', Some(b'x' | b'X')) => Some(u8::is_ascii_hexdigit),
            (b'0', Some(b'b' | b'B')) => Some(|c| matches!(c, b'0' | b'1')),
            (b'0', Some(b'o' | b'O')) if self.r.flavor.pg_like() => {
                Some(|c| (b'0'..=b'7').contains(c))
            }
            _ => None,
        };
        if let Some(ok) = radix.filter(|_| i + 2 < b.len()) {
            j = run(i + 2, ok);
        }
        if j <= i + 2 {
            j = i;
            while j < b.len() && (b[j].is_ascii_digit() || b[j] == b'.') {
                j = run(j, u8::is_ascii_digit).max(j + 1);
            }
            if matches!(self.at(j), Some(b'e' | b'E')) {
                let sign = usize::from(matches!(self.at(j + 1), Some(b'+' | b'-')));
                if self.at(j + 1 + sign).is_some_and(|c| c.is_ascii_digit()) {
                    j = run(j + 1 + sign, u8::is_ascii_digit);
                }
            }
        }
        if self.r.flavor == Flavor::Mysql
            && !b[i..j].contains(&b'.')
            && self.at(j).is_some_and(ident_byte)
        {
            while self.at(j).is_some_and(ident_byte) {
                j += 1;
            }
            return (j, Kind::Word);
        }
        (j, Kind::Num)
    }

    fn operator(&self, i: usize) -> usize {
        let b = self.b;
        if !self.r.flavor.pg_like() {
            let rest = &self.text[i..];
            return OPS
                .iter()
                .find(|o| rest.starts_with(**o))
                .map_or(1, |o| o.len());
        }
        let duck = self.r.flavor == Flavor::Duckdb;
        let mut j = i;
        while j < b.len()
            && PG_OP.contains(&b[j])
            && !(duck && b[j] == b'?')
            && !(j > i && matches!(b[j..], [b'-', b'-', ..] | [b'/', b'*', ..]))
        {
            j += 1;
        }
        // PostgreSQL: `=-1` is `=` and `-1`; only an operator with one of
        // these characters may end in a sign (`?-`).
        let may_sign = !duck && b[i..j].iter().any(|c| b"~!@#^&|`?%".contains(c));
        while j > i + 1 && !may_sign && matches!(b[j - 1], b'+' | b'-') {
            j -= 1;
        }
        j.max(i + 1) - i
    }

    /// End and kind of the token at `i` (no whitespace there).
    fn scan(&mut self, i: usize) -> (usize, Kind, bool) {
        let b = self.b;
        let f = self.r.flavor;
        let c = b[i];
        let next = self.at(i + 1);
        let done = |j: usize, k: Kind| (j, k, true);
        if self.line_comment(i) {
            return done(self.line_end(i), Kind::LineComment);
        }
        if c == b'/' && next == Some(b'*') {
            if self.r.run_comments
                && !self.running
                && let Some(end) = self.run_marker(i)
            {
                self.running = true;
                return done(end, Kind::Other);
            }
            let (j, closed) = self.block_comment(i);
            return (j, Kind::BlockComment, closed);
        }
        if self.running && c == b'*' && next == Some(b'/') {
            self.running = false;
            return done(i + 2, Kind::Other);
        }
        let quoted = |(j, closed): (usize, bool), k: Kind| (j, k, closed);
        match c {
            b'\'' => return quoted(self.quoted(i + 1, c, self.r.backslash), Kind::Str),
            b'"' if f == Flavor::Mysql => {
                return quoted(self.quoted(i + 1, c, self.r.backslash), Kind::Str);
            }
            b'"' => return quoted(self.quoted(i + 1, c, false), Kind::Quoted),
            b'`' if !f.pg_like() => return quoted(self.quoted(i + 1, c, false), Kind::Quoted),
            b'[' if f == Flavor::Sqlite => {
                let end = b[i..].iter().position(|c| *c == b']');
                return (
                    end.map_or(b.len(), |n| i + n + 1),
                    Kind::Quoted,
                    end.is_some(),
                );
            }
            b'e' | b'E' if next == Some(b'\'') && f.pg_like() => {
                return quoted(self.escape_string(i + 2), Kind::Str);
            }
            b'n' | b'N' | b'x' | b'X' | b'b' | b'B' if next == Some(b'\'') => {
                return quoted(self.quoted(i + 2, b'\'', self.r.backslash), Kind::Str);
            }
            b'$' if next.is_some_and(|d| d.is_ascii_digit()) => {
                let mut j = i + 1;
                while self.at(j).is_some_and(|c| c.is_ascii_digit()) {
                    j += 1;
                }
                return done(j, Kind::Param);
            }
            b'$' if f.pg_like() => {
                if let Some(open) = dollar_tag(b, i) {
                    let tag = &b[i..open];
                    let body = &b[open..];
                    let end = body.windows(tag.len()).position(|w| w == tag);
                    let j = end.map_or(b.len(), |n| open + n + tag.len());
                    return (j, Kind::Str, end.is_some());
                }
            }
            b':' if matches!(next, Some(b':' | b'=')) => return done(i + 2, Kind::Op),
            b':' if next.is_some_and(ident_start) => {
                let mut j = i + 1;
                while self.at(j).is_some_and(|c| ident_byte(c) && c != b'$') {
                    j += 1;
                }
                // MySQL `label:loop`.
                let label = f == Flavor::Mysql
                    && i > 0
                    && ident_byte(b[i - 1])
                    && ["begin", "loop", "while", "repeat"]
                        .iter()
                        .any(|w| self.text[i + 1..j].eq_ignore_ascii_case(w));
                if !label {
                    return done(j, Kind::Param);
                }
            }
            b'@' if f == Flavor::Mysql && next.is_some_and(|d| ident_start(d) || d == b'@') => {
                let mut j = i + 1;
                while self.at(j).is_some_and(|c| ident_byte(c) || c == b'@') {
                    j += 1;
                }
                return done(j, Kind::Word);
            }
            b'?' if f != Flavor::Postgres => {
                let mut j = i + 1;
                while self.at(j).is_some_and(|c| c.is_ascii_digit()) {
                    j += 1;
                }
                return done(j, Kind::Param);
            }
            b'$' | b'@'
                if (f == Flavor::Sqlite || f == Flavor::Duckdb && c == b'$')
                    && next.is_some_and(ident_start) =>
            {
                let mut j = i + 1;
                while self.at(j).is_some_and(ident_byte) {
                    j += 1;
                }
                return done(j, Kind::Param);
            }
            _ => {}
        }
        if c.is_ascii_digit() || c == b'.' && next.is_some_and(|d| d.is_ascii_digit()) {
            let (j, k) = self.number(i);
            return done(j, k);
        }
        // `$x` is a name on MySQL.
        if ident_start(c) || c == b'$' && f == Flavor::Mysql {
            let mut j = i;
            while j < b.len() && ident_byte(b[j]) && (b[j] < 0x80 || self.space(j) == 0) {
                j += 1;
                // Whole characters, so a Unicode space is seen at its start.
                while !self.text.is_char_boundary(j) {
                    j += 1;
                }
            }
            return done(j, Kind::Word);
        }
        let one = match c {
            b'(' => Kind::Open,
            b')' => Kind::Close,
            b',' => Kind::Comma,
            b';' => Kind::Semi,
            b'.' => Kind::Dot,
            b'[' => Kind::LBracket,
            b']' => Kind::RBracket,
            _ if PG_OP.contains(&c) || c == b':' => {
                return done(i + self.operator(i), Kind::Op);
            }
            _ => Kind::Other,
        };
        done(i + 1, one)
    }
}

impl Iterator for Lexer<'_> {
    type Item = Token;

    fn next(&mut self) -> Option<Token> {
        while self.i < self.b.len() {
            let n = self.space(self.i);
            if n == 0 {
                break;
            }
            self.newline |= self.b[self.i] == b'\n';
            self.i += n;
        }
        let start = self.i;
        if start >= self.b.len() {
            return None;
        }
        let (mut end, kind, closed) = self.scan(start);
        // A backslash before the last character may step past the end.
        end = end.min(self.b.len());
        while !self.text.is_char_boundary(end) {
            end += 1;
        }
        self.i = end;
        if kind == Kind::LineComment {
            end = start + self.text[start..end].trim_end().len();
        }
        Some(Token {
            kind,
            range: start..end,
            own_line: std::mem::take(&mut self.newline),
            closed,
        })
    }
}

/// The first byte after a dollar-quote's opening tag (`$$`, `$tag$`) at
/// `b[i]`, or `None`. A tag never starts with a digit (`$1` is a parameter);
/// a `$` inside a name is part of the name, which the lexer reads as a whole.
fn dollar_tag(b: &[u8], i: usize) -> Option<usize> {
    let mut j = i + 1;
    while j < b.len() {
        match b[j] {
            b'$' => return Some(j + 1),
            c if ident_byte(c) => j += 1,
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toks(text: &str, f: Flavor) -> Vec<(Kind, &str)> {
        lex(text, f)
            .into_iter()
            .map(|t| (t.kind, &text[t.range]))
            .collect()
    }

    fn texts(text: &str, f: Flavor) -> Vec<&str> {
        toks(text, f).into_iter().map(|t| t.1).collect()
    }

    #[test]
    fn tokens_cover_the_text_and_stay_on_characters() {
        let parts = [
            "'",
            "\"",
            "`",
            "\\",
            "$",
            "$$",
            "$a$",
            "/*",
            "*/",
            "/*!",
            "--",
            "#",
            "[",
            "]",
            "E'",
            "ข้าว",
            "\u{a0}",
            "1",
            ".",
            "e",
            ":",
            ":a",
            "?",
            "@",
            "\n",
            "\r",
            " ",
            ";",
            "-",
            "x",
        ];
        // Every sequence of three parts: no panic, no overlap, nothing but
        // whitespace between two tokens.
        for f in Flavor::ALL {
            for a in parts {
                for b in parts {
                    for c in parts {
                        let s = format!("{a}{b}{c}");
                        let mut at = 0;
                        for t in lex(&s, f) {
                            assert!(t.range.start >= at && t.range.end > t.range.start, "{s:?}");
                            assert!(s[at..t.range.start].trim().is_empty(), "{f:?} {s:?}");
                            at = t.range.end;
                        }
                        assert!(s[at..].trim().is_empty(), "{f:?} {s:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn comments_follow_the_engine() {
        let kinds = |s: &str, f| toks(s, f).into_iter().map(|t| t.0).collect::<Vec<_>>();
        let nested = "/* a /* b */ x */";
        assert_eq!(kinds(nested, Flavor::Postgres), vec![Kind::BlockComment]);
        assert_eq!(kinds(nested, Flavor::Duckdb), vec![Kind::BlockComment]);
        assert_eq!(
            texts(nested, Flavor::Mysql),
            ["/* a /* b */", "x", "*", "/"]
        );
        assert_eq!(texts("a # b\nc", Flavor::Mysql), ["a", "# b", "c"]);
        assert_eq!(texts("a # b\nc", Flavor::Postgres), ["a", "#", "b", "c"]);
        // MySQL needs a space after `--`.
        assert_eq!(texts("1--1", Flavor::Mysql), ["1", "-", "-", "1"]);
        assert_eq!(texts("1--1", Flavor::Sqlite), ["1", "--1"]);
        // PostgreSQL ends a line comment at a carriage return.
        assert_eq!(texts("-- a\rb", Flavor::Postgres), ["-- a", "b"]);
        assert_eq!(texts("-- a\rb", Flavor::Mysql), ["-- a\rb"]);
        let run = "select /*!50001 1 */ + 2";
        assert_eq!(
            texts(run, Flavor::Mysql),
            ["select", "/*!50001", "1", "*/", "+", "2"]
        );
        assert_eq!(texts(run, Flavor::Sqlite).len(), 4);
    }

    #[test]
    fn strings_follow_the_engine() {
        assert_eq!(texts(r"'a\' x", Flavor::Postgres), [r"'a\'", "x"]);
        assert_eq!(texts(r"'a\' x' y", Flavor::Mysql), [r"'a\' x'", "y"]);
        assert_eq!(texts(r"E'a\' x' y", Flavor::Postgres), [r"E'a\' x'", "y"]);
        assert_eq!(
            texts("E'a' -- c\n '\\'b' y", Flavor::Postgres),
            ["E'a' -- c\n '\\'b'", "y"]
        );
        assert_eq!(texts(r#""a\"b" y"#, Flavor::Mysql), [r#""a\"b""#, "y"]);
        assert_eq!(
            texts("$a$ ; $$ $a$ y", Flavor::Postgres),
            ["$a$ ; $$ $a$", "y"]
        );
        assert_eq!(texts("$$ ; $$", Flavor::Mysql).len(), 3);
        assert_eq!(texts("a$b$ ; $b$", Flavor::Postgres)[0], "a$b$");
        assert_eq!(texts("[a;b] c", Flavor::Sqlite), ["[a;b]", "c"]);
        assert_eq!(texts("`a;b` c", Flavor::Mysql), ["`a;b`", "c"]);
        assert!(!lex("'abc", Flavor::Postgres)[0].closed);
        assert!(!lex("/* /* */", Flavor::Postgres)[0].closed);
        assert!(lex("/* /* */", Flavor::Sqlite)[0].closed);
    }

    #[test]
    fn numbers_and_operators_stay_whole() {
        for n in ["0x1F", "1_000_000", "1.5e-3", ".5", "0b101", "1e5"] {
            for f in [Flavor::Postgres, Flavor::Duckdb, Flavor::Sqlite] {
                assert_eq!(toks(n, f), vec![(Kind::Num, n)], "{f:?}");
            }
        }
        assert_eq!(toks("0x1F", Flavor::Mysql), vec![(Kind::Num, "0x1F")]);
        assert_eq!(toks("1st", Flavor::Mysql), vec![(Kind::Word, "1st")]);
        assert_eq!(texts("1into t", Flavor::Postgres), ["1", "into", "t"]);
        for o in ["@@", "<->", "@-@", "->>", "?|", "<=>", "!~~*", "?-"] {
            let s = format!("a {o} b");
            assert_eq!(texts(&s, Flavor::Postgres), ["a", o, "b"]);
        }
        assert_eq!(texts("a=-1", Flavor::Postgres), ["a", "=", "-", "1"]);
        assert_eq!(texts("a<--1\nb", Flavor::Postgres), ["a", "<", "--1", "b"]);
        assert_eq!(texts("a::int", Flavor::Postgres), ["a", "::", "int"]);
        assert_eq!(texts("lbl:loop", Flavor::Mysql), ["lbl", ":", "loop"]);
    }

    #[test]
    fn a_unicode_space_separates_words_only_on_duckdb() {
        let s = "delete\u{a0}from";
        assert_eq!(texts(s, Flavor::Duckdb), ["delete", "from"]);
        assert_eq!(texts(s, Flavor::Postgres), [s]);
        assert_eq!(texts("ข้าวไข่ x", Flavor::Duckdb), ["ข้าวไข่", "x"]);
    }
}
