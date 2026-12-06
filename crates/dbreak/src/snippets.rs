//! X6 snippets (pure: no egui; reading the file is the caller's job).
//!
//! One list for the console and the DBML code pane: built-ins, then the
//! user's `~/.config/dbreak/snippets.toml`, then the workspace's older
//! `snippets.toml` (`abbr` / `text`). A later entry with the same prefix and
//! scope replaces an earlier one. Bodies use the X1 placeholder syntax
//! (`${1:default}`, `$1`, `$0`, see [`crate::complete::expand_placeholders`]).
//!
//! ```toml
//! [[snippet]]
//! prefix = "selw"
//! body = "select * from ${1:table} where ${2:condition}$0"
//! description = "select with a condition"
//! scope = "sql"          # or "dbml"; default "sql"
//! ```

use serde::{Deserialize, Serialize};

use crate::suggest::{Item, Kind, fuzzy};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    #[default]
    Sql,
    Dbml,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub prefix: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default)]
    pub scope: Scope,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct File {
    #[serde(default, rename = "snippet")]
    pub snippets: Vec<Snippet>,
}

fn sn(prefix: &str, body: &str, description: &str, scope: Scope) -> Snippet {
    Snippet {
        prefix: prefix.into(),
        body: body.into(),
        description: description.into(),
        scope,
    }
}

/// The snippets every console has.
pub fn builtins() -> Vec<Snippet> {
    use Scope::{Dbml, Sql};
    vec![
        sn(
            "sel",
            "select * from ${1:table}$0",
            "select all columns",
            Sql,
        ),
        sn(
            "selw",
            "select * from ${1:table} where ${2:condition}$0",
            "select with a condition",
            Sql,
        ),
        sn(
            "cnt",
            "select count(*) from ${1:table}$0",
            "count rows",
            Sql,
        ),
        sn(
            "ins",
            "insert into ${1:table} (${2:columns}) values (${3:values})$0",
            "insert a row",
            Sql,
        ),
        sn(
            "upd",
            "update ${1:table} set ${2:column} = ${3:value} where ${4:condition}$0",
            "update rows",
            Sql,
        ),
        sn(
            "del",
            "delete from ${1:table} where ${2:condition}$0",
            "delete rows",
            Sql,
        ),
        sn(
            "cte",
            "with ${1:name} as (\n  select ${2:*} from ${3:table}\n)\nselect * from ${1:name}$0",
            "common table expression",
            Sql,
        ),
        sn(
            "join",
            "join ${1:table} ${2:t} on ${2:t}.${3:id} = $0",
            "join (alias typed once, used twice)",
            Sql,
        ),
        sn(
            "lj",
            "left join ${1:table} ${2:t} on ${2:t}.${3:id} = $0",
            "left join",
            Sql,
        ),
        sn(
            "grp",
            "select ${1:column}, count(*) from ${2:table} group by ${1:column} order by count(*) desc$0",
            "count per value",
            Sql,
        ),
        sn(
            "case",
            "case when ${1:condition} then ${2:value} else ${3:other} end$0",
            "case expression",
            Sql,
        ),
        sn(
            "ex",
            "exists (select 1 from ${1:table} where ${2:condition})$0",
            "exists subquery",
            Sql,
        ),
        sn("lim", "limit ${1:100}$0", "limit", Sql),
        sn(
            "tbl",
            "Table ${1:name} {\n  id integer [pk, increment]\n  $0\n}",
            "DBML table",
            Dbml,
        ),
        sn(
            "ref",
            "Ref: ${1:child}.${2:parent_id} > ${3:parent}.id$0",
            "DBML relation (many-to-one)",
            Dbml,
        ),
        sn(
            "enum",
            "enum ${1:name} {\n  ${2:value}\n}$0",
            "DBML enum",
            Dbml,
        ),
        sn("note", "Note: '${1:text}'$0", "DBML note", Dbml),
        sn(
            "grp",
            "TableGroup ${1:name} {\n  ${2:table}\n}$0",
            "DBML table group",
            Dbml,
        ),
    ]
}

/// Parse a `snippets.toml`.
pub fn parse(text: &str) -> Result<Vec<Snippet>, String> {
    toml::from_str::<File>(text)
        .map(|f| f.snippets)
        .map_err(|e| e.to_string())
}

/// The workspace's older format (`abbr` / `text`) as SQL snippets.
pub fn from_workspace(list: &[crate::workspace::Snippet]) -> Vec<Snippet> {
    list.iter()
        .map(|s| sn(&s.abbr, &s.text, &s.description, Scope::Sql))
        .collect()
}

/// Layers in order (built-ins first): a later prefix in the same scope
/// replaces the earlier one in place; new prefixes are appended.
pub fn merge(layers: impl IntoIterator<Item = Vec<Snippet>>) -> Vec<Snippet> {
    let mut out: Vec<Snippet> = Vec::new();
    for layer in layers {
        for s in layer {
            if s.prefix.is_empty() {
                continue;
            }
            match out
                .iter_mut()
                .find(|o| o.prefix == s.prefix && o.scope == s.scope)
            {
                Some(o) => *o = s,
                None => out.push(s),
            }
        }
    }
    out
}

