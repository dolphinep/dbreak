//! W1a dangerous-statement linter: run before any statement is sent. Pure;
//! the app shows the findings in the confirmation dialog.
//!
//! Flags `UPDATE` / `DELETE` without `WHERE` (always asked, cannot be turned
//! off), `DROP …`, `TRUNCATE`, `ALTER TABLE … DROP COLUMN`, and a `SELECT`
//! without `LIMIT` on a table the planner estimates at more than a million rows.

use crate::sql::words;

/// Above this many estimated rows a LIMIT-less SELECT is flagged.
pub const BIG_TABLE_ROWS: i64 = 1_000_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// UPDATE / DELETE that touches every row. Never skippable.
    NoWhere,
    Drop,
    Truncate,
    DropColumn,
    /// SELECT without LIMIT on a big table (estimate in rows).
    BigScan(i64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub kind: Kind,
    /// One line for the dialog.
    pub message: String,
}

impl Finding {
    /// The "don't ask again" checkbox never silences this one.
    pub fn always_ask(&self) -> bool {
        self.kind == Kind::NoWhere
    }
}

/// Findings for one statement. `estimate(schema, table)` returns the row
/// estimate of a table (schema `None` when the statement did not qualify it).
pub fn check(text: &str, estimate: &dyn Fn(Option<&str>, &str) -> Option<i64>) -> Vec<Finding> {
    let w = words(text);
    let mut out = Vec::new();
    let Some(first) = w.first().map(String::as_str) else {
        return out;
    };
    let has = |k: &str| w.iter().any(|x| x == k);
    // `with … delete/update` counts like the bare verb.
    let verb = if first == "with" {
        // The main statement after the CTEs: a write verb wins over the
        // `select`s inside them.
        w.iter()
            .map(String::as_str)
            .find(|x| matches!(*x, "update" | "delete" | "insert"))
            .unwrap_or("select")
    } else {
        first
    };
    match verb {
        "update" | "delete" if !has("where") => {
            let target = target_after(text, if verb == "update" { "update" } else { "from" });
            out.push(Finding {
                kind: Kind::NoWhere,
                message: format!(
                    "{} without WHERE changes every row{}",
                    verb.to_ascii_uppercase(),
                    target.map(|t| format!(" of {t}")).unwrap_or_default()
                ),
            });
        }
        "drop" => {
            let what = w.get(1).map(String::as_str).unwrap_or("object");
            out.push(Finding {
                kind: Kind::Drop,
                message: format!(
                    "DROP {} removes it and its data for good",
                    what.to_ascii_uppercase()
                ),
            });
        }
        "truncate" => out.push(Finding {
            kind: Kind::Truncate,
            message: "TRUNCATE deletes every row (no WHERE, no per-row triggers)".into(),
        }),
        "alter"
            if w.windows(2).any(|p| p[0] == "drop" && p[1] == "column")
                || (has("drop")
                    && !has("constraint")
                    && !has("default")
                    && !has("not")
                    && !has("index")) =>
        {
            out.push(Finding {
                kind: Kind::DropColumn,
                message: "ALTER … DROP COLUMN removes the column and its data".into(),
            });
        }
        "select" if !has("limit") && !has("fetch") && !has("top") => {
            if let Some((schema, table)) = target_after(text, "from").map(split_name)
                && let Some(n) = estimate(schema.as_deref(), &table)
                && n > BIG_TABLE_ROWS
            {
                out.push(Finding {
                    kind: Kind::BigScan(n),
                    message: format!(
                        "SELECT without LIMIT on {table} (~{} rows estimated)",
                        thousands(n)
                    ),
                });
            }
        }
        _ => {}
    }
    out
}

/// The (possibly qualified, unquoted) name right after keyword `kw`.
fn target_after(text: &str, kw: &str) -> Option<String> {
    let mut toks = tokens(text).into_iter();
    while let Some(t) = toks.next() {
        if t.eq_ignore_ascii_case(kw) {
            let mut name = toks.next()?;
            // `delete from only x`, `update only x`
            if name.eq_ignore_ascii_case("only") {
                name = toks.next()?;
            }
            return Some(name);
        }
    }
    None
}

