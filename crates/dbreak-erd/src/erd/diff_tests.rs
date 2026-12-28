//! What a change must not do to the rest of the database: nothing the
//! design never read is dropped, and one edit gives DDL for that edit only.

use super::ddl_gen::ddl_for;
use super::design::{Change, DColumn, DIndex, DTable, Design, PType, TableRef, diff};
use crate::dialect::dialect;
use crate::model::{ColumnInfo, ConstraintInfo, Engine, IndexInfo, TableInfo};
use dbreak_core::model::ConstraintKind;

fn col(name: &str, ty: &str) -> ColumnInfo {
    ColumnInfo {
        name: name.into(),
        data_type: ty.into(),
        nullable: true,
        ..Default::default()
    }
}

fn index(name: &str, cols: &[&str], definition: &str) -> IndexInfo {
    IndexInfo {
        name: name.into(),
        definition: definition.into(),
        columns: cols.iter().map(|c| (*c).into()).collect(),
        unique: definition.to_ascii_lowercase().contains("unique"),
        primary: false,
    }
}

fn users() -> TableInfo {
    let mut id = col("id", "integer");
    id.is_pk = true;
    id.nullable = false;
    TableInfo {
        schema: "app".into(),
        name: "users".into(),
        kind: "TABLE".into(),
        columns: vec![id, col("email", "text"), col("total", "integer")],
        ..Default::default()
    }
}

fn live(engine: Engine, t: &TableInfo) -> Design {
    Design::from_schema("now", engine, "app", std::slice::from_ref(t))
}

fn ddl(now: &Design, d: &Design) -> Vec<String> {
    ddl_for(&diff(now, d), dialect(d.engine))
        .into_iter()
        .map(|s| s.sql)
        .collect()
}

fn t(d: &mut Design) -> &mut DTable {
    &mut d.tables[0]
}

fn c<'a>(d: &'a mut Design, name: &str) -> &'a mut DColumn {
    t(d).columns.iter_mut().find(|c| c.name == name).unwrap()
}

/// H11: a blank design that happens to use a live table's name.
#[test]
fn a_table_the_design_never_read_is_left_alone() {
    let now = live(Engine::Postgres, &users());
    let mut d = Design::new("x", Engine::Postgres, "app");
    let id = d.add_table([0.0, 0.0]);
    d.table_mut(id).unwrap().name = "users".into();
    let ch = diff(&now, &d);
    assert_eq!(
        ch,
        [Change::NameTaken(TableRef {
            schema: "app".into(),
            name: "users".into()
        })]
    );
    let st = ddl_for(&ch, dialect(Engine::Postgres));
    assert!(st.iter().all(|s| !s.runnable), "{st:#?}");
    // Applying the rest does not make it the design's table.
    let sent = d.sent_to(&now);
    d.mark_applied_as(&sent);
    assert!(matches!(diff(&now, &d)[..], [Change::NameTaken(_)]));
}

/// H11: a column, index and key made by someone else after the design was
/// read are not dropped; what the design had and removed is.
#[test]
fn only_what_the_design_knew_is_dropped() {
    let mut d = live(Engine::Postgres, &users());
    let mut later = users();
    later.columns.push(col("added_later", "text"));
    later.indexes.push(index(
        "later_idx",
        &["email"],
        "CREATE INDEX later_idx ON app.users USING btree (email)",
    ));
    let now = live(Engine::Postgres, &later);
    assert_eq!(ddl(&now, &d), Vec::<String>::new());
    t(&mut d).columns.retain(|c| c.name != "total");
    assert_eq!(
        ddl(&now, &d),
        ["alter table app.users drop column total".to_owned()]
    );
    // The same after a save and load.
    let d = Design::from_json(&d.to_json().unwrap()).unwrap();
    assert_eq!(ddl(&now, &d).len(), 1);
}

/// H14: a partial, an expression and a covering index are kept, and made
/// again as they are.
#[test]
fn an_index_the_columns_do_not_describe_is_kept_whole() {
    let mut u = users();
    let defs = [
        (
            "p",
            &["email"][..],
            "CREATE UNIQUE INDEX p ON app.users USING btree (email) WHERE (total > 0)",
        ),
        (
            "e",
            &[],
            "CREATE INDEX e ON app.users USING btree (lower(email))",
        ),
        (
            "g",
            &["email"],
            "CREATE INDEX g ON app.users USING hash (email)",
        ),
    ];
    for (n, c, d) in defs {
        u.indexes.push(index(n, c, d));
    }
    let now = live(Engine::Postgres, &u);
    let mut d = now.clone();
    assert!(diff(&now, &d).is_empty());
    // Another edit does not touch them.
    c(&mut d, "email").name = "mail".into();
    assert_eq!(
        ddl(&now, &d),
        ["alter table app.users rename column email to mail".to_owned()]
    );
    // Made somewhere else: the same words.
    let empty = Design::new("none", Engine::Postgres, "app");
    let made = ddl(&empty, &now);
    assert!(made.contains(
        &"create unique index p on app.users USING btree (email) WHERE (total > 0)".to_owned()
    ));
    assert!(
        made.contains(&"create index e on app.users USING btree (lower(email))".to_owned()),
        "{made:#?}"
    );
    assert!(made.contains(&"create index g on app.users using hash (email)".to_owned()));
    // A design saved by an older build says nothing about either.
    let mut old = now.clone();
    for i in &mut t(&mut old).indexes {
        i.tail = None;
        i.method = None;
    }
    t(&mut old).indexes.retain(|i| !i.columns.is_empty());
    let old = Design::from_json(&old.to_json().unwrap().replace("\"e\"", "\"-\"")).unwrap();
    assert_eq!(ddl(&now, &old), Vec::<String>::new());
}

