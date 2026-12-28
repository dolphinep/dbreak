//! X4: ERD as code — DBML (the public dbdiagram / Holistics spec, grammar
//! from https://dbml.dbdiagram.io/docs/; our own parser). `lexer` (logos),
//! `parser` (recursive descent + recovery), `ast` (spans everywhere), `map`
//! (AST ⇄ design ids + source map), `print` (canonical + span-patching),
//! `complete` (code-pane suggestions), `mermaid` (export). Pure + tested.

pub mod ast;
pub mod complete;
pub mod lexer;
pub mod map;
pub mod mermaid;
pub mod parser;
pub mod print;

pub use ast::{Document, Problem};
pub use map::Mapped;

use crate::erd::design::Design;

/// Parse + map in one go: the syntax tree and the design it describes
/// (`prev` keeps ids, positions and the live origins).
pub fn load(text: &str, prev: &Design) -> (Document, Mapped) {
    let doc = parser::parse(text);
    let mapped = map::to_design(&doc, prev);
    (doc, mapped)
}

/// Syntax errors + name problems, in text order.
pub fn problems(doc: &Document, mapped: &Mapped) -> Vec<Problem> {
    let mut v: Vec<Problem> = doc.errors.iter().chain(&mapped.problems).cloned().collect();
    v.sort_by_key(|p| (p.span.start, p.span.end));
    v
}