/// The word (letters, digits, `_`) that ends at `caret` and where it
/// starts; `None` after a `.` (that is a postfix or a column).
pub fn word_at(text: &str, caret: usize) -> Option<(usize, &str)> {
    if caret > text.len() || !text.is_char_boundary(caret) {
        return None;
    }
    let before = &text[..caret];
    let start = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
        .last()
        .map(|(i, _)| i)?;
    if before[..start].ends_with('.') {
        return None;
    }
    Some((start, &before[start..]))
}

/// Snippet items for the suggestion popup: prefixes that start with the
/// word before the caret (an exact match ranks first).
pub fn items(text: &str, caret: usize, scope: Scope, list: &[Snippet]) -> Vec<Item> {
    let Some((start, word)) = word_at(text, caret) else {
        return Vec::new();
    };
    let w = word.to_ascii_lowercase();
    list.iter()
        .filter(|s| s.scope == scope && s.prefix.to_ascii_lowercase().starts_with(&w))
        .filter_map(|s| {
            let f = fuzzy(&w, &s.prefix)?;
            let exact = s.prefix.eq_ignore_ascii_case(word);
            Some(Item {
                label: s.prefix.clone(),
                insert: s.body.clone(),
                detail: if s.description.is_empty() {
                    one_line(&s.body)
                } else {
                    s.description.clone()
                },
                kind: Kind::Snippet,
                start,
                score: f + if exact { 2000 } else { 840 },
            })
        })
        .collect()
}

/// Merge snippet items into a suggestion list (or make one from them).
pub fn merge_into(
    s: Option<crate::suggest::Suggestions>,
    snips: Vec<Item>,
) -> Option<crate::suggest::Suggestions> {
    if snips.is_empty() {
        return s;
    }
    let mut s = s.unwrap_or(crate::suggest::Suggestions {
        value_target: None,
        hint: None,
        items: Vec::new(),
    });
    for it in snips {
        if !s
            .items
            .iter()
            .any(|o| o.kind == Kind::Snippet && o.label == it.label)
        {
            s.items.push(it);
        }
    }
    s.items.sort_by_key(|i| std::cmp::Reverse(i.score));
    s.items.truncate(crate::suggest::MAX_ITEMS);
    Some(s)
}

/// If the word before `caret` is exactly a snippet prefix: the range to
/// replace and the body (Tab with no popup open).
pub fn expand_at<'a>(
    text: &str,
    caret: usize,
    scope: Scope,
    list: &'a [Snippet],
) -> Option<(std::ops::Range<usize>, &'a str)> {
    let (start, word) = word_at(text, caret)?;
    list.iter()
        .find(|s| s.scope == scope && s.prefix == word)
        .map(|s| (start..caret, s.body.as_str()))
}

fn one_line(body: &str) -> String {
    let e = crate::complete::expand_placeholders(body);
    e.text.split_whitespace().collect::<Vec<_>>().join(" ")
}

static ACTIVE: std::sync::RwLock<Vec<Snippet>> = std::sync::RwLock::new(Vec::new());

/// The list the app loaded (built-ins until it does); the DBML code pane
/// reads it without a handle on the app.
pub fn active() -> Vec<Snippet> {
    let v = ACTIVE.read().map(|v| v.clone()).unwrap_or_default();
    if v.is_empty() { builtins() } else { v }
}

pub fn set_active(list: Vec<Snippet>) {
    if let Ok(mut g) = ACTIVE.write() {
        *g = list;
    }
}