/// H13: MySQL's `modify column` repeats everything the column has.
#[test]
fn a_mysql_comment_edit_keeps_the_column_whole() {
    let mut u = users();
    u.columns = vec![
        ColumnInfo {
            default: Some("CURRENT_TIMESTAMP".into()),
            attrs: vec!["on update current_timestamp".into()],
            ..col("changed", "timestamp")
        },
        ColumnInfo {
            default: Some("(uuid())".into()),
            attrs: vec!["collate utf8mb4_bin".into()],
            ..col("key", "varchar(36)")
        },
        ColumnInfo {
            default: Some("price * qty".into()),
            generated: "s".into(),
            ..col("total", "int")
        },
        ColumnInfo {
            default: Some("007".into()),
            ..col("code", "varchar(3)")
        },
    ];
    let now = live(Engine::Mysql, &u);
    let mut d = now.clone();
    for c in &mut t(&mut d).columns {
        c.comment = Some("x".into());
    }
    let want = [
        "alter table app.users modify column changed timestamp default CURRENT_TIMESTAMP on update current_timestamp comment 'x'",
        "alter table app.users modify column `key` varchar(36) default (uuid()) collate utf8mb4_bin comment 'x'",
        "alter table app.users modify column total int generated always as (price * qty) stored comment 'x'",
        "alter table app.users modify column code varchar(3) default '007' comment 'x'",
    ];
    assert_eq!(ddl(&now, &d), want);
    // From a design that never read those parts: the live ones are repeated.
    for c in &mut t(&mut d).columns {
        c.attrs.clear();
        c.generated = None;
    }
    assert_eq!(ddl(&now, &d), want);
}

/// M9: a renamed column takes a dropped one's name; two swap theirs.
#[test]
fn drops_and_renames_never_meet_a_name_in_use() {
    let now = live(Engine::Postgres, &users());
    let mut d = now.clone();
    t(&mut d).columns.retain(|c| c.name != "email");
    c(&mut d, "total").name = "email".into();
    assert_eq!(
        ddl(&now, &d),
        [
            "alter table app.users drop column email",
            "alter table app.users rename column total to email"
        ]
    );
    let mut d = now.clone();
    c(&mut d, "email").name = "x".into();
    c(&mut d, "total").name = "email".into();
    c(&mut d, "x").name = "total".into();
    assert_eq!(
        ddl(&now, &d),
        [
            "alter table app.users rename column email to email_old",
            "alter table app.users rename column total to email",
            "alter table app.users rename column email_old to total"
        ]
    );
}

/// M10: the key's constraint goes before the column it is on.
#[test]
fn a_key_moves_before_its_column_is_dropped() {
    let mut u = users();
    u.constraints.push(ConstraintInfo {
        name: "users_pkey".into(),
        kind: ConstraintKind::Primary,
        columns: vec!["id".into()],
        ..Default::default()
    });
    for (e, drop_key, add_key) in [
        (
            Engine::Postgres,
            "alter table app.users\n    drop constraint users_pkey",
            "alter table app.users\n    add primary key (email)",
        ),
        (
            Engine::Mysql,
            "alter table app.users drop primary key",
            "alter table app.users add primary key (email)",
        ),
    ] {
        let now = live(e, &u);
        let mut d = now.clone();
        t(&mut d).columns.retain(|c| c.name != "id");
        c(&mut d, "email").pk = true;
        assert_eq!(
            ddl(&now, &d),
            [drop_key, "alter table app.users drop column id", add_key]
        );
    }
}

