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
            b'\'' => i = skip_quoted(bytes, i, b'\''),
            b'"' => i = skip_quoted(bytes, i, b'"'),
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

fn dollar_tag_end(bytes: &[u8], i: usize) -> Option<usize> {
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
#[allow(dead_code)]
pub fn looks_like_query(text: &str) -> bool {
    let head = text.trim_start().to_ascii_lowercase();
    ["select", "with", "show", "explain", "table", "values"]
        .iter()
        .any(|k| head.starts_with(k))
        || head.contains(" returning ")
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