fn split_name(n: String) -> (Option<String>, String) {
    match n.rsplit_once('.') {
        Some((s, t)) => (Some(s.to_owned()), t.to_owned()),
        None => (None, n),
    }
}

/// Identifier-ish tokens (quotes stripped, dots kept), outside comments and
/// string literals.
fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = text.chars().peekable();
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        if !cur.is_empty() {
            out.push(std::mem::take(cur));
        }
    };
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                flush(&mut cur, &mut out);
                for d in chars.by_ref() {
                    if d == '\'' {
                        break;
                    }
                }
            }
            '-' if chars.peek() == Some(&'-') => {
                flush(&mut cur, &mut out);
                for d in chars.by_ref() {
                    if d == '\n' {
                        break;
                    }
                }
            }
            '"' | '`' | '[' | ']' => {}
            c if c.is_alphanumeric() || c == '_' || c == '.' || c == '$' => cur.push(c),
            _ => flush(&mut cur, &mut out),
        }
    }
    flush(&mut cur, &mut out);
    out
}

fn thousands(n: i64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: Option<&str>, _: &str) -> Option<i64> {
        None
    }

    fn kinds(text: &str) -> Vec<Kind> {
        check(text, &none).into_iter().map(|f| f.kind).collect()
    }

    #[test]
    fn update_and_delete_without_where() {
        assert_eq!(kinds("delete from orders"), vec![Kind::NoWhere]);
        assert_eq!(kinds("UPDATE menu SET price = 0"), vec![Kind::NoWhere]);
        assert!(kinds("delete from orders where id = 1").is_empty());
        assert!(kinds("update menu set price = 0 where id = 2").is_empty());
        let f = check("delete from public.orders", &none);
        assert!(f[0].always_ask());
        assert!(f[0].message.contains("public.orders"));
    }

    #[test]
    fn where_inside_a_string_does_not_count() {
        assert_eq!(
            kinds("update notes set body = 'where'"),
            vec![Kind::NoWhere]
        );
    }

    #[test]
    fn cte_delete_without_where() {
        assert_eq!(
            kinds("with x as (select 1) delete from orders"),
            vec![Kind::NoWhere]
        );
    }

    #[test]
    fn drop_truncate_drop_column() {
        assert_eq!(kinds("drop table orders"), vec![Kind::Drop]);
        assert_eq!(kinds("truncate orders"), vec![Kind::Truncate]);
        assert_eq!(
            kinds("alter table menu drop column note"),
            vec![Kind::DropColumn]
        );
        assert_eq!(kinds("alter table menu drop note"), vec![Kind::DropColumn]);
        assert!(kinds("alter table menu drop constraint menu_pk").is_empty());
        assert!(kinds("alter table menu add column note text").is_empty());
        assert!(!check("drop table x", &none)[0].always_ask());
    }

    #[test]
    fn big_select_without_limit() {
        let est = |s: Option<&str>, t: &str| match (s, t) {
            (_, "events") => Some(5_000_000),
            (Some("shop"), "orders") => Some(2_000_000),
            _ => Some(10),
        };
        let k = |q: &str| {
            check(q, &est)
                .into_iter()
                .map(|f| f.kind)
                .collect::<Vec<_>>()
        };
        assert_eq!(k("select * from events"), vec![Kind::BigScan(5_000_000)]);
        assert_eq!(
            k("select id from shop.orders"),
            vec![Kind::BigScan(2_000_000)]
        );
        assert!(k("select * from events limit 100").is_empty());
        assert!(k("select * from menu").is_empty());
        let f = check("select * from events", &est);
        assert!(f[0].message.contains("5,000,000"));
    }

    #[test]
    fn reads_and_inserts_are_quiet() {
        assert!(kinds("select 1").is_empty());
        assert!(kinds("insert into menu (name) values ('x')").is_empty());
        assert!(kinds("").is_empty());
    }
}