/// M11: `bigserial` is no type to alter to.
#[test]
fn a_column_becomes_a_serial() {
    let now = live(Engine::Postgres, &users());
    let mut d = now.clone();
    let id = c(&mut d, "id");
    id.raw.clear();
    id.ty = PType::BigSerial;
    assert_eq!(
        ddl(&now, &d),
        [
            "alter table app.users\n    alter column id type bigint,\n    alter column id add generated by default as identity",
            "select setval(pg_get_serial_sequence('app.users', 'id'), (select coalesce(max(id), 0) + 1 from app.users), false)"
        ]
    );
    // And back: a live serial is an integer with a sequence default.
    let mut u = users();
    u.columns[0].default = Some("nextval('app.users_id_seq'::regclass)".into());
    let now = live(Engine::Postgres, &u);
    let mut d = now.clone();
    c(&mut d, "id").default = None;
    assert_eq!(
        ddl(&now, &d),
        ["alter table app.users\n    alter column id drop default"]
    );
}

/// M12: the case of a text default counts.
#[test]
fn a_text_default_is_case_sensitive() {
    let mut u = users();
    u.columns[1].default = Some("'New'::text".into());
    let now = live(Engine::Postgres, &u);
    let mut d = now.clone();
    c(&mut d, "email").default = Some("'new'".into());
    assert_eq!(
        ddl(&now, &d),
        ["alter table app.users\n    alter column email set default 'new'"]
    );
    c(&mut d, "email").default = Some("'New'".into());
    assert!(diff(&now, &d).is_empty());
}

/// M13: a table made from the live one has its generated columns and checks.
#[test]
fn generated_columns_and_checks_are_read() {
    let mut u = users();
    u.columns.push(ColumnInfo {
        default: Some("(total * 2)".into()),
        generated: "s".into(),
        ..col("twice", "integer")
    });
    u.constraints.push(ConstraintInfo {
        name: "ok".into(),
        kind: ConstraintKind::Check,
        definition: "CHECK (((total > 0) AND (total < 9)))".into(),
        ..Default::default()
    });
    let empty = Design::new("none", Engine::Postgres, "app");
    let made = ddl(&empty, &live(Engine::Postgres, &u)).join("\n");
    assert!(
        made.contains("twice integer generated always as (total * 2) stored"),
        "{made}"
    );
    assert!(
        made.contains("constraint ok check ((total > 0) AND (total < 9))"),
        "{made}"
    );
}

/// The DBML code pane keeps what DBML has no words for.
#[test]
fn a_design_through_dbml_changes_nothing() {
    use super::dbml::{map::to_design, parser::parse, print::print};
    let mut u = users();
    u.columns.push(ColumnInfo {
        default: Some("(total * 2)".into()),
        generated: "s".into(),
        ..col("twice", "integer")
    });
    u.indexes.push(index(
        "p",
        &["email"],
        "CREATE UNIQUE INDEX p ON app.users USING btree (email) WHERE (total > 0)",
    ));
    u.indexes.push(index(
        "e",
        &[],
        "CREATE INDEX e ON app.users USING btree (lower(email))",
    ));
    let now = live(Engine::Postgres, &u);
    let back = to_design(&parse(&print(&now)), &now).design;
    assert_eq!(ddl(&now, &back), Vec::<String>::new());
    assert_eq!(t(&mut back.clone()).indexes.len(), 2);
}

/// An index moved by hand to other columns is still another index.
#[test]
fn an_index_on_other_columns_is_replaced() {
    let mut u = users();
    u.indexes.push(index(
        "i",
        &["email"],
        "CREATE INDEX i ON app.users USING btree (email)",
    ));
    let now = live(Engine::Postgres, &u);
    let mut d = now.clone();
    let total = c(&mut d, "total").id;
    t(&mut d).indexes[0] = DIndex {
        columns: vec![total],
        ..t(&mut d).indexes[0].clone()
    };
    assert_eq!(
        ddl(&now, &d),
        ["drop index app.i", "create index i on app.users (total)"]
    );
}

fn compared(src: (&str, Vec<TableInfo>), tgt: (&str, Vec<TableInfo>), drops: bool) -> String {
    use super::compare::{Options, SideInfo, compare, side_design};
    let side = |s: &str| SideInfo {
        source: "db".into(),
        schema: s.into(),
        engine: Engine::Postgres,
    };
    let of = |x: &(&str, Vec<TableInfo>)| side_design(Engine::Postgres, x.0, &x.1);
    let c = compare(
        &side(src.0),
        &of(&src),
        &side(tgt.0),
        &of(&tgt),
        &Options {
            left_to_right: true,
            include_drops: drops,
            ..Default::default()
        },
        "now",
    );
    c.stmts
        .iter()
        .map(|s| s.sql.clone())
        .collect::<Vec<_>>()
        .join(";\n")
}

fn in_schema(mut t: TableInfo, schema: &str) -> TableInfo {
    t.schema = schema.into();
    t
}