/// 1-based line and column (in chars) of byte `at` (snapped down to a char
/// boundary: a stale span may point inside a char, S5b #49).
pub fn line_col(text: &str, at: usize) -> (usize, usize) {
    let at = text.floor_char_boundary(at);
    let before = &text[..at];
    let line = before.matches('\n').count() + 1;
    let col = before
        .rfind('\n')
        .map(|i| before[i + 1..].chars().count())
        .unwrap_or(before.chars().count())
        + 1;
    (line, col)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::erd::design::{Change, diff, tests::shop};
    use crate::erd::model::Cardinality;
    use crate::model::Engine;

    #[test]
    fn line_col_of_an_offset_inside_a_char_does_not_panic() {
        assert_eq!(line_col("ab\né", 4), (2, 1));
        assert_eq!(line_col("é", 99), (1, 2));
    }

    #[test]
    fn partial_injection_past_the_cap_is_reported_and_bounded() {
        use std::fmt::Write as _;
        let mut src = String::new();
        for p in 0..50 {
            src.push_str(&format!("TablePartial p{p} {{\n"));
            for c in 0..100 {
                writeln!(src, "  c{p}_{c} int").expect("write");
            }
            src.push_str("}\n");
        }
        src.push_str("Table t {\n  id int\n");
        for p in 0..50 {
            writeln!(src, "  ~p{p}").expect("write");
        }
        src.push_str("}\n");
        let (_, m) = load(&src, &blank());
        assert!(
            m.problems
                .iter()
                .any(|p| p.message.contains("TablePartials add more"))
        );
        let cols: usize = m.design.tables.iter().map(|t| t.columns.len()).sum();
        assert!(cols <= dbreak_core::limits::MAX_PARTIAL_COLUMNS);
    }

    const FIXTURES: &[(&str, &str)] = &[
        ("project", include_str!("fixtures/project.dbml")),
        ("columns", include_str!("fixtures/columns.dbml")),
        ("indexes", include_str!("fixtures/indexes.dbml")),
        ("refs", include_str!("fixtures/refs.dbml")),
        ("enums", include_str!("fixtures/enums.dbml")),
        ("partials", include_str!("fixtures/partials.dbml")),
        ("records", include_str!("fixtures/records.dbml")),
        ("enrichment", include_str!("fixtures/enrichment.dbml")),
    ];

    fn blank() -> Design {
        Design::new("fixture", Engine::Postgres, "public")
    }

    fn errors(doc: &Document, m: &Mapped) -> Vec<Problem> {
        problems(doc, m).into_iter().filter(|p| p.error).collect()
    }

    #[test]
    fn every_docs_fixture_parses_without_errors() {
        for (name, src) in FIXTURES {
            let (doc, m) = load(src, &blank());
            assert!(
                errors(&doc, &m).is_empty(),
                "{name}: {:#?}",
                errors(&doc, &m)
            );
            assert!(!m.design.tables.is_empty(), "{name}");
        }
    }

    #[test]
    fn every_fixture_round_trips_through_the_printer() {
        for (name, src) in FIXTURES {
            let (_, m1) = load(src, &blank());
            let text = print::print(&m1.design);
            let (doc2, m2) = load(&text, &m1.design);
            assert!(
                errors(&doc2, &m2).is_empty(),
                "{name}:\n{text}\n{:#?}",
                errors(&doc2, &m2)
            );
            assert_eq!(m2.design, m1.design, "{name}:\n{text}");
            // Printing is a fixed point.
            assert_eq!(print::print(&m2.design), text, "{name}");
        }
    }

    #[test]
    fn patching_an_unchanged_design_keeps_every_byte() {
        for (name, src) in FIXTURES {
            let (_, m) = load(src, &blank());
            assert_eq!(
                &print::patch(src, &m.map, &m.design, &m.design),
                src,
                "{name}"
            );
        }
    }

    #[test]
    fn fixture_details_map_to_the_design() {
        let get = |n: &str| {
            let src = FIXTURES.iter().find(|f| f.0 == n).unwrap().1;
            load(src, &blank()).1.design
        };
        let d = get("refs");
        let t = |d: &Design, n: &str| d.table_named(n).unwrap().clone();
        assert_eq!(
            t(&d, "user_infos").fks[0].cardinality,
            Cardinality::OneToOne
        );
        assert_eq!(t(&d, "merchant_periods").fks[0].columns.len(), 2);
        let p = t(&d, "products");
        assert_eq!(p.fks[0].on_delete, crate::erd::design::FkAction::Cascade);
        let j = t(&d, "posts_tags");
        assert!(j.nm && j.fks.len() == 2, "<> makes a junction");
        assert_eq!(t(&d, "reviews").fks[0].name, "reviews_user");
        assert_eq!(t(&d, "articles").schema, "blogging");
        let d = get("indexes");
        let b = t(&d, "bookings");
        assert_eq!(b.pk(), vec!["id", "country"]);
        assert!(b.indexes.iter().any(|i| i.name == "created_at_index"));
        let d = get("enums");
        assert_eq!(d.enums.len(), 3);
        assert_eq!(d.enums[2].values[0].name, "A+");
        let d = get("partials");
        let u = t(&d, "users");
        let cols: Vec<&str> = u.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            cols,
            [
                "id",
                "created_at",
                "updated_at",
                "email",
                "name",
                "delete_status",
                "deleted_at"
            ]
        );
        assert_eq!(u.color.as_deref(), Some("#ff0000"));
        let d = get("enrichment");
        assert_eq!(t(&d, "merchants").color.as_deref(), Some("#3498DB"));
        assert_eq!(
            t(&d, "merchants").comment.as_deref(),
            Some("Merchant accounts")
        );
        assert_eq!(t(&d, "wallets").checks.len(), 2);
        assert_eq!(d.groups[0].tables.len(), 2);
        assert_eq!(d.notes.len(), 2);
        assert!(
            d.notes[1]
                .text
                .starts_with("This is a multiple lines note\n")
        );
        assert_eq!(
            t(&d, "countries").columns[1].comment.as_deref(),
            Some("Official name,\nin English")
        );
    }

    #[test]
    fn canvas_edits_patch_only_what_changed() {
        let src = "// shop\nTable customers {\n  id integer [pk]\n  email text [not null] // login\n}\n\nTable orders {\n  id integer [pk]\n  // who ordered\n  customer_id integer [not null]\n  status text\n}\n\n// orders belong to customers\nRef: orders.customer_id > customers.id\n";
        let (_, m) = load(src, &Design::new("t", Engine::Postgres, "public"));
        let mut d = m.design.clone();
        let o = d.table_named("orders").unwrap().id;
        let f = d.table(o).unwrap().fks[0].id;
        d.set_cardinality(o, f, Cardinality::OneToOne).unwrap();
        let c = d.add_column(o).unwrap();
        d.table_mut(o).unwrap().col_mut(c).unwrap().name = "note".into();
        let out = print::patch(src, &m.map, &m.design, &d);
        assert!(
            out.contains("// orders belong to customers\nRef: orders.customer_id - customers.id\n"),
            "{out}"
        );
        assert!(
            out.contains("  // who ordered\n  customer_id integer [not null, unique]\n"),
            "{out}"
        );
        assert!(out.contains("  status text\n  note text\n}"), "{out}");
        assert!(out.starts_with(
            "// shop\nTable customers {\n  id integer [pk]\n  email text [not null] // login\n}\n"
        ));
        let (doc, back) = load(&out, &d);
        assert!(errors(&doc, &back).is_empty());
        assert_eq!(back.design, d);
    }

    /// Tables written on one line cannot be patched by line: every edit
    /// still gives text that reads back as the same design.
    #[test]
    fn one_line_tables_are_rewritten_whole() {
        let src = "Table a {}\nTable b { id integer [pk] }\nTable c { id integer [pk]\n a_id integer [ref: > b.id] }\n";
        let (_, m) = load(src, &Design::new("t", Engine::Postgres, "public"));
        assert_eq!(m.design.tables.len(), 3);
        type Edit = fn(&mut Design);
        let edits: [Edit; 5] = [
            |d| {
                let t = d.tables[0].id;
                d.add_column(t).unwrap();
            },
            |d| {
                let t = d.tables[1].id;
                let c = d.add_column(t).unwrap();
                d.table_mut(t).unwrap().col_mut(c).unwrap().name = "note".into();
            },
            |d| {
                let (t, c) = (d.tables[2].id, d.tables[2].columns[0].id);
                d.remove_column(t, c);
            },
            |d| d.tables[1].comment = Some("two".into()),
            |d| {
                let t = d.tables[2].id;
                d.remove_table(t);
            },
        ];
        for (i, edit) in edits.iter().enumerate() {
            let mut d = m.design.clone();
            edit(&mut d);
            let out = print::patch(src, &m.map, &m.design, &d);
            let (doc, back) = load(&out, &d);
            assert!(errors(&doc, &back).is_empty(), "{i}: {out}");
            assert_eq!(back.design, d, "{i}: {out}");
        }
        // Two removals on one line: both go, nothing else does.
        let src = "Table a { id integer } Table b { id integer } Table c { id integer }\n";
        let (_, m) = load(src, &Design::new("t", Engine::Postgres, "public"));
        let mut d = m.design.clone();
        for i in [2, 0] {
            let t = d.tables[i].id;
            d.remove_table(t);
        }
        let out = print::patch(src, &m.map, &m.design, &d);
        assert_eq!(out.trim(), "Table b { id integer }");
    }

    #[test]
    fn uneven_reference_sides_are_a_problem_either_way_round() {
        for r in ["a.(x, y) > b.z", "b.z < a.(x, y)"] {
            let src = format!(
                "Table a {{\n  x integer\n  y integer\n}}\nTable b {{\n  z integer\n}}\nRef: {r}\n"
            );
            let (doc, m) = load(&src, &Design::new("t", Engine::Postgres, "public"));
            let e = errors(&doc, &m);
            assert_eq!(e.len(), 1, "{r}");
            assert_eq!(&src[e[0].span.clone()], r);
        }
    }

    #[test]
    fn new_and_removed_objects_are_appended_and_cut() {
        let src = "Table a {\n  id integer [pk]\n}\n\nTable b {\n  id integer [pk]\n  a_id integer [ref: > a.id]\n}\n";
        let (_, m) = load(src, &Design::new("t", Engine::Postgres, "public"));
        let mut d = m.design.clone();
        let b = d.tables[1].id;
        let f = d.tables[1].fks[0].id;
        d.remove_fk(b, f);
        let c = d.add_table([0.0, 0.0]);
        d.table_mut(c).unwrap().name = "c".into();
        let cid = d.table(c).unwrap().columns[0].id;
        let bid = d.table(b).unwrap().columns[0].id;
        d.add_fk((b, bid), (c, cid)).unwrap();
        let out = print::patch(src, &m.map, &m.design, &d);
        assert!(out.contains("  a_id integer\n"), "{out}");
        assert!(out.contains("Table c {\n  id serial [pk]\n}"), "{out}");
        assert!(out.ends_with("Ref: b.id - c.id\n"), "{out}");
        let (_, back) = load(&out, &d);
        assert_eq!(back.design, d, "{out}");
        // Removing a table cuts its statement and nothing else.
        let mut e = back.design.clone();
        let a = e.tables[0].id;
        e.remove_table(a);
        let out2 = print::patch(&out, &back.map, &back.design, &e);
        assert!(
            out2.starts_with("\nTable b {") || out2.starts_with("Table b {"),
            "{out2}"
        );
    }

    #[test]
    fn shop_to_dbml_and_back_has_no_changes() {
        let live = Design::from_schema("shop", Engine::Postgres, "shop", &shop());
        let text = print::print(&live);
        let (doc, mut m) = load(&text, &Design::new("shop", Engine::Postgres, "shop"));
        assert!(errors(&doc, &m).is_empty(), "{text}");
        m.design.own_all(&live);
        let ch = diff(&live, &m.design);
        assert!(ch.is_empty(), "{text}\n{ch:#?}");
    }

    #[test]
    fn hostile_catalog_text_round_trips_through_dbml() {
        let mut live = Design::from_schema("shop", Engine::Postgres, "shop", &shop());
        let n_tables = live.tables.len();
        let t = &mut live.tables[0];
        t.comment = Some("note\n'''\n}\nTable evil {\n  id int\n}\nNote: '''x".into());
        t.columns[0].comment = Some("a \\''' b\nback\\slash `tick`".into());
        t.columns[1].default = Some("(`a` + 1)`]\n}\nTable evil2 {\n id int\n//".into());
        t.checks.push(crate::erd::design::DCheck {
            name: Some("c\nTable evil3 {}".into()),
            expr: "`x` > 0`\n}\nTable evil4 {\n id int\n}\n//".into(),
        });
        let text = print::print(&live);
        let (doc, m) = load(&text, &Design::new("shop", Engine::Postgres, "shop"));
        assert!(
            errors(&doc, &m).is_empty(),
            "{text}\n{:#?}",
            errors(&doc, &m)
        );
        assert_eq!(m.design.tables.len(), n_tables, "{text}");
        let (a, b) = (&live.tables[0], &m.design.tables[0]);
        assert_eq!(b.comment, a.comment);
        assert_eq!(b.columns[0].comment, a.columns[0].comment);
        assert_eq!(b.columns[1].default, a.columns[1].default);
        assert_eq!(b.checks, a.checks);
    }

    #[test]
    fn renaming_a_table_in_the_code_is_a_rename() {
        let live = Design::from_schema("shop", Engine::Postgres, "shop", &shop());
        let text = print::print(&live);
        let (_, m1) = load(&text, &live);
        assert!(diff(&live, &m1.design).is_empty());
        let renamed = text
            .replace("Table orders {", "Table purchases {")
            .replace(" orders.", " purchases.");
        let (_, m2) = load(&renamed, &m1.design);
        let ch = diff(&live, &m2.design);
        assert_eq!(
            ch.iter().map(Change::label).collect::<Vec<_>>(),
            vec!["rename orders → purchases"],
            "{renamed}"
        );
        // A column renamed in the code is a RENAME COLUMN.
        let col = renamed.replace("  status text", "  state text");
        let (_, m3) = load(&col, &m2.design);
        let ch = diff(&live, &m3.design);
        assert!(ch.iter().any(|c| matches!(c, Change::RenameColumn { from, to, .. } if from == "status" && to == "state")), "{ch:#?}");
        assert!(!ch.iter().any(|c| matches!(c, Change::DropColumn { .. })));
    }

    #[test]
    fn an_invalid_line_is_one_error_and_the_rest_still_loads() {
        let src = "Table customers {\n  id integer [pk]\n}\n\nTable orders {\n  id integer [pk]\n  customer_id integer [ref: > custmers.id]\n  total numeric(10,2) [default 0\n  status text\n}\n";
        let (doc, m) = load(src, &blank());
        let errs = errors(&doc, &m);
        assert_eq!(errs.len(), 2, "{errs:#?}");
        let unknown = errs
            .iter()
            .find(|e| e.message.contains("unknown table"))
            .unwrap();
        assert_eq!(&src[unknown.span.clone()], "custmers");
        assert!(unknown.message.contains("did you mean `customers`"));
        let bad = errs
            .iter()
            .find(|e| !e.message.contains("unknown"))
            .unwrap();
        assert_eq!(line_col(src, bad.span.start).0, 8, "{bad:?}");
        let o = m.design.table_named("orders").unwrap();
        let cols: Vec<&str> = o.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(cols, ["id", "customer_id", "status"]);
    }

    /// Timings for the devlog: `cargo test --release dbml_500 -- --ignored --nocapture`.
    #[test]
    #[ignore = "timing run"]
    fn dbml_500_tables_parse_and_print_timing() {
        let mut d = Design::new("big", Engine::Postgres, "public");
        let mut prev = None;
        for k in 0..500 {
            let t = d.add_table([0.0, 0.0]);
            d.table_mut(t).unwrap().name = format!("t{k}");
            for _ in 0..6 {
                d.add_column(t);
            }
            if let Some(p) = prev {
                let _ = d.add_relation(t, p);
            }
            prev = Some(t);
        }
        let t0 = std::time::Instant::now();
        let text = print::print(&d);
        let t_print = t0.elapsed();
        let t0 = std::time::Instant::now();
        let (doc, m) = load(&text, &d);
        let t_load = t0.elapsed();
        assert!(doc.errors.is_empty());
        let mut e = m.design.clone();
        let id = e.tables[250].id;
        e.add_column(id);
        let t0 = std::time::Instant::now();
        let out = print::patch(&text, &m.map, &m.design, &e);
        let t_patch = t0.elapsed();
        assert!(out.len() > text.len());
        eprintln!(
            "500 tables, {} KB: print {t_print:?}, parse+map {t_load:?}, patch {t_patch:?}",
            text.len() / 1024
        );
        assert!(t_load.as_millis() < 200);
    }

    #[test]
    fn source_map_finds_the_table_and_ref_under_the_caret() {
        let src = "Table a {\n  id integer [pk]\n}\nTable b {\n  id integer [pk]\n  a_id integer [ref: > a.id]\n}\nRef: a.id - b.id\n";
        let (_, m) = load(src, &blank());
        let a = m.design.tables[0].id;
        let b = m.design.tables[1].id;
        assert_eq!(m.map.table_at(src.find("id integer").unwrap()), Some(a));
        assert_eq!(m.map.table_at(src.find("a_id").unwrap()), Some(b));
        let inline = m.map.fk_at(src.find("ref: >").unwrap() + 3).unwrap();
        assert_eq!(inline.0, b);
        let stand = m.map.fk_at(src.find("Ref:").unwrap()).unwrap();
        assert_eq!(stand.0, a, "a.id - b.id: a is the child");
        assert_eq!(m.map.table(b).unwrap().columns.len(), 2);
        assert_eq!(m.map.table_at(src.len()), None);
    }

    #[test]
    fn line_and_column_of_a_byte() {
        assert_eq!(line_col("ab\ncd", 4), (2, 2));
        assert_eq!(line_col("ab", 0), (1, 1));
    }

    /// W8: a rename next to an inline `ref: <> …` keeps the file readable
    /// and the relation in it.
    #[test]
    fn renaming_beside_an_inline_many_to_many_keeps_it() {
        let src = "Table books {\n  id int [pk]\n  title text [ref: <> tags.id, note: 'x']\n}\n\nTable tags {\n  id text [pk]\n}\n";
        let base = Design::new("x", Engine::Postgres, "public");
        for edit in [
            |d: &mut Design| d.tables[1].name = "labels".into(),
            |d: &mut Design| d.tables[0].name = "novels".into(),
            |d: &mut Design| d.tables[0].columns[1].name = "name".into(),
        ] {
            let (doc, m) = load(src, &base);
            assert!(errors(&doc, &m).is_empty());
            let mut new = m.design.clone();
            edit(&mut new);
            let out = print::patch(src, &m.map, &m.design, &new);
            let (doc, back) = load(&out, &new);
            assert!(errors(&doc, &back).is_empty(), "{out}\n{:?}", doc.errors);
            assert_eq!(
                back.design.tables.iter().filter(|t| t.nm).count(),
                1,
                "{out}"
            );
            assert_eq!(out.matches("<>").count(), 1, "{out}");
        }
        // Nothing changed: not a byte moves.
        let (_, m) = load(src, &base);
        assert_eq!(print::patch(src, &m.map, &m.design, &m.design), src);
    }
}
