//! X6 Structure tab of a real table (pure + tested): the live schema as a
//! W3a [`Design`], one table of it edited in place, and the pending DDL =
//! the W3a diff + DDL generator, plus CHECK constraints added / dropped by
//! name (the design diff does not track checks of existing tables).
//! Nothing here touches a database.

use super::ddl_gen::{self, Statement};
use super::design::{DColumn, DIndex, Design, PType, diff};
use crate::dialect::Dialect;
use crate::erd::ErdResult;
use crate::model::{Engine, TableInfo};
use dbreak_core::model::ConstraintKind;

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
        let id = self.doc.fresh_id();
        let t = self.doc.table_mut(self.table).ok_or("no table")?;
        let mut ids = Vec::new();
        for c in cols.split(',').map(str::trim).filter(|c| !c.is_empty()) {
            let col = t
                .columns
                .iter()
                .find(|x| x.name == c)
                .ok_or_else(|| format!("no column {c}"))?;
            ids.push(col.id);
        }
        if ids.is_empty() {
            return Err("name at least one column".into());
        }
        let name = if name.trim().is_empty() {
            let names: Vec<&str> = cols.split(',').map(str::trim).collect();
            format!("{}_{}_idx", t.name, names.join("_"))
        } else {
            name.trim().to_owned()
        };
        t.indexes.push(DIndex {
            id,
            name,
            columns: ids,
            unique,
            constraint: false,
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
        let target = match d.engine() {
            Engine::Sqlite => d.quote_name(&t.name),
            _ => format!("{}.{}", d.quote_name(&t.schema), d.quote_name(&t.name)),
        };
        if self.drop_checks.is_empty() && self.add_checks.is_empty() {
            return out;
        }
        if d.engine() == Engine::Sqlite {
            out.push(Statement {
                sql: "-- SQLite cannot add or drop a CHECK constraint in place: \
                      the table needs a rebuild (not run by Apply)"
                    .into(),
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
            let e = expr.trim();
            let e = e.strip_prefix("check").unwrap_or(e).trim();
            let e = if e.starts_with('(') && e.ends_with(')') {
                e.to_owned()
            } else {
                format!("({e})")
            };
            out.push(Statement {
                sql: format!("alter table {target} add check {e}"),
                runnable: true,
            });
        }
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
