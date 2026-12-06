//! SQL syntax highlighting into an egui `LayoutJob`, coloured by the
//! theme's syntax table.

use crate::ui::tokens::Palette;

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
pub fn highlight(text: &str, font: egui::FontId, p: &Palette) -> egui::text::LayoutJob {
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
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let start = i;
        if b == b'-' && bytes.get(i + 1) == Some(&b'-') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            job.append(&text[start..i], 0.0, comment_fmt.clone());
        } else if b == b'\'' {
            i += 1;
            while i < bytes.len() && bytes[i] != b'\'' {
                i += 1;
            }
            i = (i + 1).min(bytes.len());
            job.append(&text[start..i], 0.0, fmt(syn.string));
        } else if b == b':'
            && bytes
                .get(i + 1)
                .is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_')
            && (i == 0 || bytes[i - 1] != b':')
        {
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            job.append(&text[start..i], 0.0, fmt(syn.parameter));
        } else if b.is_ascii_alphabetic() || b == b'_' {
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &text[start..i];
            let lower = word.to_ascii_lowercase();
            let color = if KEYWORDS.contains(&lower.as_str()) {
                syn.keyword
            } else if TYPE_WORDS.contains(&lower.as_str()) {
                syn.ty
            } else if bytes.get(i) == Some(&b'(') {
                syn.function
            } else {
                syn.identifier
            };
            job.append(word, 0.0, fmt(color));
        } else if b.is_ascii_digit() {
            while i < bytes.len() && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            job.append(&text[start..i], 0.0, fmt(syn.number));
        } else if b"=<>!+-*/%|".contains(&b) {
            i += 1;
            job.append(&text[start..i], 0.0, fmt(syn.operator));
        } else {
            // Advance one UTF-8 char.
            let ch_len = text[i..].chars().next().map(char::len_utf8).unwrap_or(1);
            i += ch_len;
            job.append(&text[start..i], 0.0, fmt(p.text));
        }
    }
    job
}
