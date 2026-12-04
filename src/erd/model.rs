//! The schema as a diagram sees it: tables with flagged columns, and the
//! foreign keys between them as relations with a cardinality. Built from the
//! introspection model (`db::TableInfo`), pure and cheap (no queries).

use std::collections::{BTreeSet, HashMap, VecDeque};

use crate::driver::TableInfo;

#[derive(Debug, Clone, Default)]
pub struct Model {
    pub tables: Vec<Table>,
    pub relations: Vec<Relation>,
}

#[derive(Debug, Clone, Default)]
pub struct Table {
    pub schema: String,
    pub name: String,
    pub kind: String,
    pub comment: Option<String>,
    pub columns: Vec<Col>,
    /// Planner estimate, when the table has statistics.
    pub rows: Option<i64>,
    pub indexes: Vec<Index>,
    pub constraints: Vec<Constraint>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Col {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub pk: bool,
    /// First foreign key this column belongs to: (`schema.table`, column).
    pub fk: Option<(String, String)>,
    /// Alone in a unique constraint / unique index.
    pub unique: bool,
    /// Leading column of some index.
    pub indexed: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Index {
    pub name: String,
    pub definition: String,
    pub unique: bool,
    pub primary: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Constraint {
    pub name: String,
    pub kind: String,
    pub definition: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cardinality {
    /// The FK columns are unique on the referencing side.
    OneToOne,
    OneToMany,
}

/// One foreign key: `from` (the referencing, "many" side) → `to` (the
/// referenced, "one" side). Indices point into [`Model::tables`].
#[derive(Debug, Clone)]
pub struct Relation {
    pub name: String,
    pub from: usize,
    pub from_cols: Vec<String>,
    pub to: usize,
    pub to_cols: Vec<String>,
    pub cardinality: Cardinality,
    /// Every FK column accepts NULL (zero-or-one on the referenced side).
    pub optional: bool,
    /// SQL words: `cascade`, `set null`, … (`no action` by default).
    pub on_delete: String,
    pub on_update: String,
}

impl Table {
    pub fn qualified(&self) -> String {
        format!("{}.{}", self.schema, self.name)
    }

    #[cfg(test)]
    pub fn col(&self, name: &str) -> Option<&Col> {
        self.columns.iter().find(|c| c.name == name)
    }
}

impl Relation {
    /// `orders.menu_id → menu.id (on delete cascade)`
    pub fn label(&self, m: &Model) -> String {
        let (a, b) = (&m.tables[self.from], &m.tables[self.to]);
        let action = if self.on_delete == "no action" {
            String::new()
        } else {
            format!(" (on delete {})", self.on_delete)
        };
        format!(
            "{}.{} → {}.{}{action}",
            a.name,
            self.from_cols.join(", "),
            b.name,
            self.to_cols.join(", ")
        )
    }
}

impl Model {
    /// Every table / view of `tables`, or only those of `schema`. Foreign
    /// keys to tables outside the model are dropped.
    pub fn build(tables: &[TableInfo], schema: Option<&str>) -> Self {
        let picked: Vec<&TableInfo> = tables
            .iter()
            .filter(|t| schema.is_none_or(|s| t.schema == s))
            .collect();
        let mut m = Model {
            tables: picked.iter().map(|t| table_of(t)).collect(),
            relations: Vec::new(),
        };
        let index: HashMap<(String, String), usize> = m
            .tables
            .iter()
            .enumerate()
            .map(|(i, t)| ((t.schema.clone(), t.name.clone()), i))
            .collect();
        for (from, t) in picked.iter().enumerate() {
            for k in t.constraints.iter().filter(|k| k.kind == "f") {
                let Some(target) = &k.ref_table else {
                    continue;
                };
                let Some(&to) = index.get(target) else {
                    continue;
                };
                if k.columns.is_empty() {
                    continue;
                }
                let own: BTreeSet<&str> = k.columns.iter().map(String::as_str).collect();
                let unique = t.constraints.iter().any(|u| {
                    matches!(u.kind.as_str(), "p" | "u")
                        && u.columns
                            .iter()
                            .map(String::as_str)
                            .collect::<BTreeSet<_>>()
                            == own
                }) || t.indexes.iter().any(|i| {
                    i.unique
                        && i.columns
                            .iter()
                            .map(String::as_str)
                            .collect::<BTreeSet<_>>()
                            == own
                });
                let optional = k.columns.iter().all(|c| {
                    t.columns
                        .iter()
                        .find(|x| &x.name == c)
                        .is_some_and(|x| x.nullable)
                });
                m.relations.push(Relation {
                    name: k.name.clone(),
                    from,
                    from_cols: k.columns.clone(),
                    to,
                    to_cols: k.ref_columns.clone(),
                    cardinality: if unique {
                        Cardinality::OneToOne
                    } else {
                        Cardinality::OneToMany
                    },
                    optional,
                    on_delete: crate::driver::fk_action(&k.on_delete).to_owned(),
                    on_update: crate::driver::fk_action(&k.on_update).to_owned(),
                });
                let target_name = format!("{}.{}", target.0, target.1);
                for (c, rc) in k.columns.iter().zip(k.ref_columns.iter()) {
                    if let Some(col) = m.tables[from].columns.iter_mut().find(|x| &x.name == c)
                        && col.fk.is_none()
                    {
                        col.fk = Some((target_name.clone(), rc.clone()));
                    }
                }
            }
        }
        m
    }

    pub fn find(&self, qualified: &str) -> Option<usize> {
        self.tables.iter().position(|t| t.qualified() == qualified)
    }

    /// Tables linked to table `i` by a relation, either way.
    pub fn neighbours(&self, i: usize) -> BTreeSet<usize> {
        self.relations
            .iter()
            .filter_map(|r| {
                if r.from == i {
                    Some(r.to)
                } else if r.to == i {
                    Some(r.from)
                } else {
                    None
                }
            })
            .filter(|&j| j != i)
            .collect()
    }

    /// The sub-model of `center` and every table at most `hops` relations
    /// away (breadth first). `None` when `center` is not in the model.
    pub fn focus(&self, center: &str, hops: usize) -> Option<Model> {
        let start = self.find(center)?;
        let mut dist: HashMap<usize, usize> = HashMap::from([(start, 0)]);
        let mut queue = VecDeque::from([start]);
        while let Some(i) = queue.pop_front() {
            let d = dist[&i];
            if d == hops {
                continue;
            }
            for j in self.neighbours(i) {
                if let std::collections::hash_map::Entry::Vacant(e) = dist.entry(j) {
                    e.insert(d + 1);
                    queue.push_back(j);
                }
            }
        }
        let mut keep: Vec<usize> = dist.into_keys().collect();
        keep.sort_unstable();
        let remap: HashMap<usize, usize> = keep.iter().enumerate().map(|(n, &o)| (o, n)).collect();
        Some(Model {
            tables: keep.iter().map(|&i| self.tables[i].clone()).collect(),
            relations: self
                .relations
                .iter()
                .filter_map(|r| {
                    let (from, to) = (*remap.get(&r.from)?, *remap.get(&r.to)?);
                    Some(Relation {
                        from,
                        to,
                        ..r.clone()
                    })
                })
                .collect(),
        })
    }

    /// Relations leaving (`out`) or entering (`in`) table `i`.
    pub fn relations_of(&self, i: usize) -> (Vec<&Relation>, Vec<&Relation>) {
        let out = self.relations.iter().filter(|r| r.from == i).collect();
        let inbound = self.relations.iter().filter(|r| r.to == i).collect();
        (out, inbound)
    }
}

fn table_of(t: &TableInfo) -> Table {
    let mut unique: BTreeSet<&str> = BTreeSet::new();
    for k in &t.constraints {
        if matches!(k.kind.as_str(), "p" | "u") && k.columns.len() == 1 {
            unique.insert(&k.columns[0]);
        }
    }
    let mut indexed: BTreeSet<&str> = BTreeSet::new();
    for i in &t.indexes {
        if i.unique && i.columns.len() == 1 {
            unique.insert(&i.columns[0]);
        }
        if let Some(first) = i.columns.first() {
            indexed.insert(first);
        }
    }
    Table {
        schema: t.schema.clone(),
        name: t.name.clone(),
        kind: t.kind.clone(),
        comment: t.comment.clone(),
        columns: t
            .columns
            .iter()
            .map(|c| Col {
                name: c.name.clone(),
                data_type: c.data_type.clone(),
                nullable: c.nullable,
                pk: c.is_pk,
                fk: None,
                unique: unique.contains(c.name.as_str()),
                indexed: indexed.contains(c.name.as_str()),
            })
            .collect(),
        rows: t.row_estimate,
        indexes: t
            .indexes
            .iter()
            .map(|i| Index {
                name: i.name.clone(),
                definition: i.definition.clone(),
                unique: i.unique,
                primary: i.primary,
            })
            .collect(),
        constraints: t
            .constraints
            .iter()
            .map(|k| Constraint {
                name: k.name.clone(),
                kind: k.kind.clone(),
                definition: k.definition.clone(),
            })
            .collect(),
    }
}

/// Fake introspection results for tests (here and in the other ERD modules).
#[cfg(test)]
pub mod fixture {
    use crate::driver::{ColumnInfo, ConstraintInfo, IndexInfo, TableInfo};

    pub fn col(name: &str, ty: &str, nullable: bool, pk: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: ty.into(),
            nullable,
            is_pk: pk,
            ..Default::default()
        }
    }

    pub fn pk(name: &str, cols: &[&str]) -> ConstraintInfo {
        ConstraintInfo {
            name: name.into(),
            kind: "p".into(),
            definition: format!("PRIMARY KEY ({})", cols.join(", ")),
            columns: cols.iter().map(|c| (*c).into()).collect(),
            ..Default::default()
        }
    }

    pub fn unique(name: &str, cols: &[&str]) -> ConstraintInfo {
        ConstraintInfo {
            kind: "u".into(),
            definition: format!("UNIQUE ({})", cols.join(", ")),
            ..pk(name, cols)
        }
    }

    pub fn fk(
        name: &str,
        cols: &[&str],
        schema: &str,
        table: &str,
        refs: &[&str],
        del: &str,
    ) -> ConstraintInfo {
        ConstraintInfo {
            name: name.into(),
            kind: "f".into(),
            definition: format!(
                "FOREIGN KEY ({}) REFERENCES {table}({})",
                cols.join(", "),
                refs.join(", ")
            ),
            columns: cols.iter().map(|c| (*c).into()).collect(),
            ref_table: Some((schema.into(), table.into())),
            ref_columns: refs.iter().map(|c| (*c).into()).collect(),
            on_delete: del.into(),
            on_update: "a".into(),
        }
    }

    pub fn index(name: &str, cols: &[&str], unique: bool) -> IndexInfo {
        IndexInfo {
            name: name.into(),
            definition: format!("CREATE INDEX {name}"),
            unique,
            primary: false,
            columns: cols.iter().map(|c| (*c).into()).collect(),
        }
    }

    pub fn table(
        schema: &str,
        name: &str,
        columns: Vec<ColumnInfo>,
        constraints: Vec<ConstraintInfo>,
    ) -> TableInfo {
        TableInfo {
            schema: schema.into(),
            name: name.into(),
            kind: "TABLE".into(),
            columns,
            constraints,
            ..Default::default()
        }
    }

    /// The breakfast demo: menu ← orders (1:N), receipts ↔ orders (1:1),
    /// notes alone, and a table in another schema.
    pub fn breakfast() -> Vec<TableInfo> {
        vec![
            table(
                "public",
                "menu",
                vec![
                    col("id", "integer", false, true),
                    col("name", "text", false, false),
                ],
                vec![pk("menu_pkey", &["id"])],
            ),
            table(
                "public",
                "orders",
                vec![
                    col("id", "integer", false, true),
                    col("menu_id", "integer", true, false),
                    col("qty", "integer", false, false),
                ],
                vec![
                    pk("orders_pkey", &["id"]),
                    fk(
                        "orders_menu_id_fkey",
                        &["menu_id"],
                        "public",
                        "menu",
                        &["id"],
                        "c",
                    ),
                ],
            ),
            table(
                "public",
                "receipts",
                vec![
                    col("id", "integer", false, true),
                    col("order_id", "integer", false, false),
                ],
                vec![
                    pk("receipts_pkey", &["id"]),
                    unique("receipts_order_key", &["order_id"]),
                    fk(
                        "receipts_order_fkey",
                        &["order_id"],
                        "public",
                        "orders",
                        &["id"],
                        "a",
                    ),
                ],
            ),
            table(
                "public",
                "notes",
                vec![col("body", "text", true, false)],
                vec![],
            ),
            table(
                "audit",
                "log",
                vec![col("order_id", "integer", true, false)],
                vec![fk(
                    "log_order_fkey",
                    &["order_id"],
                    "public",
                    "orders",
                    &["id"],
                    "n",
                )],
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::*;
    use super::*;

    #[test]
    fn build_flags_keys_and_infers_cardinality() {
        let mut tables = breakfast();
        tables[1]
            .indexes
            .push(index("orders_menu_idx", &["menu_id"], false));
        let m = Model::build(&tables, Some("public"));
        assert_eq!(m.tables.len(), 4);
        assert_eq!(m.relations.len(), 2, "the audit FK leaves the schema");

        let orders = &m.tables[m.find("public.orders").unwrap()];
        let menu_id = orders.col("menu_id").unwrap();
        assert_eq!(menu_id.fk, Some(("public.menu".into(), "id".into())));
        assert!(menu_id.indexed && !menu_id.unique);
        assert!(orders.col("id").unwrap().pk);

        let r = m
            .relations
            .iter()
            .find(|r| r.name == "orders_menu_id_fkey")
            .unwrap();
        assert_eq!(r.cardinality, Cardinality::OneToMany);
        assert!(r.optional);
        assert_eq!(r.on_delete, "cascade");
        assert_eq!(r.label(&m), "orders.menu_id → menu.id (on delete cascade)");

        let r = m
            .relations
            .iter()
            .find(|r| r.name == "receipts_order_fkey")
            .unwrap();
        assert_eq!(r.cardinality, Cardinality::OneToOne, "unique FK = 1:1");
        assert!(!r.optional);
        assert_eq!(r.label(&m), "receipts.order_id → orders.id");
    }

    #[test]
    fn whole_database_keeps_cross_schema_keys() {
        let m = Model::build(&breakfast(), None);
        assert_eq!(m.tables.len(), 5);
        assert_eq!(m.relations.len(), 3);
        let r = m
            .relations
            .iter()
            .find(|r| r.name == "log_order_fkey")
            .unwrap();
        assert_eq!(r.on_delete, "set null");
    }

    #[test]
    fn focus_keeps_n_hop_neighbours_and_reindexes_relations() {
        let m = Model::build(&breakfast(), None);
        let one = m.focus("public.menu", 1).unwrap();
        let names: Vec<String> = one.tables.iter().map(Table::qualified).collect();
        assert_eq!(names, ["public.menu", "public.orders"]);
        assert_eq!(one.relations.len(), 1);
        let r = &one.relations[0];
        assert_eq!(one.tables[r.from].name, "orders");
        assert_eq!(one.tables[r.to].name, "menu");

        let two = m.focus("public.menu", 2).unwrap();
        assert_eq!(two.tables.len(), 4, "orders' neighbours join at 2 hops");
        assert_eq!(two.relations.len(), 3);
        assert!(m.focus("public.nope", 1).is_none());
    }
}