/// M27: comparing dev with prod in one database.
#[test]
fn compare_does_not_tie_the_target_to_the_sources_types() {
    let mut a = in_schema(users(), "dev");
    a.columns.push(ColumnInfo {
        default: Some("'ok'::dev.mood".into()),
        ..col("mood", "dev.mood")
    });
    let b = in_schema(users(), "prod");
    let sql = compared(("dev", vec![a.clone()]), ("prod", vec![b]), false);
    assert_eq!(
        sql,
        "alter table prod.users add column mood prod.mood default 'ok'::prod.mood"
    );
    let mut b = in_schema(users(), "prod");
    b.columns.push(ColumnInfo {
        default: Some("'ok'::prod.mood".into()),
        ..col("mood", "prod.mood")
    });
    assert_eq!(
        compared(("dev", vec![a]), ("prod", vec![b.clone()]), false),
        ""
    );
    // `public` types are printed bare.
    let mut p = in_schema(users(), "public");
    p.columns.push(ColumnInfo {
        default: Some("'ok'::mood".into()),
        ..col("mood", "mood")
    });
    assert_eq!(
        compared(
            ("public", vec![p.clone()]),
            ("prod", vec![b.clone()]),
            false
        ),
        ""
    );
    assert_eq!(compared(("prod", vec![b]), ("public", vec![p]), false), "");
}

/// W7: a UNIQUE only the target has is a drop: left out unless asked for.
#[test]
fn compare_keeps_a_unique_when_drops_are_off() {
    let a = users();
    let mut b = in_schema(users(), "prod");
    b.constraints.push(ConstraintInfo {
        name: "users_email_key".into(),
        kind: ConstraintKind::Unique,
        columns: vec!["email".into()],
        ..Default::default()
    });
    let run = |d| compared(("app", vec![a.clone()]), ("prod", vec![b.clone()]), d);
    assert_eq!(run(false), "");
    assert_eq!(
        run(true),
        "alter table prod.users drop constraint users_email_key"
    );
}

/// H14 in compare: another predicate is another index.
#[test]
fn compare_sees_a_changed_index_definition() {
    let with = |schema: &str, p: &str| {
        let mut t = in_schema(users(), schema);
        t.indexes.push(index(
            "i",
            &["email"],
            &format!("CREATE INDEX i ON {schema}.users USING btree (email){p}"),
        ));
        vec![t]
    };
    assert_eq!(
        compared(
            ("dev", with("dev", " WHERE (total > 0)")),
            ("prod", with("prod", "")),
            false
        ),
        "drop index prod.i;\ncreate index i on prod.users USING btree (email) WHERE (total > 0)"
    );
    let same = " WHERE (total > 0)";
    assert_eq!(
        compared(
            ("dev", with("dev", same)),
            ("prod", with("prod", same)),
            false
        ),
        ""
    );
}

/// G-C6: enum values and column names cannot leave their quotes.
#[test]
fn enum_values_are_escaped_per_engine() {
    use super::design::{DEnum, DEnumValue};
    for (engine, want) in [
        (Engine::Mysql, r"enum('a\\','b''; drop table x; -- ')"),
        (
            Engine::Sqlite,
            "check (\"od\"\"d\" in ('a\\', 'b''; drop table x; -- '))",
        ),
    ] {
        let mut d = Design::new("x", engine, "app");
        let id = d.add_table([0.0, 0.0]);
        let col = d.add_column(id).unwrap();
        let c = d.table_mut(id).unwrap().col_mut(col).unwrap();
        c.name = "od\"d".into();
        c.raw = "mood".into();
        c.ty = PType::Custom;
        d.enums.push(DEnum {
            id: 99,
            schema: "app".into(),
            name: "mood".into(),
            values: ["a\\", "b'; drop table x; -- "]
                .iter()
                .map(|v| DEnumValue {
                    name: (*v).into(),
                    note: None,
                })
                .collect(),
            pos: [0.0, 0.0],
        });
        let st = ddl(&Design::new("now", engine, "app"), &d);
        assert_eq!(st.len(), 1);
        assert!(st[0].contains(want), "{}", st[0]);
    }
}

/// M15: a column that starts with "check" is no keyword.
#[test]
fn a_check_on_checked_at_keeps_its_name() {
    use super::structure::Structure;
    let mut s = Structure::new(Engine::Postgres, "app", "users", &[users()]).unwrap();
    s.add_checks = vec![
        "checked_at > 0".into(),
        "CHECK (total > 0)".into(),
        "(a > 0) or (b > 0)".into(),
    ];
    let sql: Vec<String> = s
        .pending(dialect(Engine::Postgres))
        .into_iter()
        .map(|s| s.sql)
        .collect();
    assert_eq!(
        sql,
        [
            "alter table app.users add check (checked_at > 0)",
            "alter table app.users add check (total > 0)",
            "alter table app.users add check ((a > 0) or (b > 0))"
        ]
    );
}
