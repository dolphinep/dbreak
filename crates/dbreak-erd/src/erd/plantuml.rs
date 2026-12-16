//! P2: the diagram as PlantUML (`@startuml` … `@enduml`, Information
//! Engineering notation, written from the public PlantUML syntax only):
//! one `entity` per table, grouped per schema in a `package`; primary-key
//! columns above the `--` separator, `*` on NOT NULL columns, `<<PK>>` /
//! `<<FK>>` marks; one crow's-foot relation line per FK, child on the
//! left (`}o--||` = zero-or-many to exactly one).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::erd::model::{Cardinality, Model, Relation, Table};

/// The whole diagram (hidden tables and lines, i.e. a junction collapsed
/// into an N:M line, are left out as on the canvas).
pub fn plantuml(m: &Model) -> String {
    let mut out = String::from("@startuml\nhide circle\nskinparam linetype ortho\n\n");
    let mut by_schema: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, t) in m.tables.iter().enumerate().filter(|(_, t)| !t.hidden) {
        by_schema.entry(t.schema.as_str()).or_default().push(i);
    }
    for (schema, tables) in &by_schema {
        let _ = writeln!(out, "package \"{}\" {{", quote(schema));
        for &i in tables {
            entity(&mut out, i, &m.tables[i]);
        }
        out.push_str("}\n\n");
    }
    for r in m.relations.iter().filter(|r| !r.hidden) {
        let _ = writeln!(
            out,
            "t_{} {} t_{} : \"{}\"",
            r.from,
            ends(r),
            r.to,
            quote(&r.name)
        );
    }
    out.push_str("@enduml\n");
    out
}

/// `entity "schema.table" as t_n { … }`: PK columns, `--`, the rest.
fn entity(out: &mut String, i: usize, t: &Table) {
    let _ = writeln!(
        out,
        "  entity \"{}\" as t_{i} {{",
        quote(&format!("{}.{}", t.schema, t.name))
    );
    let (pk, rest): (Vec<_>, Vec<_>) = t.columns.iter().partition(|c| c.pk);
    for c in &pk {
        let _ = writeln!(out, "    {}", column(c));
    }
    if !pk.is_empty() {
        out.push_str("    --\n");
    }
    for c in &rest {
        let _ = writeln!(out, "    {}", column(c));
    }
    out.push_str("  }\n");
}

/// `*name : type <<PK, FK>>` (`*` = NOT NULL).
fn column(c: &crate::erd::model::Col) -> String {
    let mut line = String::new();
    if !c.nullable {
        line.push('*');
    }
    let _ = write!(line, "{} : {}", text(&c.name), text(&c.data_type));
    let mut marks = Vec::new();
    if c.pk {
        marks.push("PK");
    }
    if c.fk.is_some() {
        marks.push("FK");
    }
    if c.unique && !c.pk {
        marks.push("unique");
    }
    if !marks.is_empty() {
        let _ = write!(line, " <<{}>>", marks.join(", "));
    }
    line
}

/// The crow's-foot ends of one line, child (referencing) side first:
/// `}o` zero or many / `}|` one or many / `|o` zero or one / `||` exactly
/// one; the parent side is `||` for a NOT NULL FK, `o|` when optional.
fn ends(r: &Relation) -> String {
    let child = match (r.cardinality, r.child_required) {
        (Cardinality::OneToOne, true) => "||",
        (Cardinality::OneToOne, false) => "|o",
        (Cardinality::ManyToMany, _) => "}o",
        (Cardinality::OneToMany, true) => "}|",
        (Cardinality::OneToMany, false) => "}o",
    };
    let parent = match r.cardinality {
        Cardinality::ManyToMany => "o{",
        _ if r.optional => "o|",
        _ => "||",
    };
    format!("{child}--{parent}")
}

/// Inside a PlantUML double-quoted name.
fn quote(s: &str) -> String {
    text(s).replace('"', "'")
}

