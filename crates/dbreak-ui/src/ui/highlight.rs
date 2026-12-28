//! SQL syntax highlighting into an egui `LayoutJob`, coloured by the
//! theme's syntax table.

use crate::ui::tokens::Palette;
use dbreak_core::lex::{Flavor, Kind, Lexer};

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
    "join",
    "left",
    "right",
    "inner",
    "outer",
    "on",
    "group",
    "by",
    "order",
    "limit",
    "offset",
    "insert",
    "into",
    "values",
    "update",
    "set",
    "delete",
    "create",
    "table",
    "drop",
    "alter",
    "with",
    "returning",
    "distinct",
    "having",
    "union",
    "all",
    "case",
    "when",
    "then",
    "else",
    "end",
    "like",
    "between",
    "exists",
    "true",
    "false",
    "begin",
    "commit",
    "rollback",
    "explain",
    "analyze",
    "primary",
    "key",
    "references",
    "default",
    "index",
    "view",
];

/// SQL type names highlighted as `syntax.type` (X2).
const TYPE_WORDS: &[&str] = &[
    "int",
    "integer",
    "bigint",
    "smallint",
    "serial",
    "bigserial",
    "text",
    "varchar",
    "char",
    "boolean",
    "bool",
    "numeric",
    "decimal",
    "real",
    "double",
    "float",
    "date",
    "time",
    "timestamp",
    "timestamptz",
    "interval",
    "json",
    "jsonb",
    "uuid",
    "bytea",
    "blob",
];

/// SQL highlighting (X2: every role of the theme's syntax table): keywords,
/// types, functions (a word before `(`), `:name` parameters, strings,
/// numbers, comments, operators.
pub fn highlight(f: Flavor, text: &str, font: egui::FontId, p: &Palette) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let syn = &p.syntax;
    let fmt = |c: egui::Color32| TextFormat {
        font_id: font.clone(),
        color: c,
        ..Default::default()
    };
    let comment_fmt = TextFormat {
        italics: true,
        ..fmt(syn.comment)
    };
    let mut job = LayoutJob::default();
    let mut toks = Lexer::new(text, f).peekable();
    let mut last = 0;
    // Plain text (spaces, commas, brackets) is one run up to the next
    // coloured token, not one section per character.
    let plain = |job: &mut LayoutJob, from: usize, to: usize| {
        if to > from {
            job.append(&text[from..to], 0.0, fmt(p.text));
        }
    };
    while let Some(t) = toks.next() {
        let raw = &text[t.range.clone()];
        let format = match t.kind {
            Kind::LineComment | Kind::BlockComment => comment_fmt.clone(),
            Kind::Str => fmt(syn.string),
            Kind::Num => fmt(syn.number),
            Kind::Param => fmt(syn.parameter),
            Kind::Op => fmt(syn.operator),
            Kind::Word => {
                let lower = raw.to_ascii_lowercase();
                let call = toks
                    .peek()
                    .is_some_and(|n| n.kind == Kind::Open && n.range.start == t.range.end);
                fmt(if KEYWORDS.contains(&lower.as_str()) {
                    syn.keyword
                } else if TYPE_WORDS.contains(&lower.as_str()) {
                    syn.ty
                } else if call {
                    syn.function
                } else {
                    syn.identifier
                })
            }
            _ => continue,
        };
        plain(&mut job, last, t.range.start);
        last = t.range.end;
        job.append(raw, 0.0, format);
    }
    plain(&mut job, last, text.len());
    job
}
