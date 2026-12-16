//! X4: the DBML lexer (`logos`). Every token keeps its byte span; comments
//! (`//`, `/* */`) and blanks other than newlines are skipped (they live
//! between statements, so the span-patching printer keeps them as text).

use logos::Logos;

use super::ast::Span;

#[derive(Logos, Debug, Clone, Copy, PartialEq, Eq)]
#[logos(skip r"[ \t\r\f]+")]
pub enum Tok {
    #[token("\n")]
    Newline,
    #[token("/*", block_comment)]
    BlockComment,
    #[token("//", line_comment)]
    LineComment,
    #[regex(r"[\p{L}_][\p{L}\p{N}_]*")]
    Ident,
    /// `"quoted name"` (also multi-word types).
    #[regex(r#""([^"\\\n]|\\.)*""#)]
    QuotedIdent,
    /// `'text'` with `\'` escapes.
    #[regex(r"'([^'\\\n]|\\.)*'")]
    Str,
    /// `'''multi-line text'''`.
    #[token("'''", triple)]
    TripleStr,
    /// `` `expression` ``; a doubled backtick inside stands for one.
    #[regex(r"`([^`]|``)*`")]
    Expr,
    #[regex(r"-?[0-9]+(\.[0-9]+)?")]
    Number,
    #[regex(r"#[0-9a-fA-F]+")]
    Color,
    #[token("{")]
    LBrace,
    #[token("}")]
    RBrace,
    #[token("[")]
    LBracket,
    #[token("]")]
    RBracket,
    #[token("(")]
    LParen,
    #[token(")")]
    RParen,
    #[token(",")]
    Comma,
    #[token(":")]
    Colon,
    #[token(".")]
    Dot,
    #[token("<>")]
    LtGt,
    #[token("<")]
    Lt,
    #[token(">")]
    Gt,
    #[token("-")]
    Dash,
    #[token("?")]
    Question,
    #[token("~")]
    Tilde,
    /// Anything else (reported by the parser where it shows up).
    Unknown,
}

fn block_comment(lex: &mut logos::Lexer<Tok>) -> logos::Skip {
    let rest = lex.remainder();
    let n = rest.find("*/").map(|i| i + 2).unwrap_or(rest.len());
    lex.bump(n);
    logos::Skip
}

fn line_comment(lex: &mut logos::Lexer<Tok>) -> logos::Skip {
    let rest = lex.remainder();
    lex.bump(rest.find('\n').unwrap_or(rest.len()));
    logos::Skip
}

fn triple(lex: &mut logos::Lexer<Tok>) {
    let rest = lex.remainder();
    let n = rest.find("'''").map(|i| i + 3).unwrap_or(rest.len());
    lex.bump(n);
}

/// One token: kind + byte span in the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub kind: Tok,
    pub span: Span,
}

/// The whole source as tokens (unknown characters become [`Tok::Unknown`]).
pub fn lex(src: &str) -> Vec<Token> {
    let mut out = Vec::new();
    let mut lx = Tok::lexer(src);
    while let Some(t) = lx.next() {
        out.push(Token {
            kind: t.unwrap_or(Tok::Unknown),
            span: lx.span(),
        });
    }
    out
}