/// The commented template written as a new `snippets.toml`.
pub const TEMPLATE: &str = "# DBreak snippets: type the prefix in a console (or the DBML code pane for\n\
# scope = \"dbml\"), pick it from the suggestion list or press Tab, then Tab\n\
# through the placeholders. ${1:default}, $1 and $0 (final caret) work like\n\
# the built-ins; a prefix that matches a built-in replaces it.\n\
#\n\
# [[snippet]]\n\
# prefix = \"selw\"\n\
# body = \"select * from ${1:table} where ${2:condition}$0\"\n\
# description = \"select with a condition\"\n\
# scope = \"sql\"\n";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::complete::{apply, expand_placeholders, shift_stops};

    #[test]
    fn user_file_parses_and_overrides_builtins() {
        let user = parse(
            r#"
[[snippet]]
prefix = "sel"
body = "select ${1:cols} from ${2:t}$0"

[[snippet]]
prefix = "tbl2"
body = "Table $1 {}"
scope = "dbml"
"#,
        )
        .expect("parses");
        assert_eq!(user[0].scope, Scope::Sql);
        assert_eq!(user[1].scope, Scope::Dbml);
        let all = merge([builtins(), user]);
        let sel: Vec<_> = all.iter().filter(|s| s.prefix == "sel").collect();
        assert_eq!(sel.len(), 1);
        assert_eq!(sel[0].body, "select ${1:cols} from ${2:t}$0");
        assert!(all.iter().any(|s| s.prefix == "tbl2"));
        // `grp` exists in both scopes and both survive.
        assert_eq!(all.iter().filter(|s| s.prefix == "grp").count(), 2);
    }

    #[test]
    fn bad_file_is_an_error_not_a_panic() {
        assert!(parse("[[snippet]]\nprefix = 1").is_err());
        assert!(parse(TEMPLATE).expect("template parses").is_empty());
    }

    #[test]
    fn items_match_prefixes_in_scope_and_exact_ranks_first() {
        let all = builtins();
        let it = items("se", 2, Scope::Sql, &all);
        let labels: Vec<&str> = it.iter().map(|i| i.label.as_str()).collect();
        assert!(
            labels.contains(&"sel") && labels.contains(&"selw"),
            "{labels:?}"
        );
        assert!(it.iter().all(|i| i.kind == Kind::Snippet && i.start == 0));
        let mut it = items("x; sel", 6, Scope::Sql, &all);
        it.sort_by_key(|i| std::cmp::Reverse(i.score));
        assert_eq!(it[0].label, "sel");
        assert_eq!(it[0].start, 3);
        // DBML snippets do not show in SQL and vice versa.
        assert!(items("tb", 2, Scope::Sql, &all).is_empty());
        assert_eq!(items("tb", 2, Scope::Dbml, &all)[0].label, "tbl");
        // After a dot it is a postfix / column, not a snippet.
        assert!(items("orders.sel", 10, Scope::Sql, &all).is_empty());
    }

    #[test]
    fn sel_expands_and_tab_walks_the_placeholders() {
        let all = builtins();
        let it = items("sel", 3, Scope::Sql, &all)
            .into_iter()
            .find(|i| i.label == "sel")
            .expect("sel");
        let mut text = String::from("sel");
        let (start, e) = apply(&mut text, 3, &it);
        assert_eq!(text, "select * from table");
        assert_eq!(start, 0);
        // Stop 1 = `table`, then the final caret.
        assert_eq!(e.stops, vec![vec![14..19], vec![19..19]]);
        // Typing `orders` over stop 1 (+1 byte) moves the final caret.
        let mut rest = vec![e.stops[1].clone()];
        shift_stops(&mut rest, &e.stops[0], 1);
        assert_eq!(rest[0], vec![20..20]);
    }

    #[test]
    fn selw_and_cte_mirror_repeated_placeholders() {
        let all = builtins();
        let cte = all.iter().find(|s| s.prefix == "cte").expect("cte");
        let e = expand_placeholders(&cte.body);
        assert!(e.text.starts_with("with name as ("));
        assert!(e.text.ends_with("select * from name"));
        // `${1:name}` appears twice: one group with two ranges.
        assert_eq!(e.stops[0].len(), 2);
        assert_eq!(&e.text[e.stops[0][1].clone()], "name");
        let selw = all.iter().find(|s| s.prefix == "selw").expect("selw");
        let e = expand_placeholders(&selw.body);
        assert_eq!(e.text, "select * from table where condition");
        assert_eq!(e.stops.len(), 3);
    }

    #[test]
    fn exact_prefix_expands_with_tab_only() {
        let all = merge([
            builtins(),
            from_workspace(&crate::workspace::default_snippets()),
        ]);
        let (r, body) = expand_at("select 1; del", 13, Scope::Sql, &all).expect("del");
        assert_eq!(r, 10..13);
        assert!(body.starts_with("delete from"));
        assert!(expand_at("de", 2, Scope::Sql, &all).is_none());
        // The workspace's older `jo` still works.
        assert!(expand_at("jo", 2, Scope::Sql, &all).is_some());
    }

    #[test]
    fn workspace_abbreviations_expand_like_before() {
        let sn = from_workspace(&crate::workspace::default_snippets());
        let (r, t) = expand_at("sel", 3, Scope::Sql, &sn).expect("sel");
        assert_eq!((r, t), (0..3, "select * from ${1:table}$0"));
        let text = "x;\ncnt";
        let (r, t) = expand_at(text, text.len(), Scope::Sql, &sn).expect("cnt");
        assert_eq!((r, t), (3..6, "select count(*) from ${1:table}$0"));
        assert!(expand_at("select", 6, Scope::Sql, &sn).is_none());
        assert!(expand_at("t.sel", 5, Scope::Sql, &sn).is_none());
        assert!(expand_at("sel ", 4, Scope::Sql, &sn).is_none());
        assert!(expand_at("", 0, Scope::Sql, &sn).is_none());
    }

    #[test]
    fn merge_into_keeps_suggestions_and_ranks_exact_snippet_first() {
        let base = crate::suggest::Suggestions {
            value_target: None,
            hint: None,
            items: vec![Item {
                label: "select".into(),
                insert: "select".into(),
                detail: String::new(),
                kind: Kind::Keyword,
                start: 0,
                score: 4300,
            }],
        };
        let all = builtins();
        let s = merge_into(Some(base), items("sel", 3, Scope::Sql, &all)).expect("some");
        assert_eq!(s.items[0].label, "sel");
        assert!(s.items.iter().any(|i| i.label == "select"));
        assert!(merge_into(None, Vec::new()).is_none());
    }
}
