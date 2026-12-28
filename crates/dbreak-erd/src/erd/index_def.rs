//! What an index's own `CREATE INDEX` text says beyond its columns. The
//! design model describes a plain index (columns, unique, method). Anything
//! else (a `WHERE`, an expression, `INCLUDE`, `DESC`, an operator class, a
//! prefix length) is kept word for word as the *tail*: what follows
//! `on <table>`, so the index can be made again exactly, under another name
//! or on another table, instead of as a plain one. Pure and tested.

/// The parts of a `CREATE INDEX` text the design needs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IndexText {
    /// `gin`, `hash`, `fulltext` …; `None` for the default (`btree`).
    pub method: Option<String>,
    /// The words after `on <table>`, when a list of columns does not say it all.
    pub tail: Option<String>,
}

/// Byte offset behind the quoted run that starts at `i` (`"…"`, `` `…` ``,
/// `'…'`, `[…]`), doubled quotes included; `None` when none starts there.
fn quoted_end(s: &str, i: usize) -> Option<usize> {
    let b = s.as_bytes();
    let close = match b.get(i)? {
        b'"' => b'"',
        b'`' => b'`',
        b'\'' => b'\'',
        b'[' => b']',
        _ => return None,
    };
    let mut k = i + 1;
    while k < b.len() {
        if b[k] == close {
            if b.get(k + 1) == Some(&close) {
                k += 2;
                continue;
            }
            return Some(k + 1);
        }
        k += 1;
    }
    Some(b.len())
}

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$' || b >= 0x80
}

/// The next word / quoted name / single character at or after `i`.
fn token(s: &str, i: usize) -> Option<(usize, usize)> {
    let b = s.as_bytes();
    let mut i = i;
    while b.get(i).is_some_and(u8::is_ascii_whitespace) {
        i += 1;
    }
    if i >= b.len() {
        return None;
    }
    if let Some(e) = quoted_end(s, i) {
        return Some((i, e));
    }
    let mut e = i;
    while b.get(e).is_some_and(|c| is_word(*c)) {
        e += 1;
    }
    Some((i, e.max(i + 1)))
}

/// `Name`, `"Na""me"` → the name; `None` for anything that is not one.
fn ident(s: &str) -> Option<String> {
    let s = s.trim();
    let c = s.chars().next()?;
    if matches!(c, '"' | '`' | '[') {
        if quoted_end(s, 0)? != s.len() || s.len() < 2 {
            return None;
        }
        let close = if c == '[' { ']' } else { c };
        return Some(s[1..s.len() - 1].replace(&format!("{close}{close}"), &close.to_string()));
    }
    s.bytes().all(is_word).then(|| s.to_owned())
}

/// `create … index … on [only] <table> <rest>` → (`fulltext` / `spatial`, rest).
fn split(def: &str) -> Option<(Option<String>, &str)> {
    let mut kind = None;
    let mut i = 0;
    loop {
        let (a, e) = token(def, i)?;
        let w = def[a..e].to_ascii_lowercase();
        i = e;
        match w.as_str() {
            "fulltext" | "spatial" => kind = Some(w),
            "on" => break,
            _ => {}
        }
    }
    let (a, e) = token(def, i)?;
    if def[a..e].eq_ignore_ascii_case("only") {
        i = e;
    }
    // `schema.table`
    loop {
        let (_, e) = token(def, i)?;
        i = e;
        match token(def, i) {
            Some((a, e)) if &def[a..e] == "." => i = e,
            _ => break,
        }
    }
    Some((kind, def[i..].trim().trim_end_matches(';').trim_end()))
}

/// The `(…)` at the start of `s`: its inside and what follows.
pub(super) fn parens(s: &str) -> Option<(&str, &str)> {
    let b = s.as_bytes();
    if b.first() != Some(&b'(') {
        return None;
    }
    let mut depth = 0usize;
    let mut i = 0;
    while i < b.len() {
        if let Some(e) = quoted_end(s, i) {
            i = e;
            continue;
        }
        match b[i] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&s[1..i], &s[i + 1..]));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Split at the commas outside parentheses and quotes.