/// `'it\'s'` → `it's`; `'''…'''` → the text with the common indentation
/// removed (the DBML multi-line string rule).
pub fn unquote(raw: &str) -> String {
    if let Some(inner) = raw
        .strip_prefix("'''")
        .map(|s| s.strip_suffix("'''").unwrap_or(s))
    {
        return dedent(inner);
    }
    let inner = raw.get(1..raw.len().saturating_sub(1)).unwrap_or_default();
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn dedent(s: &str) -> String {
    let s = s.strip_prefix('\n').unwrap_or(s);
    let s = s.trim_end_matches([' ', '\t']);
    let s = s.strip_suffix('\n').unwrap_or(s);
    let indent = s
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);
    s.lines()
        .map(|l| l.get(indent..).unwrap_or(l.trim_start()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A DBML string for `text` that [`unquote`] reads back unchanged:
/// `'''…'''` when it has line breaks and the multi-line form keeps it
/// exactly (no `'''` inside, nothing the dedent rule would change), else
/// `'…'` with `\\`, `\'` and `\n` escapes. Text from a database (a comment)
/// can never end the string early and turn into DBML statements.
pub fn quote(text: &str) -> String {
    if text.contains('\n') && !text.contains("'''") && dedent(&format!("\n{text}\n")) == text {
        format!("'''\n{text}\n'''")
    } else {
        format!(
            "'{}'",
            text.replace('\\', "\\\\")
                .replace('\'', "\\'")
                .replace('\n', "\\n")
        )
    }
}

/// `text` as a DBML `` `expression` `` that [`unexpr`] reads back: every
/// backtick inside is doubled (a DBreak extension, DBML has no escape there).
pub fn expr(text: &str) -> String {
    format!("`{}`", text.replace('`', "``"))
}

/// The text of a [`Tok::Expr`] token: outer backticks stripped, doubled
/// ones made single.
pub fn unexpr(raw: &str) -> String {
    raw.get(1..raw.len().saturating_sub(1))
        .unwrap_or_default()
        .replace("``", "`")
}

/// `"…"` for a name or a type: `\\`, `\"` and `\n` escaped, so a line break
/// in a catalog name never ends the token.
pub fn quote_name(name: &str) -> String {
    format!(
        "\"{}\"",
        name.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
    )
}

/// A name as DBML wants it: bare when it is a plain identifier, else `"…"`.
pub fn ident(name: &str) -> String {
    let plain = name
        .chars()
        .next()
        .is_some_and(|c| c.is_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    if plain {
        name.to_owned()
    } else {
        quote_name(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(s: &str) -> Vec<Tok> {
        lex(s).into_iter().map(|t| t.kind).collect()
    }

    #[test]
    fn tokens_spans_and_skipped_comments() {
        let src = "Table a { // c\n id int [pk] /* x\n y */ }";
        let t = lex(src);
        assert_eq!(t[0].kind, Tok::Ident);
        assert_eq!(&src[t[0].span.clone()], "Table");
        assert_eq!(
            kinds(src),
            vec![
                Tok::Ident,
                Tok::Ident,
                Tok::LBrace,
                Tok::Newline,
                Tok::Ident,
                Tok::Ident,
                Tok::LBracket,
                Tok::Ident,
                Tok::RBracket,
                Tok::RBrace
            ]
        );
    }

    #[test]
    fn strings_numbers_colors_and_operators() {
        assert_eq!(
            kinds(r"'it\'s' '''a'b''' `now()` -1.5 #3498DB <> < > - ?"),
            vec![
                Tok::Str,
                Tok::TripleStr,
                Tok::Expr,
                Tok::Number,
                Tok::Color,
                Tok::LtGt,
                Tok::Lt,
                Tok::Gt,
                Tok::Dash,
                Tok::Question
            ]
        );
        assert_eq!(unquote(r"'it\'s'"), "it's");
        assert_eq!(unquote("'''\n    a\n      b\n  '''"), "a\n  b");
        assert_eq!(quote("it's"), r"'it\'s'");
        assert_eq!(ident("order items"), "\"order items\"");
        assert_eq!(ident("orders"), "orders");
    }

    #[test]
    fn thai_names_are_identifiers() {
        assert_eq!(kinds("Table เมนู {}")[1], Tok::Ident);
    }

    #[test]
    fn printed_strings_names_and_expressions_lex_back_unchanged() {
        let samples = [
            "plain",
            "it's",
            "a\nb",
            "line one\n'''\nTable evil {\n id int\n}\n'''",
            "back\\slash\n\\'''x",
            "ends with backslash \\",
            "`tick` and ``double``",
            "  indented\n  lines",
            "trailing newline\n",
            "\n leading newline",
            "crlf\r\nline",
            "lone\rcr",
            "\\n is not a newline",
            "",
        ];
        for text in samples {
            let q = quote(text);
            let toks = lex(&q);
            assert_eq!(toks.len(), 1, "{q:?} lexed as {toks:?}");
            assert!(matches!(toks[0].kind, Tok::Str | Tok::TripleStr), "{q:?}");
            assert_eq!(unquote(&q), text, "{q:?}");

            let n = quote_name(text);
            let toks = lex(&n);
            assert_eq!(toks.len(), 1, "{n:?} lexed as {toks:?}");
            assert_eq!(toks[0].kind, Tok::QuotedIdent, "{n:?}");
            assert_eq!(unquote(&n), text, "{n:?}");

            let e = expr(text);
            let toks = lex(&e);
            assert_eq!(toks.len(), 1, "{e:?} lexed as {toks:?}");
            assert_eq!(toks[0].kind, Tok::Expr, "{e:?}");
            assert_eq!(unexpr(&e), text, "{e:?}");
        }
        // A multi-line comment without traps still prints as '''…'''.
        assert!(quote("first\nsecond").starts_with("'''"));
    }
}
