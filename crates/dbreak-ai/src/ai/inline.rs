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

/// Line diff of `a` → `b`: the common first and last lines are kept, the
/// middle is a longest-common-subsequence diff when its table stays within
/// [`MAX_LCS_CELLS`](dbreak_core::limits::MAX_LCS_CELLS), else a plain
/// replacement (S5b #16: the reply can be any size and this runs per frame).
pub fn line_diff(a: &str, b: &str) -> Vec<DiffLine> {
    let a: Vec<&str> = a.trim_end().lines().collect();
    let b: Vec<&str> = b.trim_end().lines().collect();
    let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let suf = a[pre..]
        .iter()
        .rev()
        .zip(b[pre..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (am, bm) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    let mut out: Vec<DiffLine> = a[..pre]
        .iter()
        .map(|l| DiffLine::Same((*l).to_owned()))
        .collect();
    let (n, m) = (am.len(), bm.len());
    let cells = (n + 1).saturating_mul(m + 1);
    if cells > dbreak_core::limits::MAX_LCS_CELLS {
        out.extend(am.iter().map(|l| DiffLine::Removed((*l).to_owned())));
        out.extend(bm.iter().map(|l| DiffLine::Added((*l).to_owned())));
    } else {
        // lcs[i * w + j] = LCS length of am[i..], bm[j..].
        let w = m + 1;
        let mut lcs = vec![0u32; cells];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                lcs[i * w + j] = if am[i] == bm[j] {
                    lcs[(i + 1) * w + j + 1] + 1
                } else {
                    lcs[(i + 1) * w + j].max(lcs[i * w + j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n || j < m {
            if i < n && j < m && am[i] == bm[j] {
                out.push(DiffLine::Same(am[i].to_owned()));
                i += 1;
                j += 1;
            } else if i < n && (j == m || lcs[(i + 1) * w + j] >= lcs[i * w + j + 1]) {
                // Removals first, then what replaces them.
                out.push(DiffLine::Removed(am[i].to_owned()));
                i += 1;
            } else {
                out.push(DiffLine::Added(bm[j].to_owned()));
                j += 1;
            }
        }
    }
    out.extend(
        a[a.len() - suf..]
            .iter()
            .map(|l| DiffLine::Same((*l).to_owned())),
    );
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
    fn huge_diffs_fall_back_to_a_plain_replacement_quickly() {
        let a: String = (0..20_000).map(|i| format!("a{i}\n")).collect();
        let b: String = (0..20_000).map(|i| format!("b{i}\n")).collect();
        let t = std::time::Instant::now();
        let d = line_diff(&a, &b);
        assert!(t.elapsed().as_secs() < 1);
        assert_eq!(d.len(), 40_000);
        assert_eq!(d[0], DiffLine::Removed("a0".into()));
        assert_eq!(d[20_000], DiffLine::Added("b0".into()));
    }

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