fn items(s: &str) -> Vec<&str> {
    let b = s.as_bytes();
    let (mut depth, mut from, mut i) = (0i32, 0, 0);
    let mut out = Vec::new();
    while i < b.len() {
        if let Some(e) = quoted_end(s, i) {
            i = e;
            continue;
        }
        match b[i] {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b',' if depth == 0 => {
                out.push(s[from..i].trim());
                from = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(s[from..].trim());
    out
}

/// `using <method>` at the start of `s`.
fn using(s: &str) -> Option<(String, &str)> {
    let (a, e) = token(s, 0)?;
    if !s[a..e].eq_ignore_ascii_case("using") {
        return None;
    }
    let (a, e) = token(s, e)?;
    Some((s[a..e].to_ascii_lowercase(), s[e..].trim_start()))
}

/// Read `definition`; `columns` = the plain key columns the catalog lists.
/// A text that cannot be read says nothing (a plain index).
pub fn read(definition: &str, columns: &[String]) -> IndexText {
    let Some((kind, rest)) = split(definition) else {
        return IndexText::default();
    };
    let (mut method, body) = match using(rest) {
        Some((m, r)) => (Some(m), r),
        None => (None, rest),
    };
    let plain = parens(body).is_some_and(|(inside, after)| {
        let after = match using(after.trim_start()) {
            Some((m, r)) => {
                method = Some(m);
                r
            }
            None => after,
        };
        let names: Option<Vec<String>> = items(inside).into_iter().map(ident).collect();
        after.trim().is_empty()
            && names.is_some_and(|n| {
                n.len() == columns.len()
                    && n.iter()
                        .zip(columns)
                        .all(|(a, b)| a.eq_ignore_ascii_case(b))
            })
    });
    IndexText {
        method: kind.or(method.filter(|m| m != "btree")),
        tail: (!plain && !rest.is_empty()).then(|| rest.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols(c: &[&str]) -> Vec<String> {
        c.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn plain_indexes_have_no_tail() {
        for (def, c, method) in [
            (
                "CREATE INDEX i ON app.t USING btree (a, \"Order\")",
                &["a", "Order"][..],
                None,
            ),
            (
                "CREATE INDEX i ON ONLY \"my on\".\"t.x\" USING gin (doc)",
                &["doc"],
                Some("gin"),
            ),
            (
                "create unique index `i` on `t` (`a`) using btree",
                &["a"],
                None,
            ),
            ("create index i on t (a) using hash", &["a"], Some("hash")),
            (
                "create fulltext index i on t (a, b)",
                &["a", "b"],
                Some("fulltext"),
            ),
            ("CREATE INDEX IF NOT EXISTS i\n ON [t]( a );", &["a"], None),
        ] {
            let r = read(def, &cols(c));
            assert_eq!(r.tail, None, "{def}");
            assert_eq!(r.method.as_deref(), method, "{def}");
        }
    }

    #[test]
    fn what_the_columns_do_not_say_is_kept() {
        for (def, c, tail) in [
            (
                "CREATE UNIQUE INDEX i ON app.t USING btree (email) WHERE (deleted_at IS NULL)",
                &["email"][..],
                "USING btree (email) WHERE (deleted_at IS NULL)",
            ),
            (
                "CREATE INDEX i ON app.t USING btree (lower(name))",
                &[],
                "USING btree (lower(name))",
            ),
            (
                "CREATE INDEX i ON app.t USING btree (a) INCLUDE (b)",
                &["a", "b"],
                "USING btree (a) INCLUDE (b)",
            ),
            (
                "CREATE INDEX i ON app.t USING btree (a DESC, b)",
                &["a", "b"],
                "USING btree (a DESC, b)",
            ),
            (
                "create index i on t (a(10), (lower(b))) using btree",
                &["a"],
                "(a(10), (lower(b))) using btree",
            ),
        ] {
            assert_eq!(read(def, &cols(c)).tail.as_deref(), Some(tail), "{def}");
        }
        assert_eq!(read("", &cols(&["a"])), IndexText::default());
    }
}
