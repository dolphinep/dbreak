//! X6 Structure tab of a real table (pure + tested): the live schema as a
//! W3a [`Design`], one table of it edited in place, and the pending DDL =
//! the W3a diff + DDL generator, plus CHECK constraints added / dropped by
//! name (the design diff does not track checks of existing tables).
//! Nothing here touches a database.

use super::ddl_gen::{self, Statement};
use super::design::{self, DColumn, DIndex, Design, FkAction, PType, diff};
use crate::dialect::Dialect;
use crate::erd::ErdResult;
use crate::model::{Engine, TableInfo};
use dbreak_core::model::ConstraintKind;

/// X14: a foreign key as the pickers build it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FkSpec {
    /// Local columns, in key order.
    pub columns: Vec<String>,
    pub ref_schema: String,
    pub ref_table: String,
    /// Target columns, paired with `columns`.
    pub ref_columns: Vec<String>,
    pub on_delete: FkAction,
    pub on_update: FkAction,
}

/// The edited copy of one table and its CHECK edits.
#[derive(Debug, Clone)]
pub struct Structure {
    /// The live schema (what the diff compares against).
    pub base: Design,
    /// `base` with the edits.
    pub doc: Design,
    /// Design id of the table.
    pub table: u32,
    /// New CHECK expressions.
    pub add_checks: Vec<String>,
    /// Names of live CHECK constraints to drop.
    pub drop_checks: Vec<String>,
}

/// A live CHECK constraint (name, expression text as the engine prints it).
pub fn live_checks(t: &TableInfo) -> Vec<(String, String)> {
    t.constraints
        .iter()
        .filter(|k| k.kind == ConstraintKind::Check)
        .map(|k| (k.name.clone(), k.definition.clone()))
        .collect()
}

impl Structure {
    /// `None` when the table is not in `tables` (or is a view).
    pub fn new(engine: Engine, schema: &str, name: &str, tables: &[TableInfo]) -> Option<Self> {
        let base = Design::from_schema("structure", engine, schema, tables);
        let table = base.table_named(name)?.id;
        Some(Self {
            doc: base.clone(),
            base,
            table,
            add_checks: Vec::new(),
            drop_checks: Vec::new(),
        })
    }

    pub fn dirty(&self) -> bool {
        !self.add_checks.is_empty()
            || !self.drop_checks.is_empty()
            || !diff(&self.base, &self.doc).is_empty()
    }

    /// Back to the live table.
    pub fn revert(&mut self) {
        self.doc = self.base.clone();
        self.add_checks.clear();
        self.drop_checks.clear();
    }

    pub fn add_column(&mut self) -> u32 {
        let id = self.doc.fresh_id();
        let Some(t) = self.doc.table_mut(self.table) else {
            return id;
        };
        let mut n = t.columns.len() + 1;
        let name = loop {
            let c = format!("column_{n}");
            if !t.columns.iter().any(|x| x.name == c) {
                break c;
            }
            n += 1;
        };
        t.columns.push(DColumn {
            id,
            name,
            ty: PType::parse("text"),
            raw: "text".into(),
            nullable: true,
            ..Default::default()
        });
        id
    }

    pub fn drop_column(&mut self, id: u32) {
        if let Some(t) = self.doc.table_mut(self.table) {
            t.columns.retain(|c| c.id != id);
            t.indexes.retain(|i| !i.columns.contains(&id));
            t.fks.retain(|f| !f.columns.contains(&id));
        }
        self.doc.sync_fks();
    }

    /// Add an index on `cols` (comma-separated column names).
    pub fn add_index(&mut self, name: &str, cols: &str, unique: bool) -> ErdResult<()> {
        let cols: Vec<String> = cols
            .split(',')
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .map(str::to_owned)
            .collect();
        self.add_index_cols(name, &cols, unique, None)
    }

