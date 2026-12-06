//! X4: suggestions in the DBML code pane (keywords, settings and their
//! values, table / column / enum names after `ref:` and in `Ref`, types),
//! ranked with the X1 engine's fuzzy matcher and shown in its popup.

use crate::erd::design::Design;
use crate::suggest::{Item, Kind, Suggestions, fuzzy};

const STATEMENTS: &[&str] = &[
    "Table",
    "Ref",
    "Enum",
    "TableGroup",
    "Note",
    "Project",
    "TablePartial",
    "indexes",
    "checks",
];
const COLUMN_SETTINGS: &[&str] = &[
    "pk",
    "not null",
    "null",
    "unique",
    "increment",
    "default: ",
    "note: ",
    "ref: > ",
    "check: ",
];
const REF_SETTINGS: &[&str] = &["delete: ", "update: ", "color: "];
const ACTIONS: &[&str] = &[
    "cascade",
    "restrict",
    "set null",
    "set default",
    "no action",
];
const TYPES: &[&str] = &[
    "integer",
    "bigint",
    "smallint",
    "serial",
    "bigserial",
    "numeric(10,2)",
    "real",
    "boolean",
    "text",
    "varchar(255)",
    "char(2)",
    "date",
    "time",
    "timestamp",
    "timestamptz",
    "uuid",
    "jsonb",
    "bytea",
];

fn word_start(text: &str, caret: usize) -> usize {
    text[..caret]
        .char_indices()
        .rev()
        .find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '.'))
        .map(|(i, c)| i + c.len_utf8())
        .unwrap_or(0)
}

/// Suggestions at byte `caret`; `None` when there is nothing to offer
/// (unless `forced`, which also offers with an empty prefix).
pub fn suggest(text: &str, caret: usize, d: &Design, forced: bool) -> Option<Suggestions> {
    let caret = caret.min(text.len());
    let start = word_start(text, caret);
    let word = &text[start..caret];
    if word.is_empty() && !forced {
        return None;
    }
    let line_start = text[..start].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let before = &text[line_start..start];
    let in_brackets = before
        .rfind('[')
        .is_some_and(|b| before.rfind(']').is_none_or(|e| e < b));
    let trimmed = before.trim_end();
    let mut cands: Vec<(String, Kind, String)> = Vec::new();
    let tables = || {
        d.tables
            .iter()
            .flat_map(|t| {
                let tn = if t.schema == d.schema {
                    t.name.clone()
                } else {
                    t.qualified()
                };
                t.columns.iter().map(move |c| {
                    (
                        format!("{tn}.{}", c.name),
                        Kind::Column,
                        c.type_sql(d.engine),
                    )
                })
            })
            .collect::<Vec<_>>()
    };
    let is_ref = trimmed.ends_with("ref:")
        || [">", "<", "-", "<>"].iter().any(|o| trimmed.ends_with(o))
        || trimmed.trim_start().to_ascii_lowercase().starts_with("ref");
    if trimmed.ends_with("delete:") || trimmed.ends_with("update:") {
        cands.extend(
            ACTIONS
                .iter()
                .map(|a| ((*a).to_owned(), Kind::Value, "action".to_owned())),
        );
    } else if is_ref
        && (word.contains('.')
            || !in_brackets
            || trimmed.ends_with(':')
            || trimmed.ends_with('>')
            || trimmed.ends_with('<')
            || trimmed.ends_with('-'))
    {
        cands.extend(tables());
        if in_brackets && !trimmed.ends_with(':') {
            cands.extend(
                REF_SETTINGS
                    .iter()
                    .map(|s| ((*s).to_owned(), Kind::Keyword, "setting".into())),
            );
        }
    } else if in_brackets {
        cands.extend(
            COLUMN_SETTINGS
                .iter()
                .map(|s| ((*s).to_owned(), Kind::Keyword, "setting".into())),
        );
        cands.push((
            "headercolor: #".into(),
            Kind::Keyword,
            "table setting".into(),
        ));
    } else if before.trim().is_empty() {
        cands.extend(
            STATEMENTS
                .iter()
                .map(|s| ((*s).to_owned(), Kind::Keyword, "statement".into())),
        );
        cands.extend(
            d.tables
                .iter()
                .map(|t| (t.name.clone(), Kind::Table, "table".into())),
        );
    } else {
        // After a column name: a type or an enum.
        cands.extend(
            TYPES
                .iter()
                .map(|t| ((*t).to_owned(), Kind::Keyword, "type".into())),
        );
        cands.extend(
            d.enums
                .iter()
                .map(|e| (e.name.clone(), Kind::Value, "enum".into())),
        );
    }
    let mut items: Vec<Item> = cands
        .into_iter()
        .filter_map(|(label, kind, detail)| {
            let score = if word.is_empty() {
                0
            } else {
                fuzzy(&word.to_lowercase(), &label)?
            };
            Some(Item {
                insert: label.clone(),
                label,
                detail,
                kind,
                start,
                score,
            })
        })
        .collect();
    items.sort_by(|a, b| b.score.cmp(&a.score).then(a.label.cmp(&b.label)));
    items.dedup_by(|a, b| a.label == b.label);
    items.truncate(crate::suggest::MAX_ITEMS);
    if items.is_empty() || (items.len() == 1 && items[0].label == word) {
        return None;
    }
    Some(Suggestions {
        value_target: None,
        hint: None,
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::Engine;

    fn d() -> Design {
        let src = "Table customers {\n  id integer [pk]\n}\nTable orders {\n  id integer [pk]\n  customer_id integer\n}\nenum mood {\n ok\n}\n";
        super::super::load(src, &Design::new("t", Engine::Postgres, "public"))
            .1
            .design
    }

    fn labels(text: &str) -> Vec<String> {
        suggest(text, text.len(), &d(), true)
            .map(|s| s.items.into_iter().map(|i| i.label).collect())
            .unwrap_or_default()
    }

    #[test]
    fn columns_after_ref_settings_after_bracket_actions_after_delete() {
        assert_eq!(labels("  customer_id int [ref: > cust")[0], "customers.id");
        assert!(labels("  x int [no").contains(&"not null".to_owned()));
        assert!(labels("Ref: a.b > c.d [delete: ").contains(&"cascade".to_owned()));
        assert!(labels("Ta").contains(&"Table".to_owned()));
        assert!(labels("  status mo").contains(&"mood".to_owned()));
    }
}
