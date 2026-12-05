//! W3a: a schema design document (the ERD's Design mode) and the diff
//! between the live schema and the design. Pure and tested; the canvas and
//! side pane edit a [`Design`], `ddl_gen` turns the [`Change`]s into SQL.
//!
//! Every table / column / index / FK has a stable `id`, so a rename in place
//! keeps its identity: tables and columns seeded from the database remember
//! their database name in `origin`, and the diff matches on that (falling
//! back to the name), which makes a rename a RENAME, not a drop + add.
//! Indexes and FKs are matched by what they do (columns, target, actions),
//! not by name, so engines that invent names (SQLite) do not churn.
//!
//! Saved as `<workspace>/erd/<name>.design.json`: versioned, plain structs
//! in declaration order (stable keys), vectors in user order.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use super::model::{Cardinality, Col, Model, Relation, Table};
use crate::driver::{Engine, TableInfo};

/// File format version of `.design.json`.
pub const VERSION: u32 = 1;

/// A portable column type; rendered per engine by [`PType::sql`]. A column's
/// `raw` text, when set, wins (types seeded from a database keep the
/// engine's own spelling so an untouched column never shows up as changed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PType {
    #[default]
    Integer,
    BigInt,
    SmallInt,
    /// Auto-increment integer (PG `serial`, MySQL `int auto_increment`,
    /// SQLite `integer primary key`).
    Serial,
    BigSerial,
    /// Precision, scale.
    Numeric(u32, u32),
    Real,
    Double,
    Boolean,
    Text,
    Varchar(u32),
    Char(u32),
    Date,
    Time,
    Timestamp,
    TimestampTz,
    Uuid,
    Json,
    Bytes,
    /// Whatever `raw` says.
    Custom,
}

impl PType {
    /// The choices of the type dropdown (parameters at their defaults).
    pub const MENU: [PType; 20] = [
        PType::Integer,
        PType::BigInt,
        PType::SmallInt,
        PType::Serial,
        PType::BigSerial,
        PType::Numeric(10, 2),
        PType::Real,
        PType::Double,
        PType::Boolean,
        PType::Text,
        PType::Varchar(255),
        PType::Char(2),
        PType::Date,
        PType::Time,
        PType::Timestamp,
        PType::TimestampTz,
        PType::Uuid,
        PType::Json,
        PType::Bytes,
        PType::Custom,
    ];

    /// Short engine-neutral name for the dropdown.
    pub fn label(self) -> String {
        match self {
            PType::Integer => "integer".into(),
            PType::BigInt => "bigint".into(),
            PType::SmallInt => "smallint".into(),
            PType::Serial => "serial".into(),
            PType::BigSerial => "bigserial".into(),
            PType::Numeric(p, s) => format!("numeric({p},{s})"),
            PType::Real => "real".into(),
            PType::Double => "double".into(),
            PType::Boolean => "boolean".into(),
            PType::Text => "text".into(),
            PType::Varchar(n) => format!("varchar({n})"),
            PType::Char(n) => format!("char({n})"),
            PType::Date => "date".into(),
            PType::Time => "time".into(),
            PType::Timestamp => "timestamp".into(),
            PType::TimestampTz => "timestamptz".into(),
            PType::Uuid => "uuid".into(),
            PType::Json => "json".into(),
            PType::Bytes => "bytes".into(),
            PType::Custom => "custom…".into(),
        }
    }

    /// The type as `engine` spells it (`Custom` gives an empty string).
    pub fn sql(self, engine: Engine) -> String {
        use Engine::*;
        let s = match (self, engine) {
            (PType::Integer, Mysql) => "int",
            (PType::Integer, _) => "integer",
            (PType::BigInt | PType::BigSerial, Sqlite) => "integer",
            (PType::BigInt, _) => "bigint",
            (PType::SmallInt, Sqlite) => "integer",
            (PType::SmallInt, _) => "smallint",
            (PType::Serial, Postgres) => "serial",
            (PType::Serial, Mysql) => "int",
            (PType::Serial, Sqlite) => "integer",
            (PType::BigSerial, Postgres) => "bigserial",
            (PType::BigSerial, _) => "bigint",
            (PType::Numeric(p, s), Mysql) => return format!("decimal({p},{s})"),
            (PType::Numeric(p, s), _) => return format!("numeric({p},{s})"),
            (PType::Real, Mysql) => "float",
            (PType::Real, _) => "real",
            (PType::Double, Postgres) => "double precision",
            (PType::Double, Mysql) => "double",
            (PType::Double, Sqlite) => "real",
            (PType::Boolean, _) => "boolean",
            (PType::Text, _) => "text",
            (PType::Varchar(n), _) => return format!("varchar({n})"),
            (PType::Char(n), _) => return format!("char({n})"),
            (PType::Date, _) => "date",
            (PType::Time, _) => "time",
            (PType::Timestamp, Mysql) => "datetime",
            (PType::Timestamp, _) => "timestamp",
            (PType::TimestampTz, Postgres) => "timestamptz",
            (PType::TimestampTz, Mysql) => "timestamp",
            (PType::TimestampTz, Sqlite) => "timestamp",
            (PType::Uuid, Postgres) => "uuid",
            (PType::Uuid, Mysql) => "char(36)",
            (PType::Uuid, Sqlite) => "text",
            (PType::Json, Postgres) => "jsonb",
            (PType::Json, Mysql) => "json",
            (PType::Json, Sqlite) => "text",
            (PType::Bytes, Postgres) => "bytea",
            (PType::Bytes, Mysql) => "blob",
            (PType::Bytes, Sqlite) => "blob",
            (PType::Custom, _) => "",
        };
        s.to_owned()
    }

    /// Auto-increment types.
    pub fn auto(self) -> bool {
        matches!(self, PType::Serial | PType::BigSerial)
    }

    /// Best guess for a type name a database reported (`Custom` when none).
    pub fn parse(raw: &str) -> PType {
        let t = norm_type(raw);
        let args = |t: &str| -> Vec<u32> {
            t.split_once('(')
                .map(|(_, a)| {
                    a.trim_end_matches(')')
                        .split(',')
                        .filter_map(|x| x.trim().parse().ok())
                        .collect()
                })
                .unwrap_or_default()
        };
        let base = t.split('(').next().unwrap_or("").trim();
        match base {
            "integer" | "int" | "mediumint" => PType::Integer,
            "bigint" => PType::BigInt,
            "smallint" | "tinyint" => PType::SmallInt,
            "serial" => PType::Serial,
            "bigserial" => PType::BigSerial,
            "numeric" => {
                let a = args(&t);
                PType::Numeric(
                    a.first().copied().unwrap_or(10),
                    a.get(1).copied().unwrap_or(0),
                )
            }
            "real" | "float" => PType::Real,
            "double" | "float8" | "doubleprecision" => PType::Double,
            "boolean" => PType::Boolean,
            "text" | "longtext" | "mediumtext" => PType::Text,
            "varchar" => PType::Varchar(args(&t).first().copied().unwrap_or(255)),
            "char" => PType::Char(args(&t).first().copied().unwrap_or(1)),
            "date" => PType::Date,
            "time" => PType::Time,
            "timestamp" | "datetime" => PType::Timestamp,
            "timestamptz" => PType::TimestampTz,
            "uuid" => PType::Uuid,
            "json" | "jsonb" => PType::Json,
            "bytea" | "blob" => PType::Bytes,
            _ => PType::Custom,
        }
    }
}