    /// X14: add an index on the picked `cols`, in key order (the order
    /// matters: `(a, b)` serves `where a = ?`, `(b, a)` does not), with an
    /// optional method (`using gin`; ignored where the engine has none).
    pub fn add_index_cols(
        &mut self,
        name: &str,
        cols: &[String],
        unique: bool,
        method: Option<&str>,
    ) -> ErdResult<()> {
        let id = self.doc.fresh_id();
        let t = self.doc.table_mut(self.table).ok_or("no table")?;
        let mut ids = Vec::new();
        for c in cols.iter().map(|c| c.trim()).filter(|c| !c.is_empty()) {
            let col = t
                .columns
                .iter()
                .find(|x| x.name == c)
                .ok_or_else(|| format!("no column {c}"))?;
            if ids.contains(&col.id) {
                return Err(format!("column {c} is in the index twice").into());
            }
            ids.push(col.id);
        }
        if ids.is_empty() {
            return Err("name at least one column".into());
        }
        let name = if name.trim().is_empty() {
            let names: Vec<&str> = cols.iter().map(|c| c.trim()).collect();
            format!("{}_{}_idx", t.name, names.join("_"))
        } else {
            name.trim().to_owned()
        };
        let has_methods = !super::pickers::index_methods(self.doc.engine).is_empty();
        let method = method
            .map(str::trim)
            .filter(|m| !m.is_empty() && has_methods)
            .map(str::to_owned);
        let Some(t) = self.doc.table_mut(self.table) else {
            return Err("no table".into());
        };
        t.indexes.push(DIndex {
            id,
            name,
            columns: ids,
            unique,
            method,
            ..Default::default()
        });
        Ok(())
    }

    pub fn drop_index(&mut self, id: u32) {
        if let Some(t) = self.doc.table_mut(self.table) {
            t.indexes.retain(|i| i.id != id);
        }
    }

    /// `customer_id > customers.id` (X3 inline ref).
    pub fn add_fk(&mut self, text: &str) -> ErdResult<()> {
        self.doc.apply_inline_ref(self.table, text).map(|_| ())
    }

    /// X14: a foreign key from the pickers: local columns → a table of this
    /// schema or another one (`tables` = the source's loaded schema; a
    /// table of another schema joins the design unchanged, in `base` and
    /// `doc` alike, so it never shows up as a change) → its columns, with
    /// the ON DELETE / ON UPDATE rules. Returns the FK id.
    pub fn add_fk_spec(&mut self, spec: &FkSpec, tables: &[TableInfo]) -> ErdResult<u32> {
        if spec.columns.is_empty() {
            return Err("pick at least one column".into());
        }
        if spec.columns.len() != spec.ref_columns.len() {
            return Err(format!(
                "{} local column(s) but {} target column(s)",
                spec.columns.len(),
                spec.ref_columns.len()
            )
            .into());
        }
        let other = self.ensure_table(&spec.ref_schema, &spec.ref_table, tables)?;
        let col_ids = |d: &Design, t: u32, names: &[String]| -> ErdResult<Vec<u32>> {
            let table = d.table(t).ok_or("no table")?;
            names
                .iter()
                .map(|n| {
                    table
                        .columns
                        .iter()
                        .find(|c| &c.name == n)
                        .map(|c| c.id)
                        .ok_or_else(|| format!("no column {}.{n}", table.name).into())
                })
                .collect()
        };
        let mine = col_ids(&self.doc, self.table, &spec.columns)?;
        let theirs = col_ids(&self.doc, other, &spec.ref_columns)?;
        let fid = self
            .doc
            .add_fk_multi((self.table, &mine), (other, &theirs))
            .ok_or("not added")?;
        if let Some(f) = self.doc.fk_mut(self.table, fid) {
            f.on_delete = spec.on_delete;
            f.on_update = spec.on_update;
        }
        self.doc.sync_fks();
        Ok(fid)
    }

    /// The design id of `schema.name`, adding a table of another schema
    /// from `tables` to `base` and `doc` (same ids in both) when needed.
    fn ensure_table(&mut self, schema: &str, name: &str, tables: &[TableInfo]) -> ErdResult<u32> {
        if let Some(t) = self
            .doc
            .tables
            .iter()
            .find(|t| t.name == name && (t.schema == schema || schema.is_empty()))
        {
            return Ok(t.id);
        }
        let info = tables
            .iter()
            .find(|t| t.schema == schema && t.name == name)
            .ok_or_else(|| format!("no table {schema}.{name}"))?;
        let mini = Design::from_schema("ref", self.doc.engine, schema, std::slice::from_ref(info));
        let mut t = mini
            .tables
            .into_iter()
            .next()
            .ok_or_else(|| format!("{schema}.{name} is not a table"))?;
        let off = self.doc.next_id.max(self.base.next_id).saturating_sub(1);
        t.id += off;
        for c in &mut t.columns {
            c.id += off;
        }
        for i in &mut t.indexes {
            i.id += off;
            for c in &mut i.columns {
                *c += off;
            }
        }
        t.fks.clear();
        let next = off + mini.next_id;
        let id = t.id;
        self.base.tables.push(t.clone());
        self.doc.tables.push(t);
        self.base.next_id = next;
        self.doc.next_id = next;
        Ok(id)
    }

