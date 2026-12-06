//! X4: the design as a Mermaid `erDiagram` (Copy / Save from the ERD
//! toolbar): entities with typed attributes (PK / FK / UK marks, comments)
//! and one relationship line per FK with crow's-foot cardinality.

use std::fmt::Write as _;

use crate::erd::design::Design;

/// Mermaid names allow letters, digits, `_` and `-`.
fn name(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

pub fn mermaid(d: &Design) -> String {
    let mut out = String::from("erDiagram\n");
    let tname = |t: &crate::erd::design::DTable| {
        if t.schema == d.schema {
            name(&t.name)
        } else {
            name(&format!("{}_{}", t.schema, t.name))
        }
    };
    for t in &d.tables {
        let _ = writeln!(out, "    {} {{", tname(t));
        for c in &t.columns {
            let mut keys = Vec::new();
            if c.pk {
                keys.push("PK");
            }
            if t.fks.iter().any(|f| f.columns.contains(&c.id)) {
                keys.push("FK");
            }
            if c.unique {
                keys.push("UK");
            }
            let ty = name(
                &c.type_sql(d.engine)
                    .replace(' ', "_")
                    .replace(['(', ')', ','], "_"),
            );
            let mut line = format!(
                "        {} {}",
                if ty.is_empty() { "text".into() } else { ty },
                name(&c.name)
            );
            if !keys.is_empty() {
                let _ = write!(line, " {}", keys.join(", "));
            }
            if let Some(n) = &c.comment {
                let _ = write!(line, " \"{}\"", n.replace('"', "'").replace('\n', " "));
            }
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "    }}");
    }
    for t in &d.tables {
        for f in &t.fks {
            let Some(p) = d.table(f.ref_table) else {
                continue;
            };
            let one = Design::fk_unique(t, f);
            let required = f.parent_required;
            // parent end ||/|o, child end |{ / o{ / || / o|
            let parent_end = if required { "||" } else { "|o" };
            let child_end = match (one, f.child_required) {
                (true, true) => "||",
                (true, false) => "o|",
                (false, true) => "|{",
                (false, false) => "o{",
            };
            let _ = writeln!(
                out,
                "    {} {parent_end}--{child_end} {} : \"{}\"",
                tname(p),
                tname(t),
                f.name.replace('"', "'")
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::Engine;
    use crate::erd::design::tests::shop;

    #[test]
    fn shop_as_mermaid() {
        let d = Design::from_schema("shop", Engine::Postgres, "shop", &shop());
        let m = mermaid(&d);
        assert!(
            m.starts_with(
                "erDiagram\n    customers {\n        integer id PK\n        text email UK\n    }"
            ),
            "{m}"
        );
        assert!(m.contains("        integer customer_id FK\n"), "{m}");
        assert!(
            m.contains("    customers ||--o{ orders : \"orders_customer_id_fkey\"\n"),
            "{m}"
        );
    }
}