/// A type name in one spelling, for comparing (`character varying(20)` and
/// `varchar(20)` are the same; `int4` is `integer`).
pub fn norm_type(raw: &str) -> String {
    let mut t = raw.trim().to_ascii_lowercase();
    for (from, to) in [
        ("character varying", "varchar"),
        ("timestamp with time zone", "timestamptz"),
        ("timestamp without time zone", "timestamp"),
        ("time without time zone", "time"),
        ("double precision", "double"),
        ("character", "char"),
        ("decimal", "numeric"),
    ] {
        t = t.replace(from, to);
    }
    let t: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let t = t.replace(", ", ",").replace(" (", "(");
    match t.as_str() {
        "int" | "int4" => "integer".into(),
        "int8" => "bigint".into(),
        "int2" => "smallint".into(),
        "bool" => "boolean".into(),
        "float8" => "double".into(),
        "float4" => "real".into(),
        _ => t,
    }
}

/// `on delete` / `on update` rule of a foreign key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FkAction {
    #[default]
    NoAction,
    Restrict,
    Cascade,
    SetNull,
    SetDefault,
}

impl FkAction {
    pub const ALL: [FkAction; 5] = [
        FkAction::NoAction,
        FkAction::Restrict,
        FkAction::Cascade,
        FkAction::SetNull,
        FkAction::SetDefault,
    ];