    pub fn drop_fk(&mut self, id: u32) {
        if let Some(t) = self.doc.table_mut(self.table) {
            t.fks.retain(|f| f.id != id);
        }
        self.doc.sync_fks();
    }

    /// The pending statements: the design diff, then CHECK drops / adds.
    pub fn pending(&self, d: &dyn Dialect) -> Vec<Statement> {
        let mut out = ddl_gen::ddl_for(&diff(&self.base, &self.doc), d);
        let Some(t) = self.doc.table(self.table) else {
            return out;
        };
        let target = ddl_gen::table(
            d,
            &design::TableRef {
                schema: t.schema.clone(),
                name: t.name.clone(),
            },
        );
        if self.drop_checks.is_empty() && self.add_checks.is_empty() {
            return out;
        }
        if matches!(d.engine(), Engine::Sqlite | Engine::Duckdb) {
            out.push(Statement {
                sql: format!(
                    "-- {} cannot add or drop a CHECK constraint in place: \
                     the table needs a rebuild (not run by Apply)",
                    d.engine().label()
                ),
                runnable: false,
            });
            return out;
        }
        for name in &self.drop_checks {
            let how = if d.engine() == Engine::Mysql {
                "check"
            } else {
                "constraint"
            };
            out.push(Statement {
                sql: format!("alter table {target} drop {how} {}", d.quote_name(name)),
                runnable: true,
            });
        }
        for expr in &self.add_checks {
            // `check (qty > 0)`, `(qty > 0)` and `qty > 0` are the same; a
            // column called `checked_at` or `check_in` is no keyword.
            let e = expr.trim();
            let e = match e.get(..5) {
                Some(w)
                    if w.eq_ignore_ascii_case("check") && e[5..].trim_start().starts_with('(') =>
                {
                    e[5..].trim()
                }
                _ => e,
            };
            let e = if design::wrapped(e) {
                e.to_owned()
            } else {
                format!("({e})")
            };
            out.push(Statement {
                sql: format!("alter table {target} add check {e}"),
                runnable: true,
            });
        }
        ddl_gen::only_single(d, &mut out);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ColumnInfo, ConstraintInfo, IndexInfo};

