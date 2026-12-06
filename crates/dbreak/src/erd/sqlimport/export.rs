//! X5: a new migration from a design. The up script is the Pending DDL of
//! the design against the folder's HEAD; the down script is the reverse
//! diff (HEAD as the target, its names mapped through the stable ids), with
//! `-- TODO` where it cannot be derived. File names follow the tool's
//! layout so the folder still reads in order.

use chrono::NaiveDateTime;

use super::layouts::{Migration, Tool};
use crate::driver::{self, Engine};
use crate::erd::ddl_gen::{self, Statement};
use crate::erd::design::{self, DTable, Design};

/// A migration ready to write: paths relative to the folder root.
#[derive(Debug, Clone, PartialEq)]
pub struct NewMigration {
    pub version: String,
    pub files: Vec<(String, String)>,
    /// Runnable statements in the up script (0 = nothing to export).
    pub statements: usize,
    /// Why parts of the down are `-- TODO`.
    pub todos: Vec<String>,
}

/// Up and down scripts of `doc` against `head` for `engine`.
pub fn up_down(head: &Design, doc: &Design, engine: Engine) -> (Vec<Statement>, Vec<Statement>) {
    let d = driver::dialect(engine);
    let up = ddl_gen::ddl_for(&design::diff(head, doc), d);
    let down = ddl_gen::ddl_for(&design::diff(&applied(doc), &reverse_target(head, doc)), d);
    (up, down)
}

/// `doc` as it will be after the up runs: its names are the live ones.
fn applied(doc: &Design) -> Design {
    let mut d = doc.clone();
    d.mark_applied();
    d
}

/// `head` as a design to reach from `doc`: tables / columns that `doc`
/// still has (same id) point at `doc`'s names; tables only `doc` has are
/// dropped.
fn reverse_target(head: &Design, doc: &Design) -> Design {
    let mut t = head.clone();
    for tb in &mut t.tables {
        let now = doc.tables.iter().find(|x| x.id == tb.id);
        tb.origin = now.map(DTable::qualified);
        for c in &mut tb.columns {
            c.origin = now
                .and_then(|x| x.columns.iter().find(|y| y.id == c.id))
                .map(|y| y.name.clone());
        }
    }
    t.tracked = doc.tables.iter().map(DTable::qualified).collect();
    t
}

/// `Add Coupons!` → `add_coupons`.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('_') && !out.is_empty() {
            out.push('_');
        }
    }
    let out = out.trim_end_matches('_').to_owned();
    if out.is_empty() { "change".into() } else { out }
}

/// The version after `existing`: the next number (zero-padded like the
/// last one) for sequential tools, a timestamp for the others.
pub fn next_version(tool: Tool, existing: &[Migration], now: NaiveDateTime) -> String {
    let stamp = now.format("%Y%m%d%H%M%S").to_string();
    let last = existing.iter().rev().find(|m| !m.version.is_empty());
    match tool {
        Tool::Diesel => now.format("%Y-%m-%d-%H%M%S").to_string(),
        Tool::Prisma | Tool::Sqlx => stamp,
        Tool::Liquibase => {
            let n = existing
                .iter()
                .filter_map(|m| m.version.parse::<u64>().ok())
                .max()
                .unwrap_or(0);
            (n + 1).to_string()
        }
        Tool::Flyway => {
            // `1.2` → `1.3`, `3` → `4`.
            let v = last
                .map(|m| m.version.replace('_', "."))
                .unwrap_or_default();
            match v.rsplit_once('.') {
                Some((head, tail)) => match tail.parse::<u64>() {
                    Ok(n) => format!("{head}.{}", n + 1),
                    Err(_) => stamp,
                },
                None => v.parse::<u64>().map_or("1".into(), |n| (n + 1).to_string()),
            }
        }
        Tool::GolangMigrate | Tool::Dbmate | Tool::Plain => match last {
            // Timestamps stay timestamps.
            Some(m) if m.version.len() >= 14 => stamp,
            Some(m) => match m.version.parse::<u64>() {
                Ok(n) => format!("{:0w$}", n + 1, w = m.version.len()),
                Err(_) => stamp,
            },
            None if tool == Tool::Dbmate => stamp,
            None => "000001".into(),
        },
    }
}