    pub fn sql(self) -> &'static str {
        match self {
            FkAction::NoAction => "no action",
            FkAction::Restrict => "restrict",
            FkAction::Cascade => "cascade",
            FkAction::SetNull => "set null",
            FkAction::SetDefault => "set default",
        }
    }

    /// From the catalog's one-letter code (`pg_constraint.confdeltype`).
    pub fn from_code(code: &str) -> FkAction {
        match code {
            "r" => FkAction::Restrict,
            "c" => FkAction::Cascade,
            "n" => FkAction::SetNull,
            "d" => FkAction::SetDefault,
            _ => FkAction::NoAction,
        }
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct DColumn {
    pub id: u32,
    /// Name in the database this column was seeded from / applied to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    pub name: String,
    #[serde(rename = "type")]
    pub ty: PType,
    /// Engine type text; wins over `ty` when not empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub raw: String,
    pub nullable: bool,
    /// SQL expression, written as is (`0`, `'new'`, `now()`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub pk: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub unique: bool,
    /// Identity / auto_increment / rowid alias (besides serial types).
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Live schema only: the constraint / index behind `unique`.
    #[serde(skip)]
    pub unique_name: Option<String>,
}

impl DColumn {
    /// The column's type as `engine` spells it.
    pub fn type_sql(&self, engine: Engine) -> String {
        if !self.raw.trim().is_empty() {
            return self.raw.trim().to_owned();
        }
        match self.ty {
            PType::Custom => "text".into(),
            t => t.sql(engine),
        }
    }

    /// Auto-increment, by type or flag.
    pub fn is_auto(&self) -> bool {
        self.auto || (self.raw.is_empty() && self.ty.auto())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct DIndex {
    pub id: u32,
    pub name: String,
    /// Column ids of the owning table, in key order.
    pub columns: Vec<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub unique: bool,
    /// Live schema only: a UNIQUE constraint (dropped as a constraint).
    #[serde(skip)]
    pub constraint: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct DFk {
    pub id: u32,
    pub name: String,
    /// Column ids of the owning (referencing) table.
    pub columns: Vec<u32>,
    /// Table id of the referenced table.
    pub ref_table: u32,
    pub ref_columns: Vec<u32>,
    #[serde(default)]
    pub on_delete: FkAction,
    #[serde(default)]
    pub on_update: FkAction,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct DTable {
    pub id: u32,
    /// `schema.name` in the database this table was seeded from / applied to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    pub schema: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    pub columns: Vec<DColumn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub indexes: Vec<DIndex>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fks: Vec<DFk>,
    /// Card position on the canvas (top-left, world units).
    #[serde(default)]
    pub pos: [f32; 2],
    /// Live schema only: name of the primary key constraint.
    #[serde(skip)]
    pub pk_name: Option<String>,
}

impl DTable {
    pub fn qualified(&self) -> String {
        format!("{}.{}", self.schema, self.name)
    }

    pub fn col(&self, id: u32) -> Option<&DColumn> {
        self.columns.iter().find(|c| c.id == id)
    }

    pub fn col_mut(&mut self, id: u32) -> Option<&mut DColumn> {
        self.columns.iter_mut().find(|c| c.id == id)
    }

    fn col_names(&self, ids: &[u32]) -> Vec<String> {
        ids.iter()
            .filter_map(|i| self.col(*i).map(|c| c.name.clone()))
            .collect()
    }

    pub fn pk(&self) -> Vec<String> {
        self.columns
            .iter()
            .filter(|c| c.pk)
            .map(|c| c.name.clone())
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Design {
    pub version: u32,
    pub name: String,
    pub engine: Engine,
    /// Schema new tables go to.
    pub schema: String,
    pub tables: Vec<DTable>,
    /// `schema.name` of database tables this design owns: only these may be
    /// dropped by the diff (a blank design never drops anything it did not
    /// create or seed).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracked: Vec<String>,
    pub next_id: u32,
}

impl Design {
    pub fn new(name: &str, engine: Engine, schema: &str) -> Self {
        Self {
            version: VERSION,
            name: name.to_owned(),
            engine,
            schema: schema.to_owned(),
            tables: Vec::new(),
            tracked: Vec::new(),
            next_id: 1,
        }
    }

    pub fn fresh_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        let d: Design = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if d.version > VERSION {
            return Err(format!(
                "design file version {} is newer than this build ({VERSION})",
                d.version
            ));
        }
        Ok(d)
    }

    pub fn table(&self, id: u32) -> Option<&DTable> {
        self.tables.iter().find(|t| t.id == id)
    }

    pub fn table_mut(&mut self, id: u32) -> Option<&mut DTable> {
        self.tables.iter_mut().find(|t| t.id == id)
    }

    pub fn index_of(&self, id: u32) -> Option<usize> {
        self.tables.iter().position(|t| t.id == id)
    }

    /// The tables of `schema` (views left out) as a design: what the diff
    /// compares against, and the seed of "Design from current schema".
    /// Foreign keys to tables outside the schema are left out.
    pub fn from_schema(name: &str, engine: Engine, schema: &str, tables: &[TableInfo]) -> Self {
        let mut d = Design::new(name, engine, schema);
        let picked: Vec<&TableInfo> = tables
            .iter()
            .filter(|t| t.schema == schema && t.view_def.is_none() && t.kind.contains("TABLE"))
            .collect();
        let mut ids: HashMap<(String, String), u32> = HashMap::new();
        for t in &picked {
            let tid = d.fresh_id();
            ids.insert((t.schema.clone(), t.name.clone()), tid);
            let fk_names: BTreeSet<&str> = t
                .constraints
                .iter()
                .filter(|k| k.kind == "f")
                .map(|k| k.name.as_str())
                .collect();
            let mut unique_one: BTreeMap<&str, &str> = BTreeMap::new();
            let mut unique_constraints: BTreeSet<&str> = BTreeSet::new();
            for k in t.constraints.iter().filter(|k| k.kind == "u") {
                unique_constraints.insert(&k.name);
                if k.columns.len() == 1 {
                    unique_one.insert(&k.columns[0], &k.name);
                }
            }
            let mut table = DTable {
                id: tid,
                origin: Some(format!("{}.{}", t.schema, t.name)),
                schema: t.schema.clone(),
                name: t.name.clone(),
                comment: t.comment.clone(),
                pk_name: t
                    .constraints
                    .iter()
                    .find(|k| k.kind == "p")
                    .map(|k| k.name.clone()),
                ..Default::default()
            };
            for c in &t.columns {
                let id = d.fresh_id();
                let default = c
                    .default
                    .as_ref()
                    .map(|v| default_expr(engine, v))
                    .filter(|_| c.generated.is_empty());
                table.columns.push(DColumn {
                    id,
                    origin: Some(c.name.clone()),
                    name: c.name.clone(),
                    ty: PType::parse(&c.data_type),
                    raw: c.data_type.clone(),
                    nullable: c.nullable,
                    default,
                    pk: c.is_pk,
                    unique: unique_one.contains_key(c.name.as_str()),
                    auto: !c.identity.is_empty(),
                    comment: c.comment.clone(),
                    unique_name: unique_one.get(c.name.as_str()).map(|s| (*s).to_owned()),
                });
            }
            for i in &t.indexes {
                if i.primary
                    || i.columns.is_empty()
                    || fk_names.contains(i.name.as_str())
                    || (unique_constraints.contains(i.name.as_str()) && i.columns.len() == 1)
                {
                    continue;
                }
                let cols: Vec<u32> = i
                    .columns
                    .iter()
                    .filter_map(|n| table.columns.iter().find(|c| &c.name == n).map(|c| c.id))
                    .collect();
                if cols.len() != i.columns.len() {
                    continue;
                }
                let id = d.fresh_id();
                table.indexes.push(DIndex {
                    id,
                    name: i.name.clone(),
                    columns: cols,
                    unique: i.unique,
                    constraint: unique_constraints.contains(i.name.as_str())
                        || i.name.starts_with("sqlite_autoindex"),
                });
            }
            // A single-column UNIQUE index that is no constraint stays an
            // index; a column flagged unique by a constraint is not repeated.
            d.tables.push(table);
        }
        for (ti, t) in picked.iter().enumerate() {
            for k in t.constraints.iter().filter(|k| k.kind == "f") {
                let Some(rt) = &k.ref_table else { continue };
                let Some(&ref_id) = ids.get(rt) else { continue };
                let Some(rti) = d.index_of(ref_id) else {
                    continue;
                };
                let own = &d.tables[ti];
                let cols: Vec<u32> = k
                    .columns
                    .iter()
                    .filter_map(|n| own.columns.iter().find(|c| &c.name == n).map(|c| c.id))
                    .collect();
                let refs: Vec<u32> = k
                    .ref_columns
                    .iter()
                    .filter_map(|n| {
                        d.tables[rti]
                            .columns
                            .iter()
                            .find(|c| &c.name == n)
                            .map(|c| c.id)
                    })
                    .collect();
                if cols.is_empty() || cols.len() != k.columns.len() || refs.len() != cols.len() {
                    continue;
                }
                let id = d.fresh_id();
                d.tables[ti].fks.push(DFk {
                    id,
                    name: k.name.clone(),
                    columns: cols,
                    ref_table: ref_id,
                    ref_columns: refs,
                    on_delete: FkAction::from_code(&k.on_delete),
                    on_update: FkAction::from_code(&k.on_update),
                });
            }
        }
        d.tracked = d.tables.iter().map(DTable::qualified).collect();
        d
    }

    /// After the design was applied: the database now has every table and
    /// column under its design name.
    pub fn mark_applied(&mut self) {
        for t in &mut self.tables {
            t.origin = Some(t.qualified());
            for c in &mut t.columns {
                c.origin = Some(c.name.clone());
            }
        }
        self.tracked = self.tables.iter().map(DTable::qualified).collect();
    }

    /// A table name not used yet in the design's schema (`table`, `table_2`…).
    pub fn unique_table_name(&self, base: &str) -> String {
        let taken = |n: &str| self.tables.iter().any(|t| t.name == n);
        if !taken(base) {
            return base.to_owned();
        }
        (2..)
            .map(|i| format!("{base}_{i}"))
            .find(|n| !taken(n))
            .unwrap_or_default()
    }

    /// New table at `pos` with an `id` primary key; returns its id.
    pub fn add_table(&mut self, pos: [f32; 2]) -> u32 {
        let id = self.fresh_id();
        let cid = self.fresh_id();
        let name = self.unique_table_name("new_table");
        self.tables.push(DTable {
            id,
            schema: self.schema.clone(),
            name,
            columns: vec![DColumn {
                id: cid,
                name: "id".into(),
                ty: if self.engine == Engine::Sqlite {
                    PType::Integer
                } else {
                    PType::Serial
                },
                pk: true,
                ..Default::default()
            }],
            pos,
            ..Default::default()
        });
        id
    }

    /// New nullable text column at the end of table `tid`; returns its id.
    pub fn add_column(&mut self, tid: u32) -> Option<u32> {
        let id = self.fresh_id();
        let t = self.table_mut(tid)?;
        let taken = |n: &str| t.columns.iter().any(|c| c.name == n);
        let name = (1..)
            .map(|i| {
                if i == 1 {
                    "column".to_owned()
                } else {
                    format!("column_{i}")
                }
            })
            .find(|n| !taken(n))
            .unwrap_or_default();
        t.columns.push(DColumn {
            id,
            name,
            ty: PType::Text,
            nullable: true,
            ..Default::default()
        });
        Some(id)
    }

    /// Remove a table and every FK pointing at it.
    pub fn remove_table(&mut self, tid: u32) {
        self.tables.retain(|t| t.id != tid);
        for t in &mut self.tables {
            t.fks.retain(|f| f.ref_table != tid);
        }
    }

    /// Remove a column and the indexes / FKs that use it.
    pub fn remove_column(&mut self, tid: u32, cid: u32) {
        if let Some(t) = self.table_mut(tid) {
            t.columns.retain(|c| c.id != cid);
            t.indexes.retain(|i| !i.columns.contains(&cid));
            t.fks.retain(|f| !f.columns.contains(&cid));
        }
        for t in &mut self.tables {
            t.fks
                .retain(|f| !(f.ref_table == tid && f.ref_columns.contains(&cid)));
        }
    }

    /// FK `from_table.from_col → to_table.to_col`, named like PostgreSQL
    /// names them (`orders_customer_id_fkey`). Returns its id.
    pub fn add_fk(&mut self, from: (u32, u32), to: (u32, u32)) -> Option<u32> {
        let id = self.fresh_id();
        let t = self.table(from.0)?;
        let col = t.col(from.1)?.name.clone();
        self.table(to.0)?.col(to.1)?;
        let base = format!("{}_{}_fkey", t.name, col);
        let taken: BTreeSet<String> = self
            .tables
            .iter()
            .flat_map(|t| t.fks.iter().map(|f| f.name.clone()))
            .collect();
        let name = if taken.contains(&base) {
            (2..)
                .map(|i| format!("{base}{i}"))
                .find(|n| !taken.contains(n))
                .unwrap_or_default()
        } else {
            base
        };
        self.table_mut(from.0)?.fks.push(DFk {
            id,
            name,
            columns: vec![from.1],
            ref_table: to.0,
            ref_columns: vec![to.1],
            ..Default::default()
        });
        Some(id)
    }

    /// The design as the ERD model the canvas draws (indexed like `tables`).
    pub fn to_model(&self) -> Model {
        let mut m = Model::default();
        for t in &self.tables {
            let fk_cols: BTreeMap<u32, (String, String)> = t
                .fks
                .iter()
                .flat_map(|f| {
                    let rt = self.table(f.ref_table);
                    f.columns
                        .iter()
                        .zip(&f.ref_columns)
                        .filter_map(move |(c, rc)| {
                            let rt = rt?;
                            Some((*c, (rt.qualified(), rt.col(*rc)?.name.clone())))
                        })
                })
                .collect();
            let indexed: BTreeSet<u32> = t
                .indexes
                .iter()
                .filter_map(|i| i.columns.first().copied())
                .collect();
            m.tables.push(Table {
                schema: t.schema.clone(),
                name: t.name.clone(),
                kind: "TABLE".into(),
                comment: t.comment.clone(),
                columns: t
                    .columns
                    .iter()
                    .map(|c| Col {
                        name: c.name.clone(),
                        data_type: c.type_sql(self.engine),
                        nullable: c.nullable,
                        pk: c.pk,
                        fk: fk_cols.get(&c.id).cloned(),
                        unique: c.unique,
                        indexed: indexed.contains(&c.id),
                    })
                    .collect(),
                ..Default::default()
            });
        }
        for (from, t) in self.tables.iter().enumerate() {
            for f in &t.fks {
                let Some(to) = self.index_of(f.ref_table) else {
                    continue;
                };
                let cols: Vec<&DColumn> = f.columns.iter().filter_map(|c| t.col(*c)).collect();
                let single_unique = cols.len() == 1
                    && (cols[0].unique || {
                        let pk = t.pk();
                        pk.len() == 1 && pk[0] == cols[0].name
                    });
                m.relations.push(Relation {
                    name: f.name.clone(),
                    from,
                    from_cols: t.col_names(&f.columns),
                    to,
                    to_cols: self.tables[to].col_names(&f.ref_columns),
                    cardinality: if single_unique {
                        Cardinality::OneToOne
                    } else {
                        Cardinality::OneToMany
                    },
                    optional: cols.iter().all(|c| c.nullable),
                    on_delete: f.on_delete.sql().to_owned(),
                    on_update: f.on_update.sql().to_owned(),
                });
            }
        }
        m
    }
}

/// A default as an SQL expression. MySQL's catalog stores string defaults
/// without quotes (`new`); everything else already is an expression.
fn default_expr(engine: Engine, v: &str) -> String {
    if engine != Engine::Mysql {
        return v.to_owned();
    }
    let t = v.trim();
    let upper = t.to_ascii_uppercase();
    let expr = t.parse::<f64>().is_ok()
        || upper == "NULL"
        || upper.starts_with("CURRENT_TIMESTAMP")
        || upper.starts_with("NOW(")
        || t.starts_with('(')
        || t.starts_with('\'');
    if expr {
        t.to_owned()
    } else {
        format!("'{}'", t.replace('\\', "\\\\").replace('\'', "''"))
    }
}

// ------------------------------------------------------------------ diff

/// A table by its (current) name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableRef {
    pub schema: String,
    pub name: String,
}

impl TableRef {
    fn of(t: &DTable) -> Self {
        Self {
            schema: t.schema.clone(),
            name: t.name.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct FkDef {
    pub name: String,
    pub columns: Vec<String>,
    pub ref_table: TableRef,
    pub ref_columns: Vec<String>,
    pub on_delete: FkAction,
    pub on_update: FkAction,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IndexDef {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewTable {
    pub table: TableRef,
    pub columns: Vec<DColumn>,
    pub pk: Vec<String>,
    /// FKs to tables that exist by the time this one is created.
    pub fks: Vec<FkDef>,
    pub indexes: Vec<IndexDef>,
    pub comment: Option<String>,
}

/// One schema change, in the order the statements must run.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    CreateTable(NewTable),
    DropTable(TableRef),
    RenameTable {
        table: TableRef,
        to: String,
    },
    AddColumn {
        table: TableRef,
        column: DColumn,
    },
    DropColumn {
        table: TableRef,
        column: String,
    },
    RenameColumn {
        table: TableRef,
        from: String,
        to: String,
    },
    /// Type / nullability / default / unique / comment of `new.name` changed.
    AlterColumn {
        table: TableRef,
        old: DColumn,
        new: DColumn,
    },
    SetPrimaryKey {
        table: TableRef,
        /// Constraint name of the old key (PostgreSQL drops it by name).
        old_name: Option<String>,
        old: Vec<String>,
        new: Vec<String>,
    },
    AddIndex {
        table: TableRef,
        index: IndexDef,
    },
    DropIndex {
        table: TableRef,
        name: String,
        /// A UNIQUE constraint, not a plain index.
        constraint: bool,
    },
    AddFk {
        table: TableRef,
        fk: FkDef,
    },
    DropFk {
        table: TableRef,
        name: String,
    },
    TableComment {
        table: TableRef,
        comment: Option<String>,
    },
}

impl Change {
    /// Short label for the pending list (`+ table orders`).
    pub fn label(&self) -> String {
        match self {
            Change::CreateTable(n) => format!("+ table {}", n.table.name),
            Change::DropTable(t) => format!("− table {}", t.name),
            Change::RenameTable { table, to } => format!("rename {} → {to}", table.name),
            Change::AddColumn { table, column } => format!("+ {}.{}", table.name, column.name),
            Change::DropColumn { table, column } => format!("− {}.{column}", table.name),
            Change::RenameColumn { table, from, to } => {
                format!("rename {}.{from} → {to}", table.name)
            }
            Change::AlterColumn { table, new, .. } => format!("~ {}.{}", table.name, new.name),
            Change::SetPrimaryKey { table, .. } => format!("~ {} primary key", table.name),
            Change::AddIndex { index, .. } => format!("+ index {}", index.name),
            Change::DropIndex { name, .. } => format!("− index {name}"),
            Change::AddFk { fk, .. } => format!("+ fk {}", fk.name),
            Change::DropFk { name, .. } => format!("− fk {name}"),
            Change::TableComment { table, .. } => format!("~ {} comment", table.name),
        }
    }
}

/// What the design changes in `current` (both built by [`Design`]; the
/// current one usually by [`Design::from_schema`]), ordered by dependency:
/// FK / index drops, table drops (children first), renames, column changes,
/// new tables (parents first), new indexes, new FKs.
pub fn diff(current: &Design, design: &Design) -> Vec<Change> {
    // ---- match tables: origin first, then the same name
    let mut t_match: HashMap<u32, usize> = HashMap::new(); // design id → current index
    let mut claimed: BTreeSet<usize> = BTreeSet::new();
    for t in &design.tables {
        if let Some(o) = &t.origin
            && let Some(ci) = current.tables.iter().position(|c| &c.qualified() == o)
            && !claimed.contains(&ci)
        {
            t_match.insert(t.id, ci);
            claimed.insert(ci);
        }
    }
    for t in &design.tables {
        if t_match.contains_key(&t.id) {
            continue;
        }
        if let Some(ci) = current
            .tables
            .iter()
            .enumerate()
            .position(|(i, c)| !claimed.contains(&i) && c.qualified() == t.qualified())
        {
            t_match.insert(t.id, ci);
            claimed.insert(ci);
        }
    }
    // current table id → design table id
    let cur_to_design: HashMap<u32, u32> = t_match
        .iter()
        .map(|(d, &ci)| (current.tables[ci].id, *d))
        .collect();
    // column matches per design table: current column id → design column id
    let mut c_match: HashMap<u32, HashMap<u32, u32>> = HashMap::new();
    for t in &design.tables {
        let Some(&ci) = t_match.get(&t.id) else {
            continue;
        };
        let cur = &current.tables[ci];
        let mut m: HashMap<u32, u32> = HashMap::new();
        let mut used: BTreeSet<u32> = BTreeSet::new();
        for c in &t.columns {
            if let Some(o) = &c.origin
                && let Some(x) = cur.columns.iter().find(|x| &x.name == o)
                && used.insert(x.id)
            {
                m.insert(x.id, c.id);
            }
        }
        for c in &t.columns {
            if m.values().any(|v| *v == c.id) {
                continue;
            }
            if let Some(x) = cur
                .columns
                .iter()
                .find(|x| !used.contains(&x.id) && x.name == c.name)
            {
                used.insert(x.id);
                m.insert(x.id, c.id);
            }
        }
        c_match.insert(t.id, m);
    }

    let mut drop_fk = Vec::new();
    let mut drop_idx = Vec::new();
    let mut renames_t = Vec::new();
    let mut col_changes = Vec::new();
    let mut add_idx = Vec::new();
    let mut add_fk = Vec::new();

    // An FK by meaning: columns, target, rules (names do not count).
    let fk_sig = |f: &DFk| -> (Vec<u32>, u32, Vec<u32>, FkAction, FkAction) {
        (
            f.columns.clone(),
            f.ref_table,
            f.ref_columns.clone(),
            f.on_delete,
            f.on_update,
        )
    };
    for t in &design.tables {
        let Some(&ci) = t_match.get(&t.id) else {
            continue;
        };
        let cur = &current.tables[ci];
        let cm = &c_match[&t.id];
        let new_ref = TableRef::of(t);
        let old_ref = TableRef::of(cur);

        // FKs: a current FK whose meaning is unchanged stays.
        let mut kept: BTreeSet<u32> = BTreeSet::new();
        for f in &cur.fks {
            let translated = (|| {
                let cols: Option<Vec<u32>> = f.columns.iter().map(|c| cm.get(c).copied()).collect();
                let rt = *cur_to_design.get(&f.ref_table)?;
                let rcm = c_match.get(&rt)?;
                let refs: Option<Vec<u32>> =
                    f.ref_columns.iter().map(|c| rcm.get(c).copied()).collect();
                Some((cols?, rt, refs?, f.on_delete, f.on_update))
            })();
            let same = translated.and_then(|sig| {
                t.fks
                    .iter()
                    .find(|df| !kept.contains(&df.id) && fk_sig(df) == sig)
            });
            match same {
                Some(df) => {
                    kept.insert(df.id);
                }
                None => drop_fk.push(Change::DropFk {
                    table: old_ref.clone(),
                    name: f.name.clone(),
                }),
            }
        }
        for f in t.fks.iter().filter(|f| !kept.contains(&f.id)) {
            if let Some(fk) = fk_def(design, t, f) {
                add_fk.push(Change::AddFk {
                    table: new_ref.clone(),
                    fk,
                });
            }
        }

        // Indexes, the same way.
        let mut kept_i: BTreeSet<u32> = BTreeSet::new();
        for i in &cur.indexes {
            let cols: Option<Vec<u32>> = i.columns.iter().map(|c| cm.get(c).copied()).collect();
            let same = cols.and_then(|cols| {
                t.indexes.iter().find(|di| {
                    !kept_i.contains(&di.id) && di.columns == cols && di.unique == i.unique
                })
            });
            match same {
                Some(di) => {
                    kept_i.insert(di.id);
                }
                None => drop_idx.push(Change::DropIndex {
                    table: old_ref.clone(),
                    name: i.name.clone(),
                    constraint: i.constraint,
                }),
            }
        }
        for i in t.indexes.iter().filter(|i| !kept_i.contains(&i.id)) {
            add_idx.push(Change::AddIndex {
                table: new_ref.clone(),
                index: IndexDef {
                    name: i.name.clone(),
                    columns: t.col_names(&i.columns),
                    unique: i.unique,
                },
            });
        }

        if cur.name != t.name {
            renames_t.push(Change::RenameTable {
                table: old_ref.clone(),
                to: t.name.clone(),
            });
        }

        // Columns: renames, drops, adds, alters.
        let design_to_cur: HashMap<u32, u32> = cm.iter().map(|(c, d)| (*d, *c)).collect();
        let mut renames = Vec::new();
        let mut drops = Vec::new();
        let mut adds = Vec::new();
        let mut alters = Vec::new();
        for c in &cur.columns {
            if !cm.contains_key(&c.id) {
                drops.push(Change::DropColumn {
                    table: new_ref.clone(),
                    column: c.name.clone(),
                });
            }
        }
        for c in &t.columns {
            match design_to_cur.get(&c.id).and_then(|x| cur.col(*x)) {
                None => adds.push(Change::AddColumn {
                    table: new_ref.clone(),
                    column: c.clone(),
                }),
                Some(old) => {
                    if old.name != c.name {
                        renames.push(Change::RenameColumn {
                            table: new_ref.clone(),
                            from: old.name.clone(),
                            to: c.name.clone(),
                        });
                    }
                    if column_changed(design.engine, old, c) {
                        alters.push(Change::AlterColumn {
                            table: new_ref.clone(),
                            old: old.clone(),
                            new: c.clone(),
                        });
                    }
                }
            }
        }
        col_changes.extend(renames);
        col_changes.extend(drops);
        col_changes.extend(adds);
        col_changes.extend(alters);
        let old_pk: Vec<String> = cur
            .columns
            .iter()
            .filter(|c| c.pk)
            .map(|c| {
                cm.get(&c.id)
                    .and_then(|d| t.col(*d))
                    .map(|d| d.name.clone())
                    .unwrap_or_else(|| c.name.clone())
            })
            .collect();
        let new_pk = t.pk();
        if old_pk != new_pk {
            col_changes.push(Change::SetPrimaryKey {
                table: new_ref.clone(),
                old_name: cur.pk_name.clone(),
                old: old_pk,
                new: new_pk,
            });
        }
        if norm_opt(&cur.comment) != norm_opt(&t.comment) {
            col_changes.push(Change::TableComment {
                table: new_ref.clone(),
                comment: t.comment.clone().filter(|s| !s.trim().is_empty()),
            });
        }
    }

    // ---- dropped tables (only those the design owns), children first
    let dropped: Vec<usize> = (0..current.tables.len())
        .filter(|i| {
            !claimed.contains(i) && design.tracked.contains(&current.tables[*i].qualified())
        })
        .collect();
    let mut drop_t: Vec<Change> = Vec::new();
    {
        let ids: Vec<u32> = dropped.iter().map(|&i| current.tables[i].id).collect();
        let order = parents_first(&ids, |id| {
            current
                .table(id)
                .map(|t| t.fks.iter().map(|f| f.ref_table).collect())
                .unwrap_or_default()
        });
        for id in order.into_iter().rev() {
            if let Some(t) = current.table(id) {
                drop_t.push(Change::DropTable(TableRef::of(t)));
            }
        }
    }

    // ---- new tables, parents first; FKs to later tables become ALTERs
    let new_ids: Vec<u32> = design
        .tables
        .iter()
        .filter(|t| !t_match.contains_key(&t.id))
        .map(|t| t.id)
        .collect();
    let order = parents_first(&new_ids, |id| {
        design
            .table(id)
            .map(|t| t.fks.iter().map(|f| f.ref_table).collect())
            .unwrap_or_default()
    });
    let mut created: BTreeSet<u32> = BTreeSet::new();
    let mut creates = Vec::new();
    let mut late_fk = Vec::new();
    for id in order {
        let Some(t) = design.table(id) else { continue };
        created.insert(id);
        let mut fks = Vec::new();
        for f in &t.fks {
            let Some(def) = fk_def(design, t, f) else {
                continue;
            };
            let ready = t_match.contains_key(&f.ref_table) || created.contains(&f.ref_table);
            if ready {
                fks.push(def);
            } else {
                late_fk.push(Change::AddFk {
                    table: TableRef::of(t),
                    fk: def,
                });
            }
        }
        creates.push(Change::CreateTable(NewTable {
            table: TableRef::of(t),
            columns: t.columns.clone(),
            pk: t.pk(),
            fks,
            indexes: t
                .indexes
                .iter()
                .map(|i| IndexDef {
                    name: i.name.clone(),
                    columns: t.col_names(&i.columns),
                    unique: i.unique,
                })
                .collect(),
            comment: t.comment.clone().filter(|s| !s.trim().is_empty()),
        }));
    }

    let mut out = Vec::new();
    out.extend(drop_fk);
    out.extend(drop_idx);
    out.extend(drop_t);
    out.extend(renames_t);
    out.extend(col_changes);
    out.extend(creates);
    out.extend(add_idx);
    out.extend(add_fk);
    out.extend(late_fk);
    out
}

fn fk_def(design: &Design, t: &DTable, f: &DFk) -> Option<FkDef> {
    let rt = design.table(f.ref_table)?;
    let columns = t.col_names(&f.columns);
    let ref_columns = rt.col_names(&f.ref_columns);
    if columns.is_empty() || columns.len() != ref_columns.len() {
        return None;
    }
    Some(FkDef {
        name: f.name.clone(),
        columns,
        ref_table: TableRef::of(rt),
        ref_columns,
        on_delete: f.on_delete,
        on_update: f.on_update,
    })
}

fn norm_opt(s: &Option<String>) -> Option<String> {
    s.as_ref()
        .map(|x| x.trim().to_owned())
        .filter(|x| !x.is_empty())
}

/// A column's type and default as the database will report them: a
/// `serial` is an integer whose default is a sequence (PG) / auto increment.
pub fn effective(engine: Engine, c: &DColumn) -> (String, Option<String>) {
    let serial = c.raw.trim().is_empty() && c.ty.auto();
    let ty = if serial {
        let base = if c.ty == PType::BigSerial {
            PType::BigInt
        } else {
            PType::Integer
        };
        norm_type(&base.sql(engine))
    } else {
        norm_type(&c.type_sql(engine))
    };
    let default = norm_opt(&c.default)
        .filter(|d| !d.starts_with("nextval("))
        .map(|d| norm_default(&d));
    (ty, if serial { None } else { default })
}

/// `'new'::text` → `'new'`, `(0)` → `0`: PostgreSQL / SQLite echo
/// defaults with casts and parentheses.
pub fn norm_default(d: &str) -> String {
    let mut t = d.trim().to_owned();
    loop {
        let before = t.clone();
        if t.starts_with('(') && t.ends_with(')') && t.matches('(').count() == 1 {
            t = t[1..t.len() - 1].trim().to_owned();
        }
        if let Some(i) = t.rfind("::")
            && !t[i..].contains('\'')
        {
            t = t[..i].trim().to_owned();
        }
        if t == before {
            return t.to_ascii_lowercase();
        }
    }
}

/// Did anything but the name / PK flag of a column change?
pub fn column_changed(engine: Engine, old: &DColumn, new: &DColumn) -> bool {
    effective(engine, old) != effective(engine, new)
        || old.nullable != new.nullable
        || old.unique != new.unique
        || norm_opt(&old.comment) != norm_opt(&new.comment)
}

/// `ids` ordered so a table comes after the tables it references (Kahn,
/// stable on the given order; a cycle is broken at its first table).
fn parents_first(ids: &[u32], refs: impl Fn(u32) -> Vec<u32>) -> Vec<u32> {
    let set: BTreeSet<u32> = ids.iter().copied().collect();
    let mut done: BTreeSet<u32> = BTreeSet::new();
    let mut out = Vec::new();
    loop {
        let next = ids.iter().copied().find(|id| {
            !done.contains(id)
                && refs(*id)
                    .into_iter()
                    .all(|r| r == *id || !set.contains(&r) || done.contains(&r))
        });
        match next {
            Some(id) => {
                done.insert(id);
                out.push(id);
            }
            // A cycle: break it at the first table left, then go on.
            None => match ids.iter().copied().find(|id| !done.contains(id)) {
                Some(id) => {
                    done.insert(id);
                    out.push(id);
                }
                None => break,
            },
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::driver::{ColumnInfo, ConstraintInfo, IndexInfo};

    fn col(name: &str, ty: &str, nullable: bool, pk: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: ty.into(),
            nullable,
            is_pk: pk,
            ..Default::default()
        }
    }

    /// `customers` ← `orders` (orders.customer_id → customers.id).
    pub(crate) fn shop() -> Vec<TableInfo> {
        vec![
            TableInfo {
                schema: "shop".into(),
                name: "customers".into(),
                kind: "TABLE".into(),
                columns: vec![
                    col("id", "integer", false, true),
                    col("email", "text", false, false),
                ],
                constraints: vec![
                    ConstraintInfo {
                        name: "customers_pkey".into(),
                        kind: "p".into(),
                        columns: vec!["id".into()],
                        ..Default::default()
                    },
                    ConstraintInfo {
                        name: "customers_email_key".into(),
                        kind: "u".into(),
                        columns: vec!["email".into()],
                        ..Default::default()
                    },
                ],
                indexes: vec![
                    IndexInfo {
                        name: "customers_pkey".into(),
                        primary: true,
                        unique: true,
                        columns: vec!["id".into()],
                        ..Default::default()
                    },
                    IndexInfo {
                        name: "customers_email_key".into(),
                        unique: true,
                        columns: vec!["email".into()],
                        ..Default::default()
                    },
                ],
                ..Default::default()
            },
            TableInfo {
                schema: "shop".into(),
                name: "orders".into(),
                kind: "TABLE".into(),
                columns: vec![
                    col("id", "integer", false, true),
                    col("customer_id", "integer", false, false),
                    col("status", "text", false, false),
                ],
                constraints: vec![
                    ConstraintInfo {
                        name: "orders_pkey".into(),
                        kind: "p".into(),
                        columns: vec!["id".into()],
                        ..Default::default()
                    },
                    ConstraintInfo {
                        name: "orders_customer_id_fkey".into(),
                        kind: "f".into(),
                        columns: vec!["customer_id".into()],
                        ref_table: Some(("shop".into(), "customers".into())),
                        ref_columns: vec!["id".into()],
                        on_delete: "r".into(),
                        on_update: "a".into(),
                        ..Default::default()
                    },
                ],
                indexes: vec![IndexInfo {
                    name: "orders_customer_idx".into(),
                    columns: vec!["customer_id".into()],
                    ..Default::default()
                }],
                ..Default::default()
            },
            TableInfo {
                schema: "public".into(),
                name: "elsewhere".into(),
                kind: "TABLE".into(),
                columns: vec![col("id", "integer", false, true)],
                ..Default::default()
            },
        ]
    }

    fn seeded() -> (Design, Design) {
        let cur = Design::from_schema("shop", Engine::Postgres, "shop", &shop());
        (cur.clone(), cur)
    }

    fn tid(d: &Design, name: &str) -> u32 {
        d.tables.iter().find(|t| t.name == name).unwrap().id
    }

    fn cid(d: &Design, t: &str, c: &str) -> u32 {
        let t = d.tables.iter().find(|x| x.name == t).unwrap();
        t.columns.iter().find(|x| x.name == c).unwrap().id
    }

    #[test]
    fn from_schema_keeps_one_schema_keys_and_fks() {
        let (d, _) = seeded();
        assert_eq!(d.tables.len(), 2, "public.elsewhere is left out");
        let c = &d.tables[0];
        assert!(c.columns[0].pk);
        assert!(c.columns[1].unique, "single-column UNIQUE becomes a flag");
        assert!(c.indexes.is_empty(), "constraint indexes are not repeated");
        let o = &d.tables[1];
        assert_eq!(o.fks.len(), 1);
        assert_eq!(o.fks[0].on_delete, FkAction::Restrict);
        assert_eq!(o.indexes.len(), 1);
        assert_eq!(d.tracked, vec!["shop.customers", "shop.orders"]);
    }

    #[test]
    fn json_round_trip_is_stable_and_versioned() {
        let (mut d, _) = seeded();
        d.tables[0].pos = [40.0, 80.0];
        let text = d.to_json();
        assert!(text.contains("\"version\": 1"));
        let back = Design::from_json(&text).unwrap();
        // Live-only fields (`pk_name`, `unique_name`) are not saved.
        let mut expect = d.clone();
        for t in &mut expect.tables {
            t.pk_name = None;
            for c in &mut t.columns {
                c.unique_name = None;
            }
        }
        assert_eq!(back, expect);
        assert_eq!(back.to_json(), text, "same text twice: stable key order");
        // Keys come in declaration order.
        let v = text.find("\"version\"").unwrap();
        let n = text.find("\"name\"").unwrap();
        let t = text.find("\"tables\"").unwrap();
        assert!(v < n && n < t);
        let newer = text.replacen("\"version\": 1", "\"version\": 99", 1);
        assert!(Design::from_json(&newer).is_err());
    }

    #[test]
    fn untouched_design_has_no_changes() {
        let (cur, d) = seeded();
        assert!(diff(&cur, &d).is_empty());
    }

    #[test]
    fn rename_in_place_is_a_rename_not_drop_and_add() {
        let (cur, mut d) = seeded();
        let o = tid(&d, "orders");
        let c = cid(&d, "orders", "status");
        d.table_mut(o).unwrap().col_mut(c).unwrap().name = "state".into();
        let ch = diff(&cur, &d);
        assert_eq!(
            ch,
            vec![Change::RenameColumn {
                table: TableRef {
                    schema: "shop".into(),
                    name: "orders".into()
                },
                from: "status".into(),
                to: "state".into()
            }]
        );
        // Renaming the FK column keeps the FK (matched by meaning).
        let fc = cid(&d, "orders", "customer_id");
        d.table_mut(o).unwrap().col_mut(fc).unwrap().name = "buyer_id".into();
        let ch = diff(&cur, &d);
        assert_eq!(ch.len(), 2);
        assert!(ch.iter().all(|c| matches!(c, Change::RenameColumn { .. })));
    }

    #[test]
    fn table_rename_add_drop_and_alter_columns() {
        let (cur, mut d) = seeded();
        let o = tid(&d, "orders");
        let t = d.table_mut(o).unwrap();
        t.name = "purchases".into();
        let status = t.columns.iter_mut().find(|c| c.name == "status").unwrap();
        status.raw.clear();
        status.ty = PType::Varchar(20);
        status.default = Some("'new'".into());
        let new_col = d.add_column(o).unwrap();
        let c = cid(&d, "customers", "email");
        let cu = tid(&d, "customers");
        d.remove_column(cu, c);
        let ch = diff(&cur, &d);
        let labels: Vec<String> = ch.iter().map(Change::label).collect();
        assert_eq!(
            labels,
            vec![
                "rename orders → purchases",
                "− customers.email",
                "+ purchases.column",
                "~ purchases.status",
            ],
            "{ch:#?}"
        );
        assert!(d.table(o).unwrap().col(new_col).is_some());
    }

    #[test]
    fn fk_and_index_changes_drop_then_add() {
        let (cur, mut d) = seeded();
        let o = tid(&d, "orders");
        let t = d.table_mut(o).unwrap();
        t.fks[0].on_delete = FkAction::Cascade;
        t.indexes.clear();
        let ch = diff(&cur, &d);
        let labels: Vec<String> = ch.iter().map(Change::label).collect();
        assert_eq!(
            labels,
            vec![
                "− fk orders_customer_id_fkey",
                "− index orders_customer_idx",
                "+ fk orders_customer_id_fkey",
            ]
        );
    }

    #[test]
    fn dropping_tables_only_touches_tracked_ones_children_first() {
        let (cur, mut d) = seeded();
        let cu = tid(&d, "customers");
        let o = tid(&d, "orders");
        d.remove_table(cu);
        d.remove_table(o);
        let labels: Vec<String> = diff(&cur, &d).iter().map(Change::label).collect();
        assert_eq!(labels, vec!["− table orders", "− table customers"]);
        // A blank design over the same schema drops nothing.
        let blank = Design::new("x", Engine::Postgres, "shop");
        assert!(diff(&cur, &blank).is_empty());
    }

    /// a ← b ← c, listed child first in the design.
    pub(crate) fn chain() -> Design {
        let mut d = Design::new("chain", Engine::Postgres, "app");
        let c = d.add_table([0.0, 0.0]);
        let b = d.add_table([0.0, 0.0]);
        let a = d.add_table([0.0, 0.0]);
        for (id, n) in [(a, "a"), (b, "b"), (c, "c")] {
            d.table_mut(id).unwrap().name = n.into();
        }
        let bcol = d.add_column(b).unwrap();
        let ccol = d.add_column(c).unwrap();
        let a_id = d.table(a).unwrap().columns[0].id;
        let b_id = d.table(b).unwrap().columns[0].id;
        d.add_fk((b, bcol), (a, a_id)).unwrap();
        d.add_fk((c, ccol), (b, b_id)).unwrap();
        d
    }

    #[test]
    fn new_tables_come_parents_first_and_drops_reverse() {
        let d = chain();
        let empty = Design::new("now", Engine::Postgres, "app");
        let labels: Vec<String> = diff(&empty, &d).iter().map(Change::label).collect();
        assert_eq!(labels, vec!["+ table a", "+ table b", "+ table c"]);
        // Inline FKs: every parent exists by then, nothing deferred.
        assert!(diff(&empty, &d).iter().all(|c| match c {
            Change::CreateTable(n) => n.fks.len() == usize::from(n.table.name != "a"),
            _ => false,
        }));
        // Applied, then all removed: children first.
        let mut applied = d.clone();
        applied.mark_applied();
        let mut gone = applied.clone();
        gone.tables.clear();
        let labels: Vec<String> = diff(&applied, &gone).iter().map(Change::label).collect();
        assert_eq!(labels, vec!["− table c", "− table b", "− table a"]);
    }

    #[test]
    fn fk_cycle_defers_the_back_edge() {
        let mut d = chain();
        let a = tid(&d, "a");
        let c = tid(&d, "c");
        let acol = d.add_column(a).unwrap();
        let c_id = d.table(c).unwrap().columns[0].id;
        d.add_fk((a, acol), (c, c_id)).unwrap();
        let empty = Design::new("now", Engine::Postgres, "app");
        let ch = diff(&empty, &d);
        let creates = ch
            .iter()
            .filter(|c| matches!(c, Change::CreateTable(_)))
            .count();
        assert_eq!(creates, 3);
        assert!(matches!(ch.last(), Some(Change::AddFk { .. })));
    }

    #[test]
    fn type_spellings_compare_equal() {
        assert_eq!(norm_type("character varying(20)"), norm_type("varchar(20)"));
        assert_eq!(norm_type("int4"), "integer");
        assert_eq!(norm_type("numeric(10, 2)"), "numeric(10,2)");
        assert_eq!(norm_type("timestamp with time zone"), "timestamptz");
        assert_eq!(PType::parse("character varying(40)"), PType::Varchar(40));
        assert_eq!(PType::parse("numeric(10,2)"), PType::Numeric(10, 2));
        assert_eq!(PType::parse("tsvector"), PType::Custom);
    }

    #[test]
    fn serial_and_echoed_defaults_compare_equal() {
        let design = DColumn {
            name: "id".into(),
            ty: PType::Serial,
            ..Default::default()
        };
        let live = DColumn {
            name: "id".into(),
            raw: "integer".into(),
            default: Some("nextval('t_id_seq'::regclass)".into()),
            ..Default::default()
        };
        assert!(!column_changed(Engine::Postgres, &live, &design));
        assert_eq!(norm_default("'new'::text"), "'new'");
        assert_eq!(norm_default("(0)"), "0");
        assert_eq!(norm_default("now()"), "now()");
        assert_eq!(norm_default("'a::b'"), "'a::b'");
    }

    #[test]
    fn mysql_string_defaults_become_literals() {
        assert_eq!(default_expr(Engine::Mysql, "new"), "'new'");
        assert_eq!(default_expr(Engine::Mysql, "0"), "0");
        assert_eq!(
            default_expr(Engine::Mysql, "CURRENT_TIMESTAMP"),
            "CURRENT_TIMESTAMP"
        );
        assert_eq!(default_expr(Engine::Postgres, "'x'::text"), "'x'::text");
    }

    #[test]
    fn design_model_has_cards_and_relations() {
        let d = chain();
        let m = d.to_model();
        assert_eq!(m.tables.len(), 3);
        assert_eq!(m.relations.len(), 2);
        assert_eq!(m.tables[1].name, "b");
        assert!(m.tables[1].columns[1].fk.is_some());
    }
}