    fn col(name: &str, ty: &str, pk: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: ty.into(),
            nullable: !pk,
            is_pk: pk,
            ..Default::default()
        }
    }

    fn tables() -> Vec<TableInfo> {
        let customers = TableInfo {
            schema: "shop".into(),
            name: "customers".into(),
            kind: "TABLE".into(),
            columns: vec![col("id", "integer", true), col("name", "text", false)],
            constraints: vec![ConstraintInfo {
                name: "customers_pkey".into(),
                kind: ConstraintKind::Primary,
                columns: vec!["id".into()],
                ..Default::default()
            }],
            indexes: vec![IndexInfo {
                name: "customers_pkey".into(),
                primary: true,
                unique: true,
                columns: vec!["id".into()],
                ..Default::default()
            }],
            ..Default::default()
        };
        let orders = TableInfo {
            schema: "shop".into(),
            name: "orders".into(),
            kind: "TABLE".into(),
            columns: vec![
                col("id", "integer", true),
                col("customer_id", "integer", false),
                col("total", "numeric", false),
            ],
            constraints: vec![
                ConstraintInfo {
                    name: "orders_pkey".into(),
                    kind: ConstraintKind::Primary,
                    columns: vec!["id".into()],
                    ..Default::default()
                },
                ConstraintInfo {
                    name: "orders_total_check".into(),
                    kind: ConstraintKind::Check,
                    definition: "CHECK ((total >= (0)::numeric))".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        vec![customers, orders]
    }

    fn pg() -> &'static dyn Dialect {
        &crate::dialect::postgres::PG
    }

    fn sqls(s: &Structure, d: &dyn Dialect) -> Vec<String> {
        s.pending(d).into_iter().map(|x| x.sql).collect()
    }

    #[test]
    fn untouched_table_has_nothing_pending() {
        let s = Structure::new(Engine::Postgres, "shop", "orders", &tables()).expect("table");
        assert!(!s.dirty());
        assert!(s.pending(pg()).is_empty());
        assert!(Structure::new(Engine::Postgres, "shop", "nope", &tables()).is_none());
    }

    #[test]
    fn rename_retype_and_add_become_alter_statements() {
        let mut s = Structure::new(Engine::Postgres, "shop", "orders", &tables()).expect("t");
        let t = s.doc.table_mut(s.table).expect("t");
        t.columns[2].name = "amount".into();
        let id = s.add_column();
        let t = s.doc.table_mut(s.table).expect("t");
        let c = t.columns.iter_mut().find(|c| c.id == id).expect("new");
        c.name = "note".into();
        assert!(s.dirty());
        let v = sqls(&s, pg());
        assert!(
            v.iter()
                .any(|x| x.contains("rename column total to amount")),
            "{v:?}"
        );
        assert!(
            v.iter().any(|x| x.contains("add column note text")),
            "{v:?}"
        );
        s.revert();
        assert!(!s.dirty());
    }

    #[test]
    fn index_and_fk_edits() {
        let mut s = Structure::new(Engine::Postgres, "shop", "orders", &tables()).expect("t");
        assert!(s.add_index("", "nope", false).is_err());
        s.add_index("", "customer_id", false).expect("index");
        s.add_fk("customer_id > customers.id").expect("fk");
        let v = sqls(&s, pg()).join("\n");
        assert!(v.contains("create index orders_customer_id_idx"), "{v}");
        assert!(v.contains("foreign key (customer_id)"), "{v}");
        assert!(v.contains("references shop.customers (id)"), "{v}");
        // Dropping the column takes its index and FK with it.
        let cid = s.doc.table(s.table).expect("t").columns[1].id;
        s.drop_column(cid);
        let v = sqls(&s, pg()).join("\n");
        assert!(v.contains("drop column customer_id"), "{v}");
        assert!(!v.contains("create index"), "{v}");
    }

    fn fk_spec(cols: &[&str], schema: &str, table: &str, refs: &[&str]) -> FkSpec {
        FkSpec {
            columns: cols.iter().map(|c| (*c).to_owned()).collect(),
            ref_schema: schema.into(),
            ref_table: table.into(),
            ref_columns: refs.iter().map(|c| (*c).to_owned()).collect(),
            ..Default::default()
        }
    }

    /// X14: the FK pickers give the same pending DDL as the old text form.
    #[test]
    fn fk_builder_matches_the_text_form() {
        for d in [
            pg(),
            &crate::dialect::mysql::MYSQL as &dyn Dialect,
            &crate::dialect::sqlite::SQLITE,
        ] {
            let e = d.engine();
            let mut by_text = Structure::new(e, "shop", "orders", &tables()).expect("t");
            by_text.add_fk("customer_id > customers.id").expect("text");
            let mut by_pick = Structure::new(e, "shop", "orders", &tables()).expect("t");
            by_pick
                .add_fk_spec(
                    &fk_spec(&["customer_id"], "shop", "customers", &["id"]),
                    &tables(),
                )
                .expect("pick");
            assert_eq!(sqls(&by_pick, d), sqls(&by_text, d), "{e:?}");
            assert!(!sqls(&by_pick, d).is_empty());
        }
    }

    #[test]
    fn fk_builder_actions_errors_and_other_schemas() {
        let mut more = tables();
        more.push(TableInfo {
            schema: "crm".into(),
            name: "accounts".into(),
            kind: "TABLE".into(),
            columns: vec![col("id", "integer", true), col("code", "text", false)],
            ..Default::default()
        });
        let mut s = Structure::new(Engine::Postgres, "shop", "orders", &more).expect("t");
        let mut spec = fk_spec(&["customer_id"], "shop", "customers", &["id"]);
        spec.on_delete = FkAction::Cascade;
        spec.on_update = FkAction::SetNull;
        s.add_fk_spec(&spec, &more).expect("fk");
        let v = sqls(&s, pg()).join("\n");
        assert!(
            v.contains("references shop.customers (id) on delete cascade on update set null"),
            "{v}"
        );
        // Counts must pair up; unknown columns / tables are refused.
        let bad = fk_spec(&["customer_id", "total"], "shop", "customers", &["id"]);
        assert!(s.add_fk_spec(&bad, &more).is_err());
        assert!(
            s.add_fk_spec(&fk_spec(&[], "shop", "customers", &[]), &more)
                .is_err()
        );
        let nope = fk_spec(&["customer_id"], "shop", "nope", &["id"]);
        assert!(s.add_fk_spec(&nope, &more).is_err());
        // A table of another schema joins the design without becoming a
        // change of its own: only the FK is pending.
        let mut s = Structure::new(Engine::Postgres, "shop", "orders", &more).expect("t");
        s.add_fk_spec(
            &fk_spec(&["customer_id"], "crm", "accounts", &["id"]),
            &more,
        )
        .expect("cross-schema fk");
        let v = sqls(&s, pg());
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].contains("references crm.accounts (id)"), "{v:?}");
        s.revert();
        assert!(!s.dirty());
    }

    /// X14: the index pickers keep the picked order and the method.
    #[test]
    fn index_builder_keeps_order_and_method() {
        let mut s = Structure::new(Engine::Postgres, "shop", "orders", &tables()).expect("t");
        let cols = |v: &[&str]| v.iter().map(|c| (*c).to_owned()).collect::<Vec<_>>();
        s.add_index_cols("", &cols(&["total", "customer_id"]), false, None)
            .expect("index");
        s.add_index_cols(
            "by_cust",
            &cols(&["customer_id", "total"]),
            true,
            Some("hash"),
        )
        .expect("index");
        let v = sqls(&s, pg());
        assert!(
            v.contains(
                &"create index orders_total_customer_id_idx on shop.orders (total, customer_id)"
                    .to_owned()
            ),
            "{v:?}"
        );
        assert!(
            v.contains(
                &"create unique index by_cust on shop.orders using hash (customer_id, total)"
                    .to_owned()
            ),
            "{v:?}"
        );
        // MySQL puts the method after the columns; SQLite has none.
        let my = sqls(&s, &crate::dialect::mysql::MYSQL).join("\n");
        assert!(
            my.contains("(`customer_id`, `total`) using hash")
                || my.contains("(customer_id, total) using hash"),
            "{my}"
        );
        let mut lite = Structure::new(Engine::Sqlite, "shop", "orders", &tables()).expect("t");
        lite.add_index_cols("x", &cols(&["total"]), false, Some("hash"))
            .expect("index");
        let v = sqls(&lite, &crate::dialect::sqlite::SQLITE).join("\n");
        assert!(!v.contains("using"), "{v}");
        // The same column twice, or none, is refused.
        assert!(
            s.add_index_cols("", &cols(&["total", "total"]), false, None)
                .is_err()
        );
        assert!(s.add_index_cols("", &[], false, None).is_err());
        // The text form is the picker with the names split at commas.
        let mut t = Structure::new(Engine::Postgres, "shop", "orders", &tables()).expect("t");
        t.add_index("", "total, customer_id", false).expect("text");
        assert_eq!(sqls(&t, pg())[0], sqls(&s, pg())[0]);
    }

    /// X14: `method` is optional in `.design.json`: older files load, an
    /// index without one is written as before.
    #[test]
    fn index_method_is_optional_in_design_json() {
        let old: DIndex =
            serde_json::from_str(r#"{"id":3,"name":"i","columns":[1,2],"unique":true}"#)
                .expect("pre-X14 index");
        assert_eq!(old.method, None);
        let plain = serde_json::to_string(&old).expect("json");
        assert!(!plain.contains("method"), "{plain}");
        let with = DIndex {
            method: Some("gin".into()),
            ..old
        };
        let text = serde_json::to_string(&with).expect("json");
        assert!(text.contains(r#""method":"gin""#), "{text}");
        let back: DIndex = serde_json::from_str(&text).expect("back");
        assert_eq!(back, with);
    }

    #[test]
    fn checks_per_engine() {
        let mut s = Structure::new(Engine::Postgres, "shop", "orders", &tables()).expect("t");
        assert_eq!(live_checks(&tables()[1]).len(), 1);
        s.drop_checks.push("orders_total_check".into());
        s.add_checks.push("total < 1000000".into());
        assert_eq!(
            sqls(&s, pg()),
            [
                "alter table shop.orders drop constraint orders_total_check",
                "alter table shop.orders add check (total < 1000000)"
            ]
        );
        let my = sqls(&s, &crate::dialect::mysql::MYSQL);
        assert!(
            my[0].starts_with("alter table `shop`.`orders` drop check")
                || my[0].contains("drop check"),
            "{my:?}"
        );
        let lite = s.pending(&crate::dialect::sqlite::SQLITE);
        assert!(lite.iter().all(|x| !x.runnable));
    }
}