/// The files of one migration in `tool`'s layout.
pub fn layout_files(
    tool: Tool,
    version: &str,
    slug: &str,
    up: &str,
    down: &str,
) -> Vec<(String, String)> {
    match tool {
        Tool::GolangMigrate | Tool::Sqlx => vec![
            (format!("{version}_{slug}.up.sql"), up.to_owned()),
            (format!("{version}_{slug}.down.sql"), down.to_owned()),
        ],
        Tool::Plain => vec![(format!("{version}_{slug}.sql"), up.to_owned())],
        Tool::Flyway => vec![
            (format!("V{version}__{slug}.sql"), up.to_owned()),
            (format!("U{version}__{slug}.sql"), down.to_owned()),
        ],
        Tool::Diesel => vec![
            (format!("{version}_{slug}/up.sql"), up.to_owned()),
            (format!("{version}_{slug}/down.sql"), down.to_owned()),
        ],
        Tool::Prisma => vec![(format!("{version}_{slug}/migration.sql"), up.to_owned())],
        Tool::Dbmate => vec![(
            format!("{version}_{slug}.sql"),
            format!("-- migrate:up\n{up}\n-- migrate:down\n{down}"),
        )],
        Tool::Liquibase => {
            let rollback: String = down
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| {
                    if l.trim_start().starts_with("--") {
                        format!("{l}\n")
                    } else {
                        format!("--rollback {l}\n")
                    }
                })
                .collect();
            vec![(
                format!("{version}_{slug}.sql"),
                format!(
                    "-- liquibase formatted sql\n\n--changeset dbreak:{version}\n--comment: {slug}\n{up}{rollback}"
                ),
            )]
        }
    }
}