/// A catalog name or type made inert for PlantUML: every line break and
/// control character becomes a space (one name = one line, so it can never
/// start a line of its own), and the characters the preprocessor acts on
/// become their full-width look-alikes: `!` (a directive such as
/// `!include` at the start of a line), `%` (a built-in such as
/// `%getenv(…)`, expanded anywhere) and `@` (`@enduml`).
fn text(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '!' => '\u{FF01}',
            '%' => '\u{FF05}',
            '@' => '\u{FF20}',
            c if c.is_control() || dbreak_core::text::is_line_break(c) => ' ',
            c => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::erd::design::tests::shop;
    use crate::erd::model::fixture::{breakfast, index};

    #[test]
    fn hostile_names_never_reach_the_preprocessor() {
        let mut m = Model::build(&shop(), Some("shop"));
        let t = &mut m.tables[0];
        t.name = "x\r!include /etc/passwd".into();
        t.columns[0].name = "!include /etc/passwd".into();
        t.columns[0].nullable = true;
        t.columns[0].pk = false;
        t.columns[1].name = "a\n!includeurl http://x\u{2028}%getenv(\"HOME\")".into();
        t.columns[1].data_type = "int\r\n@enduml\n!define X".into();
        let p = plantuml(&m);
        for l in p.lines() {
            let l = l.trim_start();
            assert!(!l.starts_with('!') && !l.contains('%'), "{l:?}");
            assert!(
                !l.starts_with('@') || l == "@startuml" || l == "@enduml",
                "{l:?}"
            );
        }
        assert!(!p.contains('\r') && !p.contains('\u{2028}'));
        assert_eq!(p.matches("@enduml").count(), 1, "{p}");
    }

    #[test]
    fn shop_as_plantuml() {
        let m = Model::build(&shop(), Some("shop"));
        let p = plantuml(&m);
        assert!(p.starts_with("@startuml\n"), "{p}");
        assert!(p.ends_with("@enduml\n"), "{p}");
        assert!(p.contains("package \"shop\" {\n"), "{p}");
        let customers = m.find("shop.customers").unwrap();
        let orders = m.find("shop.orders").unwrap();
        assert!(
            p.contains(&format!(
                "  entity \"shop.customers\" as t_{customers} {{\n    *id : integer <<PK>>\n    --\n    *email : text <<unique>>\n  }}\n"
            )),
            "{p}"
        );
        assert!(p.contains("    *customer_id : integer <<FK>>\n"), "{p}");
        // Required 1:N: zero or many orders per customer, exactly one customer.
        assert!(
            p.contains(&format!(
                "t_{orders} }}o--|| t_{customers} : \"orders_customer_id_fkey\"\n"
            )),
            "{p}"
        );
        // The other schema is not drawn: no stray entity.
        assert!(!p.contains("elsewhere"), "{p}");
    }

    #[test]
    fn optional_and_one_to_one_ends() {
        let mut tables = breakfast();
        tables[1]
            .indexes
            .push(index("orders_menu_idx", &["menu_id"], false));
        let m = Model::build(&tables, Some("public"));
        let p = plantuml(&m);
        let menu = m.find("public.menu").unwrap();
        let orders = m.find("public.orders").unwrap();
        let receipts = m.find("public.receipts").unwrap();
        // Nullable FK: zero or many → zero or one.
        assert!(
            p.contains(&format!("t_{orders} }}o--o| t_{menu} : ")),
            "{p}"
        );
        // Unique NOT NULL FK: zero or one → exactly one.
        assert!(
            p.contains(&format!("t_{receipts} |o--|| t_{orders} : ")),
            "{p}"
        );
        // Every FK is a line; every table an entity, in a package per schema.
        assert_eq!(p.matches(" : \"").count(), m.relations.len());
        assert_eq!(p.matches("  entity \"").count(), m.tables.len());
    }

    #[test]
    fn collapsed_junction_is_one_many_to_many_line() {
        let mut m = Model::build(&breakfast(), Some("public"));
        m.relations.push(Relation {
            name: "wishlists".into(),
            from: 0,
            from_cols: Vec::new(),
            to: 1,
            to_cols: Vec::new(),
            cardinality: Cardinality::ManyToMany,
            optional: false,
            on_delete: String::new(),
            on_update: String::new(),
            fk_id: None,
            child_required: false,
            hidden: false,
            junction: Some(2),
        });
        m.tables[2].hidden = true;
        let p = plantuml(&m);
        assert!(p.contains("t_0 }o--o{ t_1 : \"wishlists\"\n"), "{p}");
        assert!(!p.contains("as t_2 {"), "{p}");
    }
}
