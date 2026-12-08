//! X9 (4): inline ⌘I in the console: rewrite the selection (or the
//! statement under the caret) from a one-line instruction. The reply is
//! shown as a line diff; Accept replaces only that range and nothing runs.

use crate::ai::AiResult;
use std::ops::Range;

/// Appended to the system prompt for an inline edit.
pub const INLINE_SYSTEM: &str = "Inline edit: the user selected SQL in the console and gave a one-line instruction. \
Reply with exactly one ```sql block holding the full replacement for the selected text, nothing else. \
Keep the user's formatting and names where you can; do not add statements that were not asked for.";

/// Marks an inline-edit turn (the Fake provider keys on it).
pub const MARK: &str = "Inline edit request.";

/// The user turn for an inline edit.
pub fn prompt(instruction: &str, original: &str) -> String {
    format!(
        "{MARK}\nInstruction: {}\n\nSelected SQL:\n```sql\n{}\n```",
        instruction.trim(),
        original.trim_end()
    )
}

/// The replacement in a reply: its SQL block(s), keeping the original's
/// trailing newline / semicolon style.
pub fn reply_sql(reply: &str, original: &str) -> Option<String> {
    let mut sql = super::extract_sql(reply)?;
    let orig = original.trim_end();
    if !orig.ends_with(';') && sql.ends_with(';') && !sql[..sql.len() - 1].contains(';') {
        sql.pop();
    }
    if orig.ends_with(';') && !sql.trim_end().ends_with(';') {
        sql.push(';');
    }
    // The selection's trailing whitespace stays as it was.
    sql.push_str(&original[orig.len()..]);
    Some(sql)
}

/// One line of an inline diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffLine {
    Same(String),
    Removed(String),
    Added(String),
}

/// Line diff of `a` → `b` (longest common subsequence; small inputs).
pub fn line_diff(a: &str, b: &str) -> Vec<DiffLine> {
    let a: Vec<&str> = a.trim_end().lines().collect();
    let b: Vec<&str> = b.trim_end().lines().collect();
    let (n, m) = (a.len(), b.len());
    // lcs[i][j] = LCS length of a[i..], b[j..].
    let mut lcs = vec![vec![0usize; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while i < n || j < m {
        if i < n && j < m && a[i] == b[j] {
            out.push(DiffLine::Same(a[i].to_owned()));
            i += 1;
            j += 1;
        } else if i < n && (j == m || lcs[i + 1][j] >= lcs[i][j + 1]) {
            // Removals first, then what replaces them.
            out.push(DiffLine::Removed(a[i].to_owned()));
            i += 1;
        } else {
            out.push(DiffLine::Added(b[j].to_owned()));
            j += 1;
        }
    }
    out
}

/// `text` with `range` replaced by `replacement`, only if the range still
/// holds `original` (the user may have typed meanwhile).
pub fn apply(
    text: &str,
    range: &Range<usize>,
    original: &str,
    replacement: &str,
) -> AiResult<String> {
    match text.get(range.clone()) {
        Some(t) if t == original => {
            let mut out = String::with_capacity(text.len() + replacement.len());
            out.push_str(&text[..range.start]);
            out.push_str(replacement);
            out.push_str(&text[range.end..]);
            Ok(out)
        }
        _ => Err("the console changed since you asked: ask again".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_marks_changed_lines() {
        let d = line_diff(
            "select *\nfrom t\nwhere a = 1;",
            "select id\nfrom t\nwhere a = 1\norder by id;",
        );
        assert_eq!(
            d,
            [
                DiffLine::Removed("select *".into()),
                DiffLine::Added("select id".into()),
                DiffLine::Same("from t".into()),
                DiffLine::Removed("where a = 1;".into()),
                DiffLine::Added("where a = 1".into()),
                DiffLine::Added("order by id;".into()),
            ]
        );
        assert!(
            line_diff("a\nb", "a\nb")
                .iter()
                .all(|l| matches!(l, DiffLine::Same(_)))
        );
    }

    #[test]
    fn accept_replaces_only_the_range() {
        let text = "select 1;\nselect * from t;\nselect 3;";
        let r = 10..26;
        assert_eq!(&text[r.clone()], "select * from t;");
        let out = apply(text, &r, "select * from t;", "select id from t;").unwrap();
        assert_eq!(out, "select 1;\nselect id from t;\nselect 3;");
        // Typed meanwhile: refused, nothing replaced.
        assert!(
            apply(
                "select 1;\nselect * from u;\nselect 3;",
                &r,
                "select * from t;",
                "x"
            )
            .is_err()
        );
        assert!(apply("short", &r, "select * from t;", "x").is_err());
    }

    #[test]
    fn reply_sql_keeps_the_selection_style() {
        let reply = "Here:\n```sql\nselect id from t\nwhere a = 1;\n```";
        assert_eq!(
            reply_sql(reply, "select * from t;\n").unwrap(),
            "select id from t\nwhere a = 1;\n"
        );
        assert_eq!(
            reply_sql(reply, "select * from t").unwrap(),
            "select id from t\nwhere a = 1"
        );
        assert!(reply_sql("no code here", "select 1").is_none());
        assert!(prompt("add a limit", "select 1\n").contains("```sql\nselect 1\n```"));
    }
}