/// The whole export: version, files, statement count, TODO reasons.
pub fn plan(
    tool: Tool,
    existing: &[Migration],
    head: &Design,
    doc: &Design,
    engine: Engine,
    name: &str,
    now: NaiveDateTime,
) -> NewMigration {
    let (up, down) = up_down(head, doc, engine);
    let statements = up.iter().filter(|s| s.runnable).count();
    let mut todos = Vec::new();
    let mut down_text = String::new();
    for s in &down {
        if s.runnable {
            down_text.push_str(&s.sql);
            down_text.push_str(";\n\n");
        } else {
            let first = s
                .sql
                .lines()
                .next()
                .unwrap_or("")
                .trim_start_matches('-')
                .trim();
            todos.push(first.to_owned());
            for l in s.sql.lines() {
                down_text.push_str("-- TODO: ");
                down_text.push_str(l.trim_start_matches('-').trim());
                down_text.push('\n');
            }
            down_text.push('\n');
        }
    }
    if down.is_empty() && statements > 0 {
        down_text = "-- TODO: nothing to revert was derived\n".into();
        todos.push("nothing to revert was derived".into());
    }
    let up_text = ddl_gen::script(&up);
    let version = next_version(tool, existing, now);
    let files = layout_files(tool, &version, &slug(name), &up_text, down_text.trim_end());
    NewMigration {
        version,
        files: files
            .into_iter()
            .map(|(p, t)| (p, if t.ends_with('\n') { t } else { t + "\n" }))
            .collect(),
        statements,
        todos,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::erd::design::PType;
    use crate::erd::sqlimport::layouts::{self, SourceFile};
    use crate::erd::sqlimport::timeline;

    fn demo_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo/migrations/golang-migrate")
    }

    fn now() -> NaiveDateTime {
        chrono::NaiveDate::from_ymd_opt(2026, 12, 6)
            .and_then(|d| d.and_hms_opt(9, 30, 5))
            .expect("date")
    }

    fn head_of(files: &[SourceFile]) -> (layouts::Folder, timeline::Timeline) {
        let f = layouts::load(files, None).expect("folder");
        let t = timeline::build(
            "shop",
            Engine::Postgres,
            "public",
            f.tool,
            &f.migrations,
            &BTreeSet::new(),
        );
        (f, t)
    }

    /// Add a table and a column, drop a column, rename a column.
    fn edit(doc: &mut Design) {
        let orders = doc
            .tables
            .iter()
            .find(|t| t.name == "orders")
            .map(|t| t.id)
            .expect("orders");
        let cid = doc.add_column(orders).expect("column");
        if let Some(c) = doc.table_mut(orders).and_then(|t| t.col_mut(cid)) {
            c.name = "coupon_code".into();
            c.ty = PType::Varchar(40);
        }
        let note = doc
            .table(orders)
            .and_then(|t| t.columns.iter().find(|c| c.name == "note"))
            .map(|c| c.id)
            .expect("note");
        doc.remove_column(orders, note);
        let customers = doc
            .tables
            .iter()
            .find(|t| t.name == "customers")
            .map(|t| t.id)
            .expect("customers");
        if let Some(c) = doc
            .table_mut(customers)
            .and_then(|t| t.columns.iter_mut().find(|c| c.name == "phone"))
        {
            c.name = "mobile".into();
        }
        let t = doc.add_table([0.0, 0.0]);
        if let Some(t) = doc.table_mut(t) {
            t.name = "coupons".into();
        }
        doc.sync_fks();
    }

    #[test]
    fn export_then_reimport_gives_the_edited_design() {
        let dir = std::env::temp_dir().join(format!("dbreak-x5-export-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).expect("temp dir");
        for e in std::fs::read_dir(demo_dir()).expect("demo folder") {
            let p = e.expect("entry").path();
            std::fs::copy(&p, dir.join(p.file_name().expect("name"))).expect("copy");
        }
        let files = layouts::read_folder(&dir).expect("read");
        let (folder, t) = head_of(&files);
        let mut doc = t.head().clone();
        edit(&mut doc);
        let m = plan(
            folder.tool,
            &folder.migrations,
            t.head(),
            &doc,
            Engine::Postgres,
            "Add coupons",
            now(),
        );
        assert_eq!(m.version, "000007");
        assert!(m.statements >= 4, "{m:?}");
        assert_eq!(
            m.files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(),
            ["000007_add_coupons.up.sql", "000007_add_coupons.down.sql"]
        );
        for (p, text) in &m.files {
            std::fs::write(dir.join(p), text).expect("write");
        }
        // Re-import the whole folder: HEAD equals the edited design.
        let files = layouts::read_folder(&dir).expect("read again");
        let (_, t2) = head_of(&files);
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(t2.steps.len(), 7);
        let last = t2.steps.last().expect("step 7");
        assert_eq!(last.report.errors(), 0, "{:?}", last.report.warnings);
        let left = design::diff(t2.head(), &doc);
        assert!(left.is_empty(), "{left:?}");
        // And the generated down reverts it.
        assert_eq!(last.down_check, Some(Vec::new()), "{:?}", last.down_check);
    }

    #[test]
    fn nothing_changed_exports_no_statements() {
        let files = layouts::read_folder(&demo_dir()).expect("read");
        let (folder, t) = head_of(&files);
        let m = plan(
            folder.tool,
            &folder.migrations,
            t.head(),
            t.head(),
            Engine::Postgres,
            "noop",
            now(),
        );
        assert_eq!(m.statements, 0);
        assert!(m.todos.is_empty());
    }

    #[test]
    fn versions_and_layouts_follow_the_tool() {
        let mig = |v: &str| Migration {
            version: v.into(),
            key: vec![],
            name: String::new(),
            file: String::new(),
            up: String::new(),
            down: None,
            down_file: None,
            date: None,
        };
        assert_eq!(
            next_version(Tool::GolangMigrate, &[mig("0042")], now()),
            "0043"
        );
        assert_eq!(next_version(Tool::GolangMigrate, &[], now()), "000001");
        assert_eq!(next_version(Tool::Flyway, &[mig("1.2")], now()), "1.3");
        assert_eq!(next_version(Tool::Flyway, &[mig("7")], now()), "8");
        assert_eq!(
            next_version(Tool::Sqlx, &[mig("20250101000000")], now()),
            "20261206093005"
        );
        assert_eq!(next_version(Tool::Diesel, &[], now()), "2026-12-06-093005");
        assert_eq!(
            next_version(Tool::Dbmate, &[mig("20250101000000")], now()),
            "20261206093005"
        );
        assert_eq!(next_version(Tool::Liquibase, &[mig("3")], now()), "4");
        assert_eq!(slug("  Add Coupons! v2 "), "add_coupons_v2");
        assert_eq!(slug("ไทย"), "change");
        // Every layout reads back as the same tool with one migration.
        for tool in Tool::ALL {
            let v = next_version(tool, &[], now());
            let files: Vec<SourceFile> = layout_files(
                tool,
                &v,
                "add_x",
                "create table x (id int);\n",
                "drop table x;",
            )
            .iter()
            .map(|(p, t)| SourceFile::new(p, t))
            .collect();
            let mut all = files.clone();
            if tool == Tool::Prisma {
                all.push(SourceFile::new(
                    "migration_lock.toml",
                    "provider = \"postgresql\"\n",
                ));
            }
            let f = layouts::load(&all, Some(tool)).expect("load");
            assert_eq!(f.migrations.len(), 1, "{tool:?}");
            assert!(f.migrations[0].up.contains("create table x"), "{tool:?}");
            if tool.has_down() {
                assert!(
                    f.migrations[0]
                        .down
                        .as_deref()
                        .is_some_and(|d| d.contains("drop table x")),
                    "{tool:?}"
                );
            }
        }
    }
}
