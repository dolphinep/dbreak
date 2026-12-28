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
//! in declaration order (stable keys), vectors in user order. X4 (v2): enums,
//! table groups, sticky notes, header colours and CHECK constraints, so a
//! DBML file round-trips; v1 files load (the new parts start empty).

use crate::erd::ErdResult;
use dbreak_core::model::{ColumnInfo, ConstraintKind};
use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use super::model::{Cardinality, Col, Model, Relation, Table};
use crate::dialect::dialect;
use crate::model::{Engine, TableInfo};

/// File format version of `.design.json`.
pub const VERSION: u32 = 2;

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
            (PType::Serial, Sqlite | Duckdb) => "integer",
            (PType::BigSerial, Postgres) => "bigserial",
            (PType::BigSerial, _) => "bigint",
            (PType::Numeric(p, s), Mysql) => return format!("decimal({p},{s})"),
            (PType::Numeric(p, s), _) => return format!("numeric({p},{s})"),
            (PType::Real, Mysql) => "float",
            (PType::Real, _) => "real",
            (PType::Double, Postgres) => "double precision",
            (PType::Double, Duckdb) => "double",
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
            (PType::TimestampTz, Postgres | Duckdb) => "timestamptz",
            (PType::TimestampTz, Mysql) => "timestamp",
            (PType::TimestampTz, Sqlite) => "timestamp",
            (PType::Uuid, Postgres | Duckdb) => "uuid",
            (PType::Uuid, Mysql) => "char(36)",
            (PType::Uuid, Sqlite) => "text",
            (PType::Json, Postgres) => "jsonb",
            (PType::Json, Mysql | Duckdb) => "json",
            (PType::Json, Sqlite) => "text",
            (PType::Bytes, Postgres) => "bytea",
            (PType::Bytes, Mysql) => "blob",
            (PType::Bytes, Sqlite | Duckdb) => "blob",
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
    /// A generated column: what follows `generated always as`
    /// (`(price * qty) stored`). It has no default, and no engine changes it
    /// in place the same way: an edit of it is a note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated: Option<String>,
    /// MySQL: attributes the model has no field for (`collate utf8mb4_bin`,
    /// `on update current_timestamp()`), one per entry. `modify column`
    /// must repeat them or the column loses them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attrs: Vec<String>,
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
    /// X14: index method (`btree` / `hash` / `gin` / `gist` / `brin` on
    /// PostgreSQL, `BTREE` / `HASH` / `fulltext` / `spatial` on MySQL);
    /// None = the engine's default. Optional in `.design.json`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    /// The index's own text after `on <table>` when its columns do not say
    /// it all: a `WHERE`, an expression, `INCLUDE`, `DESC`, an operator
    /// class ([`super::index_def`]). Written as is, never edited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail: Option<String>,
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
    /// X3: 1:1 = the FK columns are unique (column flag, unique index or
    /// the primary key); 1:N otherwise. Kept equal to the columns by
    /// [`Design::sync_fks`]; change it with [`Design::set_cardinality`].
    #[serde(default)]
    pub cardinality: Cardinality,
    /// X3: every child row must have a parent = the FK columns are NOT
    /// NULL. Kept equal to the columns; change it with
    /// [`Design::set_parent_required`].
    #[serde(default)]
    pub parent_required: bool,
    /// X3: documentation only: every parent has at least one child (SQL
    /// cannot enforce it; it changes the child-end mark, emits no DDL).
    #[serde(default, skip_serializing_if = "is_false")]
    pub child_required: bool,
}

/// X3: which end of a relation line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// The referencing table (FK columns).
    Child,
    /// The referenced table (key columns).
    Parent,
}

/// X3: `customer_id > customers.id` (DBML inline-ref operators).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineRef {
    pub column: String,
    /// `>` many-to-one, `<` one-to-many, `-` one-to-one, `<>` many-to-many.
    pub op: String,
    pub table: String,
    pub target: String,
}

impl InlineRef {
    /// `col > table.col`; the table may be `schema.table`. `None` when
    /// the text is not one.
    pub fn parse(text: &str) -> Option<InlineRef> {
        let t = text.trim();
        let (at, op) = ["<>", ">", "<", "-"]
            .iter()
            .filter_map(|op| t.find(op).map(|i| (i, *op)))
            .min_by_key(|(i, op)| (*i, std::cmp::Reverse(op.len())))?;
        let column = t[..at].trim();
        let rest = t[at + op.len()..].trim();
        let (table, target) = rest.rsplit_once('.')?;
        let ident = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
        };
        if !ident(column) || column.contains('.') || !ident(table) || !ident(target) {
            return None;
        }
        Some(InlineRef {
            column: column.to_owned(),
            op: op.to_owned(),
            table: table.to_owned(),
            target: target.trim().to_owned(),
        })
    }
}

/// `customers` → `customer`, `categories` → `category` (FK column names).
pub fn singular(name: &str) -> String {
    if let Some(stem) = name.strip_suffix("ies") {
        format!("{stem}y")
    } else if ["sses", "xes", "ches", "shes"]
        .iter()
        .any(|e| name.ends_with(e))
    {
        name[..name.len() - 2].to_owned()
    } else if name.ends_with("ss") || !name.ends_with('s') {
        name.to_owned()
    } else {
        name[..name.len() - 1].to_owned()
    }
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
    /// X4: card header colour (`#rrggbb`, DBML `headercolor`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// X4: CHECK constraints (SQL text, written as is).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<DCheck>,
    /// What this table had in the database when the design last read or
    /// applied it: only these are ever dropped. None (a design compared as a
    /// whole: schema compare, migration export) = everything not in it goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known: Option<Known>,
    /// X4: a junction table written in DBML as one `a.x <> b.y` line.
    #[serde(default, skip_serializing_if = "is_false")]
    pub nm: bool,
}

/// Names of a table's parts in the database (see [`DTable::known`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Known {
    #[serde(default)]
    pub columns: Vec<String>,
    #[serde(default)]
    pub indexes: Vec<String>,
    #[serde(default)]
    pub fks: Vec<String>,
}

impl Known {
    fn of(t: &DTable) -> Self {
        Self {
            columns: t.columns.iter().map(|c| c.name.clone()).collect(),
            indexes: t.indexes.iter().map(|i| i.name.clone()).collect(),
            fks: t.fks.iter().map(|f| f.name.clone()).collect(),
        }
    }
}

/// X4: `CHECK (expr)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DCheck {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub expr: String,
}

/// X4: an enum type (PostgreSQL `CREATE TYPE … AS ENUM`, MySQL inline
/// `enum(…)`, SQLite `text` + CHECK). Columns use it by name (`raw`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct DEnum {
    pub id: u32,
    pub schema: String,
    pub name: String,
    pub values: Vec<DEnumValue>,
    /// Node position on the canvas (top-left, world units).
    #[serde(default)]
    pub pos: [f32; 2],
}

impl DEnum {
    pub fn qualified(&self) -> String {
        qualified(&self.schema, &self.name)
    }

    /// Does a column type name this enum (`status` or `shop.status`)?
    pub fn named_by(&self, ty: &str, default_schema: &str) -> bool {
        let ty = ty.trim().trim_matches('"');
        ty == self.qualified() || (ty == self.name && self.schema == default_schema)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DEnumValue {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// X4: a table group (DBML `TableGroup`): a labelled region on the canvas.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct DGroup {
    pub id: u32,
    pub name: String,
    /// Table ids, in the order written.
    pub tables: Vec<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// X4: a sticky note on the canvas (DBML `Note name { '…' }`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct DNote {
    pub id: u32,
    pub name: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default)]
    pub pos: [f32; 2],
}

impl DTable {
    pub fn qualified(&self) -> String {
        qualified(&self.schema, &self.name)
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
    /// X4 (v2): enums, table groups, sticky notes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enums: Vec<DEnum>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<DGroup>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<DNote>,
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
            enums: Vec::new(),
            groups: Vec::new(),
            notes: Vec::new(),
        }
    }

    pub fn fresh_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    pub fn to_json(&self) -> ErdResult<String> {
        serde_json::to_string_pretty(self).map_err(|e| e.to_string().into())
    }

    pub fn from_json(text: &str) -> ErdResult<Self> {
        let mut d: Design = serde_json::from_str(text).map_err(|e| e.to_string())?;
        // Files from before X3 have no FK flags: derive them from the columns.
        d.sync_fks();
        if d.version > VERSION {
            return Err(format!(
                "design file version {} is newer than this build ({VERSION})",
                d.version
            )
            .into());
        }
        // Files from before `known`: assume the design knew what it still
        // has (a drop made before the upgrade and not applied is forgotten,
        // which is the safe side).
        for t in &mut d.tables {
            if t.origin.is_some() && t.known.is_none() {
                let mut k = Known::of(t);
                k.columns = t.columns.iter().filter_map(|c| c.origin.clone()).collect();
                t.known = Some(k);
            }
        }
        // v1 → v2: the new parts default to empty; saved as v2 from now on.
        d.version = VERSION;
        Ok(d)
    }

    pub fn table(&self, id: u32) -> Option<&DTable> {
        self.tables.iter().find(|t| t.id == id)
    }

    pub fn table_mut(&mut self, id: u32) -> Option<&mut DTable> {
        self.tables.iter_mut().find(|t| t.id == id)
    }

    /// The table named `name` (its bare name, not `schema.name`).
    pub fn table_named(&self, name: &str) -> Option<&DTable> {
        self.tables.iter().find(|t| t.name == name)
    }

    /// The table named `name`, to edit (its bare name, not `schema.name`).
    pub fn table_named_mut(&mut self, name: &str) -> Option<&mut DTable> {
        self.tables.iter_mut().find(|t| t.name == name)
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
                .filter(|k| k.kind == ConstraintKind::Foreign)
                .map(|k| k.name.as_str())
                .collect();
            let mut unique_one: BTreeMap<&str, &str> = BTreeMap::new();
            let mut unique_constraints: BTreeSet<&str> = BTreeSet::new();
            for k in t
                .constraints
                .iter()
                .filter(|k| k.kind == ConstraintKind::Unique)
            {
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
                    .find(|k| k.kind == ConstraintKind::Primary)
                    .map(|k| k.name.clone()),
                ..Default::default()
            };
            for c in &t.columns {
                let id = d.fresh_id();
                let default = c
                    .default
                    .as_ref()
                    .map(|v| default_expr(engine, &c.data_type, v))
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
                    generated: generated_text(c),
                    attrs: c.attrs.clone(),
                    unique_name: unique_one.get(c.name.as_str()).map(|s| (*s).to_owned()),
                });
            }
            for i in &t.indexes {
                let text = super::index_def::read(&i.definition, &i.columns);
                if i.primary
                    || (i.columns.is_empty() && text.tail.is_none())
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
                    method: text.method,
                    tail: text.tail,
                    constraint: unique_constraints.contains(i.name.as_str())
                        || i.name.starts_with("sqlite_autoindex"),
                });
            }
            table.checks = t
                .constraints
                .iter()
                .filter(|k| k.kind == ConstraintKind::Check)
                .filter_map(|k| {
                    Some(DCheck {
                        name: Some(k.name.clone()).filter(|n| !n.is_empty()),
                        expr: check_expr(&k.definition)?,
                    })
                })
                .collect();
            // A single-column UNIQUE index that is no constraint stays an
            // index; a column flagged unique by a constraint is not repeated.
            d.tables.push(table);
        }
        for (ti, t) in picked.iter().enumerate() {
            for k in t
                .constraints
                .iter()
                .filter(|k| k.kind == ConstraintKind::Foreign)
            {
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
                    ..Default::default()
                });
            }
        }
        d.tracked = d.tables.iter().map(DTable::qualified).collect();
        for t in &mut d.tables {
            t.known = Some(Known::of(t));
        }
        d.sync_fks();
        d
    }

    /// After the design was applied: the database now has every table and
    /// column under its design name.
    pub fn mark_applied(&mut self) {
        let sent = self.clone();
        self.mark_applied_as(&sent);
    }

    /// `sent` was applied, so the database now holds it: every table and
    /// column here that `sent` has (by id) lives there under its name in
    /// `sent`; the others do not exist there. For this document (it may have
    /// been edited while Apply ran) and for its undo steps: undoing a rename
    /// that was applied is then a rename back, not a drop and an add.
    pub fn mark_applied_as(&mut self, sent: &Self) {
        for t in &mut self.tables {
            let there = sent.table(t.id);
            t.origin = there.map(DTable::qualified);
            t.known = there.map(Known::of);
            for c in &mut t.columns {
                c.origin = there.and_then(|s| s.col(c.id)).map(|s| s.name.clone());
            }
        }
        self.tracked = sent.tables.iter().map(DTable::qualified).collect();
    }

    /// The part of this design an Apply against `current` puts in the
    /// database: all but the tables whose name is taken there
    /// ([`Change::NameTaken`]). Pass it to [`Self::mark_applied_as`].
    pub fn sent_to(&self, current: &Self) -> Self {
        let mut d = self.clone();
        d.tables.retain(|t| {
            t.origin.is_some()
                || self.tracked.contains(&t.qualified())
                || !current
                    .tables
                    .iter()
                    .any(|c| c.qualified() == t.qualified())
        });
        d
    }

    /// This design is the whole picture: what `current` has and this one
    /// has not is dropped (schema compare, migration export / down checks).
    pub fn own_all(&mut self, current: &Self) {
        self.tracked = current.tables.iter().map(DTable::qualified).collect();
        for t in &mut self.tables {
            t.known = None;
        }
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
        for g in &mut self.groups {
            g.tables.retain(|t| *t != tid);
        }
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
        self.add_fk_multi((from.0, &[from.1]), (to.0, &[to.1]))
    }

    /// X14: a foreign key over several columns (paired in order), named
    /// `<table>_<col>[_<col>…]_fkey` (a number added when taken).
    pub fn add_fk_multi(&mut self, from: (u32, &[u32]), to: (u32, &[u32])) -> Option<u32> {
        if from.1.is_empty() || from.1.len() != to.1.len() {
            return None;
        }
        let id = self.fresh_id();
        let t = self.table(from.0)?;
        let cols: Vec<String> = from
            .1
            .iter()
            .map(|c| t.col(*c).map(|c| c.name.clone()))
            .collect::<Option<_>>()?;
        let target = self.table(to.0)?;
        if to.1.iter().any(|c| target.col(*c).is_none()) {
            return None;
        }
        let base = format!("{}_{}_fkey", t.name, cols.join("_"));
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
            columns: from.1.to_vec(),
            ref_table: to.0,
            ref_columns: to.1.to_vec(),
            ..Default::default()
        });
        self.sync_fks();
        Some(id)
    }

    pub fn fk(&self, tid: u32, fid: u32) -> Option<&DFk> {
        self.table(tid)?.fks.iter().find(|f| f.id == fid)
    }

    pub fn fk_mut(&mut self, tid: u32, fid: u32) -> Option<&mut DFk> {
        self.table_mut(tid)?.fks.iter_mut().find(|f| f.id == fid)
    }

    /// The table owning FK `fid`.
    pub fn fk_owner(&self, fid: u32) -> Option<u32> {
        self.tables
            .iter()
            .find(|t| t.fks.iter().any(|f| f.id == fid))
            .map(|t| t.id)
    }

    /// Are FK `f`'s columns unique in `t` (flag, unique index or the PK)?
    pub fn fk_unique(t: &DTable, f: &DFk) -> bool {
        let own: BTreeSet<u32> = f.columns.iter().copied().collect();
        if own.is_empty() {
            return false;
        }
        let pk: BTreeSet<u32> = t.columns.iter().filter(|c| c.pk).map(|c| c.id).collect();
        (own.len() == 1 && t.col(f.columns[0]).is_some_and(|c| c.unique))
            || pk == own
            || t.indexes.iter().any(|i| {
                i.unique
                    && i.tail.is_none()
                    && i.columns.iter().copied().collect::<BTreeSet<_>>() == own
            })
    }

    /// X3: re-derive every FK's `cardinality` and `parent_required` from
    /// its columns (the columns are what the DDL is made of). Call after
    /// edits that may touch columns (table editor, undo, load).
    pub fn sync_fks(&mut self) {
        for t in &mut self.tables {
            let flags: Vec<(Cardinality, bool)> = t
                .fks
                .iter()
                .map(|f| {
                    let card = if Design::fk_unique(t, f) {
                        Cardinality::OneToOne
                    } else {
                        Cardinality::OneToMany
                    };
                    let required = !f.columns.is_empty()
                        && f.columns
                            .iter()
                            .all(|c| t.col(*c).is_some_and(|c| !c.nullable));
                    (card, required)
                })
                .collect();
            for (f, (card, required)) in t.fks.iter_mut().zip(flags) {
                f.cardinality = card;
                f.parent_required = required;
            }
        }
    }

    /// X3: 1:1 makes the FK columns unique (the column flag for one column,
    /// a unique index for several); 1:N removes that again. N:M is
    /// [`Design::make_many_to_many`].
    pub fn set_cardinality(&mut self, tid: u32, fid: u32, card: Cardinality) -> ErdResult<()> {
        let idx_id = self.next_id;
        let t = self.table_mut(tid).ok_or("no such table")?;
        let f = t
            .fks
            .iter()
            .find(|f| f.id == fid)
            .ok_or("no such FK")?
            .clone();
        let own: BTreeSet<u32> = f.columns.iter().copied().collect();
        let mut used_id = false;
        match card {
            Cardinality::ManyToMany => return Err("N:M needs a junction table".into()),
            Cardinality::OneToOne => {
                if !Design::fk_unique(t, &f) {
                    if f.columns.len() == 1 {
                        if let Some(c) = t.col_mut(f.columns[0]) {
                            c.unique = true;
                        }
                    } else {
                        let names = t.col_names(&f.columns).join("_");
                        let name = format!("{}_{names}_key", t.name);
                        t.indexes.push(DIndex {
                            id: idx_id,
                            name,
                            columns: f.columns.clone(),
                            unique: true,
                            ..Default::default()
                        });
                        used_id = true;
                    }
                }
            }
            Cardinality::OneToMany => {
                let pk: BTreeSet<u32> = t.columns.iter().filter(|c| c.pk).map(|c| c.id).collect();
                if pk == own {
                    return Err(
                        "the FK columns are the primary key, so the relation stays 1:1".into(),
                    );
                }
                if f.columns.len() == 1
                    && let Some(c) = t.col_mut(f.columns[0])
                {
                    c.unique = false;
                }
                t.indexes.retain(|i| {
                    !(i.unique
                        && i.tail.is_none()
                        && i.columns.iter().copied().collect::<BTreeSet<_>>() == own)
                });
            }
        }
        if used_id {
            self.next_id += 1;
        }
        self.sync_fks();
        Ok(())
    }

    /// X3: "every child must have a parent" = NOT NULL FK columns.
    pub fn set_parent_required(&mut self, tid: u32, fid: u32, required: bool) -> ErdResult<()> {
        let t = self.table_mut(tid).ok_or("no such table")?;
        let cols = t
            .fks
            .iter()
            .find(|f| f.id == fid)
            .ok_or("no such FK")?
            .columns
            .clone();
        if !required && cols.iter().any(|c| t.col(*c).is_some_and(|c| c.pk)) {
            return Err("a primary key column cannot be NULL".into());
        }
        for c in cols {
            if let Some(c) = t.col_mut(c) {
                c.nullable = !required;
            }
        }
        self.sync_fks();
        Ok(())
    }

    pub fn remove_fk(&mut self, tid: u32, fid: u32) {
        if let Some(t) = self.table_mut(tid) {
            t.fks.retain(|f| f.id != fid);
        }
    }

    /// The single primary-key column of table `tid`: (id, type as an FK
    /// column wants it: `serial` → `integer`).
    fn pk_for_ref(&self, tid: u32) -> Option<(u32, PType, String)> {
        let t = self.table(tid)?;
        let pks: Vec<&DColumn> = t.columns.iter().filter(|c| c.pk).collect();
        let [pk] = pks.as_slice() else {
            return None;
        };
        let (ty, raw) = match (pk.ty, pk.raw.trim()) {
            (PType::Serial, "") => (PType::Integer, String::new()),
            (PType::BigSerial, "") => (PType::BigInt, String::new()),
            (_, raw) if !raw.is_empty() => {
                let base = match norm_type(raw).as_str() {
                    "serial" => "integer".to_owned(),
                    "bigserial" => "bigint".to_owned(),
                    other => other.to_owned(),
                };
                (PType::parse(&base), base)
            }
            (ty, _) => (ty, String::new()),
        };
        Some((pk.id, ty, raw))
    }

    /// A column `name` in table `tid` (made when missing, nullable, typed
    /// like `like`'s primary key). Returns its id.
    fn ensure_fk_column(&mut self, tid: u32, name: &str, like: u32) -> Option<u32> {
        if let Some(c) = self.table(tid)?.columns.iter().find(|c| c.name == name) {
            return Some(c.id);
        }
        let (_, ty, raw) = self.pk_for_ref(like)?;
        let id = self.fresh_id();
        self.table_mut(tid)?.columns.push(DColumn {
            id,
            name: name.to_owned(),
            ty,
            raw,
            nullable: true,
            ..Default::default()
        });
        Some(id)
    }

    /// X3 `R` / drop on a card header: `child` references `parent`'s
    /// primary key through `<parent singular>_<pk>` (made if missing).
    pub fn add_relation(&mut self, child: u32, parent: u32) -> Option<u32> {
        let (pk, _, _) = self.pk_for_ref(parent)?;
        let p = self.table(parent)?;
        let col = format!("{}_{}", singular(&p.name), p.col(pk)?.name);
        let c = self.ensure_fk_column(child, &col, parent)?;
        self.add_fk((child, c), (parent, pk))
    }

    /// X3 N:M: a junction table `a_b` with `<a>_id` + `<b>_id` (typed like
    /// the primary keys, NOT NULL, together the primary key), two FKs with
    /// on delete cascade, placed between the cards. Returns its id.
    pub fn add_junction(&mut self, a: u32, b: u32, name: Option<&str>) -> Option<u32> {
        let (ta, tb) = (self.table(a)?.clone(), self.table(b)?.clone());
        let (pa, tya, rawa) = self.pk_for_ref(a)?;
        let (pb, tyb, rawb) = self.pk_for_ref(b)?;
        let base = name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{}_{}", ta.name, tb.name));
        let jname = self.unique_table_name(&base);
        let mut ca = format!("{}_{}", singular(&ta.name), ta.col(pa)?.name);
        let mut cb = format!("{}_{}", singular(&tb.name), tb.col(pb)?.name);
        if ca == cb {
            ca = format!("{ca}_a");
            cb = format!("{cb}_b");
        }
        let (jid, ida, idb) = (self.fresh_id(), self.fresh_id(), self.fresh_id());
        let col = |id, name: String, ty, raw| DColumn {
            id,
            name,
            ty,
            raw,
            nullable: false,
            pk: true,
            ..Default::default()
        };
        let pos = [
            ((ta.pos[0] + tb.pos[0]) / 2.0).round(),
            ((ta.pos[1] + tb.pos[1]) / 2.0 + 140.0).round(),
        ];
        self.tables.push(DTable {
            id: jid,
            schema: self.schema.clone(),
            name: jname,
            columns: vec![col(ida, ca, tya, rawa), col(idb, cb, tyb, rawb)],
            pos,
            ..Default::default()
        });
        for (c, t, p) in [(ida, a, pa), (idb, b, pb)] {
            let f = self.add_fk((jid, c), (t, p))?;
            if let Some(f) = self.fk_mut(jid, f) {
                f.on_delete = FkAction::Cascade;
            }
        }
        self.sync_fks();
        Some(jid)
    }

    /// X3: turn the FK `child → parent` into N:M: a junction table between
    /// the two, and the FK itself goes (its column stays, data is never
    /// dropped by this). One document edit, so one undo step.
    pub fn make_many_to_many(&mut self, tid: u32, fid: u32, name: Option<&str>) -> Option<u32> {
        let parent = self.fk(tid, fid)?.ref_table;
        let j = self.add_junction(tid, parent, name)?;
        self.remove_fk(tid, fid);
        Some(j)
    }

    /// X3 Flip direction: `child.x → parent.pk` becomes `parent.<child>_id
    /// → child.pk` (the column is made when missing); the old FK goes, its
    /// column stays. Needs a single-column primary key on the child.
    pub fn flip_fk(&mut self, tid: u32, fid: u32) -> Option<u32> {
        let parent = self.fk(tid, fid)?.ref_table;
        let f = self.add_relation(parent, tid)?;
        self.remove_fk(tid, fid);
        Some(f)
    }

    /// The column [`Design::flip_fk`] would add, if any (to ask first).
    pub fn flip_adds_column(&self, tid: u32, fid: u32) -> Option<String> {
        let parent = self.table(self.fk(tid, fid)?.ref_table)?;
        let child = self.table(tid)?;
        let (pk, _, _) = self.pk_for_ref(tid)?;
        let col = format!("{}_{}", singular(&child.name), child.col(pk)?.name);
        (!parent.columns.iter().any(|c| c.name == col)).then(|| format!("{}.{col}", parent.name))
    }

    /// X3: drag an end of a line onto another column. The child end moves
    /// within the child table; the parent end may move to any table.
    /// Single-column FKs only.
    pub fn retarget_fk(&mut self, tid: u32, fid: u32, end: End, to: (u32, u32)) -> ErdResult<()> {
        let f = self.fk(tid, fid).ok_or("no such FK")?.clone();
        if f.columns.len() != 1 {
            return Err("only single-column keys can be re-attached".into());
        }
        self.table(to.0)
            .and_then(|t| t.col(to.1))
            .ok_or("no such column")?;
        match end {
            End::Child => {
                if to.0 != tid {
                    return Err("the FK column must stay in its table".into());
                }
                let fk = self.fk_mut(tid, fid).ok_or("no such FK")?;
                fk.columns = vec![to.1];
            }
            End::Parent => {
                let fk = self.fk_mut(tid, fid).ok_or("no such FK")?;
                fk.ref_table = to.0;
                fk.ref_columns = vec![to.1];
            }
        }
        self.sync_fks();
        Ok(())
    }

    /// X3 "Add relation" box of table `tid`: `customer_id > customers.id`
    /// (`>` this column references that one, `-` the same and unique, `<`
    /// that column references this one, `<>` a junction table). Missing FK
    /// columns are made. Returns the new FK's (table, fk) or the junction
    /// table's id as (junction, 0).
    pub fn apply_inline_ref(&mut self, tid: u32, text: &str) -> ErdResult<(u32, u32)> {
        let r = InlineRef::parse(text)
            .ok_or("write it like  customer_id > customers.id  (> < - <>)")?;
        let other = self
            .tables
            .iter()
            .find(|t| t.name == r.table || t.qualified() == r.table)
            .map(|t| t.id)
            .ok_or_else(|| format!("no table {}", r.table))?;
        let col_of = |d: &Design, t: u32, name: &str| {
            d.table(t)
                .and_then(|t| t.columns.iter().find(|c| c.name == name))
                .map(|c| c.id)
        };
        match r.op.as_str() {
            "<>" => self
                .add_junction(tid, other, None)
                .map(|j| (j, 0))
                .ok_or_else(|| "both tables need a one-column primary key".into()),
            "<" => {
                let mine = col_of(self, tid, &r.column)
                    .ok_or_else(|| format!("no column {}", r.column))?;
                let theirs = self
                    .ensure_fk_column(other, &r.target, tid)
                    .ok_or("cannot make the column")?;
                let f = self
                    .add_fk((other, theirs), (tid, mine))
                    .ok_or("not added")?;
                Ok((other, f))
            }
            op => {
                let target = col_of(self, other, &r.target)
                    .ok_or_else(|| format!("no column {}.{}", r.table, r.target))?;
                let mine = self
                    .ensure_fk_column(tid, &r.column, other)
                    .ok_or("cannot make the column")?;
                let f = self
                    .add_fk((tid, mine), (other, target))
                    .ok_or("not added")?;
                if op == "-" {
                    self.set_cardinality(tid, f, Cardinality::OneToOne)?;
                }
                Ok((tid, f))
            }
        }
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
                color: t.color.clone(),
                ..Default::default()
            });
        }
        for (from, t) in self.tables.iter().enumerate() {
            for f in &t.fks {
                let Some(to) = self.index_of(f.ref_table) else {
                    continue;
                };
                // Derived here too, so an unsynced document still draws right.
                let unique = Design::fk_unique(t, f);
                let optional = f
                    .columns
                    .iter()
                    .any(|c| t.col(*c).is_none_or(|c| c.nullable));
                m.relations.push(Relation {
                    name: f.name.clone(),
                    from,
                    from_cols: t.col_names(&f.columns),
                    to,
                    to_cols: self.tables[to].col_names(&f.ref_columns),
                    cardinality: if unique {
                        Cardinality::OneToOne
                    } else {
                        Cardinality::OneToMany
                    },
                    optional,
                    on_delete: f.on_delete.sql().to_owned(),
                    on_update: f.on_update.sql().to_owned(),
                    fk_id: Some(f.id),
                    child_required: f.child_required,
                    hidden: false,
                    junction: None,
                });
            }
        }
        m
    }
}

/// A default as an SQL expression. MySQL's catalog stores string defaults
/// without quotes (`new`); everything else already is an expression. The
/// driver puts expression defaults in parentheses (`(uuid())`).
fn default_expr(engine: Engine, data_type: &str, v: &str) -> String {
    if engine != Engine::Mysql {
        return v.to_owned();
    }
    let quoted = |v: &str| dialect(engine).literal(Some(v));
    let t = v.trim();
    if t.starts_with('(') || (t.len() > 1 && t.starts_with('\'') && t.ends_with('\'')) {
        return t.to_owned();
    }
    // `'007'` in a varchar is text, not the number 7.
    let base = norm_type(data_type);
    if ["char", "text", "enum", "set("]
        .iter()
        .any(|w| base.contains(w))
    {
        return quoted(v);
    }
    let upper = t.to_ascii_uppercase();
    let bits = |p: char| {
        t.len() > 2 && t.starts_with([p, p.to_ascii_uppercase()]) && t[1..].starts_with('\'')
    };
    let expr = t.parse::<f64>().is_ok()
        || upper == "NULL"
        || upper.starts_with("CURRENT_TIMESTAMP")
        || upper.starts_with("NOW(")
        || bits('b')
        || bits('x')
        || upper.starts_with("0X");
    if expr { t.to_owned() } else { quoted(t) }
}

/// `(price * qty) stored` of a generated column.
fn generated_text(c: &ColumnInfo) -> Option<String> {
    if c.generated.is_empty() {
        return None;
    }
    let e = c.default.as_deref()?.trim();
    let kind = if c.generated == "v" {
        "virtual"
    } else {
        "stored"
    };
    Some(if wrapped(e) {
        format!("{e} {kind}")
    } else {
        format!("({e}) {kind}")
    })
}

/// Is all of `e` inside one pair of parentheses?
pub fn wrapped(e: &str) -> bool {
    super::index_def::parens(e).is_some_and(|(_, after)| after.trim().is_empty())
}

/// The expression of `CHECK ((qty > 0)) NOT VALID`.
pub fn check_expr(definition: &str) -> Option<String> {
    let t = definition.trim();
    let word = t.get(..5).filter(|w| w.eq_ignore_ascii_case("check"));
    let rest = word.map_or(t, |_| t[5..].trim_start());
    let (inside, _) = super::index_def::parens(rest)?;
    let mut e = inside.trim();
    while wrapped(e) {
        e = e[1..e.len() - 1].trim();
    }
    (!e.is_empty()).then(|| e.to_owned())
}

// ------------------------------------------------------------------ diff

/// `schema.name`; the name alone without a schema.
fn qualified(schema: &str, name: &str) -> String {
    if schema.is_empty() {
        name.to_owned()
    } else {
        format!("{schema}.{name}")
    }
}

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
    /// X14: `using …` (see [`DIndex::method`]).
    pub method: Option<String>,
    /// See [`DIndex::tail`].
    pub tail: Option<String>,
}

impl IndexDef {
    pub fn of(t: &DTable, i: &DIndex) -> Self {
        Self {
            name: i.name.clone(),
            columns: t.col_names(&i.columns),
            unique: i.unique,
            method: i.method.clone(),
            tail: i.tail.clone(),
        }
    }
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
    /// X4: CHECK constraints (SQLite enum columns add `col in (…)`).
    pub checks: Vec<DCheck>,
}

/// One schema change, in the order the statements must run.
#[expect(
    clippy::large_enum_variant,
    reason = "a diff has a handful of changes; boxing columns would only cloud the patterns"
)]
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    CreateTable(NewTable),
    /// The database has a table of this name that the design does not know:
    /// never created, changed or dropped (a note).
    NameTaken(TableRef),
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
    /// X4 (PostgreSQL): `create type … as enum (…)`.
    CreateEnum {
        table: TableRef,
        values: Vec<String>,
    },
    /// X4 (PostgreSQL): `alter type … add value …`.
    AddEnumValue {
        table: TableRef,
        value: String,
    },
}

impl Change {
    /// Short label for the pending list (`+ table orders`).
    pub fn label(&self) -> String {
        match self {
            Change::CreateTable(n) => format!("+ table {}", n.table.name),
            Change::NameTaken(t) => format!("! {} exists", t.name),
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
            Change::CreateEnum { table, .. } => format!("+ enum {}", table.name),
            Change::AddEnumValue { table, value } => format!("~ enum {} + {value}", table.name),
        }
    }
}

/// What the design changes in `current` (both built by [`Design`]; the
/// current one usually by [`Design::from_schema`]), ordered by dependency:
/// FK / index drops, table drops (children first), renames, column changes,
/// new tables (parents first), new indexes, new FKs.
pub fn diff(current: &Design, design: &Design) -> Vec<Change> {
    let (design, enum_changes) = &resolve_enums(current, design);
    let mut out = enum_changes.clone();
    out.extend(diff_tables(current, design));
    out
}

/// X4: enum columns per engine. PostgreSQL keeps the type name and gets
/// CREATE TYPE / ADD VALUE for enums the live schema (`current.enums`)
/// lacks; MySQL spells the column `enum('a', 'b')`; SQLite stores `text`
/// and new tables get a `col in (…)` CHECK.
fn resolve_enums(current: &Design, design: &Design) -> (Design, Vec<Change>) {
    let mut d = design.clone();
    let mut changes = Vec::new();
    if d.enums.is_empty() {
        return (d, changes);
    }
    let sqld = dialect(design.engine);
    let lit = |v: &str| sqld.literal(Some(v));
    match d.engine {
        Engine::Postgres => {
            for e in &design.enums {
                let r = TableRef {
                    schema: e.schema.clone(),
                    name: e.name.clone(),
                };
                let values: Vec<String> = e.values.iter().map(|v| v.name.clone()).collect();
                match current
                    .enums
                    .iter()
                    .find(|c| c.qualified() == e.qualified())
                {
                    None => changes.push(Change::CreateEnum { table: r, values }),
                    Some(c) => {
                        for v in values {
                            if !c.values.iter().any(|x| x.name == v) {
                                changes.push(Change::AddEnumValue {
                                    table: r.clone(),
                                    value: v,
                                });
                            }
                        }
                    }
                }
            }
        }
        engine => {
            let enums = design.enums.clone();
            for t in &mut d.tables {
                for c in &mut t.columns {
                    let Some(e) = enums.iter().find(|e| e.named_by(&c.raw, &design.schema)) else {
                        continue;
                    };
                    let values: Vec<String> = e.values.iter().map(|v| lit(&v.name)).collect();
                    if engine == Engine::Mysql {
                        c.raw = format!("enum({})", values.join(","));
                    } else {
                        c.raw = "text".into();
                        t.checks.push(DCheck {
                            name: None,
                            expr: format!(
                                "\"{}\" in ({})",
                                c.name.replace('"', "\"\""),
                                values.join(", ")
                            ),
                        });
                    }
                    c.ty = PType::Custom;
                }
            }
        }
    }
    (d, changes)
}

fn diff_tables(current: &Design, design: &Design) -> Vec<Change> {
    // ---- match tables: origin first, then the same name among the tables
    // the design owns. Another one of that name is not ours to change.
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
        if let Some(ci) = current.tables.iter().enumerate().position(|(i, c)| {
            !claimed.contains(&i)
                && c.qualified() == t.qualified()
                && design.tracked.contains(&c.qualified())
        }) {
            t_match.insert(t.id, ci);
            claimed.insert(ci);
        }
    }
    let taken: BTreeSet<u32> = design
        .tables
        .iter()
        .filter(|t| {
            !t_match.contains_key(&t.id)
                && current.tables.iter().enumerate().any(|(i, c)| {
                    !claimed.contains(&i)
                        && c.qualified() == t.qualified()
                        && !design.tracked.contains(&c.qualified())
                })
        })
        .map(|t| t.id)
        .collect();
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
                None if t.knows(|k| &k.fks, &f.name) => drop_fk.push(Change::DropFk {
                    table: old_ref.clone(),
                    name: f.name.clone(),
                }),
                None => {}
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

        // Indexes, the same way: the one of the same name first.
        let mut kept_i: BTreeSet<u32> = BTreeSet::new();
        let mut kept_cur: BTreeSet<u32> = BTreeSet::new();
        for by_name in [true, false] {
            for i in &cur.indexes {
                if kept_cur.contains(&i.id) {
                    continue;
                }
                let cols: Option<Vec<u32>> = i.columns.iter().map(|c| cm.get(c).copied()).collect();
                let Some(cols) = cols else { continue };
                let same = t.indexes.iter().find(|di| {
                    !kept_i.contains(&di.id)
                        && di.columns == cols
                        && (di.name == i.name) == by_name
                        && same_index(i, di, by_name)
                });
                if let Some(di) = same {
                    kept_i.insert(di.id);
                    kept_cur.insert(i.id);
                }
            }
        }
        for i in cur.indexes.iter().filter(|i| !kept_cur.contains(&i.id)) {
            if t.knows(|k| &k.indexes, &i.name) {
                drop_idx.push(Change::DropIndex {
                    table: old_ref.clone(),
                    name: i.name.clone(),
                    constraint: i.constraint,
                });
            }
        }
        for i in t.indexes.iter().filter(|i| !kept_i.contains(&i.id)) {
            add_idx.push(Change::AddIndex {
                table: new_ref.clone(),
                index: IndexDef::of(t, i),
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
            if !cm.contains_key(&c.id) && t.knows(|k| &k.columns, &c.name) {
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
                        renames.push((old.name.clone(), c.name.clone()));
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
        // Dropping a column of the old key takes the key with it (or, on
        // MySQL, leaves it on the other columns), so the key goes first.
        let dropped_name = |n: &String| {
            drops
                .iter()
                .any(|c| matches!(c, Change::DropColumn { column, .. } if column == n))
        };
        let key_first = old_pk != new_pk
            && old_pk.iter().any(dropped_name)
            && matches!(design.engine, Engine::Postgres | Engine::Mysql);
        let set_pk = |old: Vec<String>, new: Vec<String>| Change::SetPrimaryKey {
            table: new_ref.clone(),
            old_name: cur.pk_name.clone(),
            old,
            new,
        };
        // MySQL refuses to drop the key of an auto_increment column alone.
        let auto_key = cur
            .columns
            .iter()
            .any(|c| c.pk && c.is_auto() && design.engine == Engine::Mysql);
        // Drops before renames: a renamed column may take a dropped one's
        // name. Unless every column goes: a table keeps at least one.
        let all_go = cm.is_empty() && !adds.is_empty() && {
            let free = |c: &Change| {
                matches!(c, Change::AddColumn { column, .. }
                    if cur.columns.iter().all(|x| x.name != column.name))
            };
            adds.iter().all(free)
        };
        let mut left = old_pk.clone();
        if key_first && !auto_key {
            col_changes.push(set_pk(std::mem::take(&mut left), Vec::new()));
        }
        if all_go {
            col_changes.append(&mut adds);
        }
        if key_first && auto_key {
            // The key leaves with its columns.
            left.retain(|n| !dropped_name(n));
        }
        col_changes.extend(drops);
        col_changes.extend(
            rename_order(renames, cur.columns.iter().map(|c| &c.name)).map(|(from, to)| {
                Change::RenameColumn {
                    table: new_ref.clone(),
                    from,
                    to,
                }
            }),
        );
        col_changes.extend(adds);
        col_changes.extend(alters);
        if left != new_pk {
            col_changes.push(set_pk(left, new_pk));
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
        .filter(|t| !t_match.contains_key(&t.id) && !taken.contains(&t.id))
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
            let ready = t_match.contains_key(&f.ref_table)
                || taken.contains(&f.ref_table)
                || created.contains(&f.ref_table);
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
            indexes: t.indexes.iter().map(|i| IndexDef::of(t, i)).collect(),
            comment: t.comment.clone().filter(|s| !s.trim().is_empty()),
            checks: t.checks.clone(),
        }));
    }

    let mut out = Vec::new();
    out.extend(drop_fk);
    out.extend(drop_idx);
    out.extend(drop_t);
    out.extend(
        design
            .tables
            .iter()
            .filter(|t| taken.contains(&t.id))
            .map(|t| Change::NameTaken(TableRef::of(t))),
    );
    out.extend(order_table_renames(renames_t, current));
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

impl DTable {
    /// Did the design know this part of the live table (see [`DTable::known`])?
    fn knows(&self, part: impl Fn(&Known) -> &Vec<String>, name: &str) -> bool {
        self.known
            .as_ref()
            .is_none_or(|k| part(k).iter().any(|n| n == name))
    }
}

/// Is `new` the live index `old`, their columns being the same? A design
/// saved before methods and tails were read says nothing about them.
fn same_index(old: &DIndex, new: &DIndex, same_name: bool) -> bool {
    let method = |i: &DIndex| {
        i.method
            .as_ref()
            .map(|m| m.to_ascii_lowercase())
            .filter(|m| m != "btree")
    };
    old.unique == new.unique
        && if same_name {
            new.method.is_none() || method(old) == method(new)
        } else {
            method(old) == method(new) && old.tail == new.tail
        }
}

/// `(from, to)` renames in an order that never meets a name still in use:
/// `b → c` before `a → b`; a swap goes through a spare name.
fn rename_order<'a>(
    mut todo: Vec<(String, String)>,
    names: impl Iterator<Item = &'a String>,
) -> impl Iterator<Item = (String, String)> {
    let all: BTreeSet<String> = names
        .cloned()
        .chain(todo.iter().map(|(_, to)| to.clone()))
        .collect();
    let mut out = Vec::new();
    while !todo.is_empty() {
        let free = (0..todo.len()).find(|&i| todo.iter().all(|(from, _)| *from != todo[i].1));
        match free {
            Some(i) => out.push(todo.remove(i)),
            None => {
                let base = format!("{}_old", todo[0].0);
                let mut spare = base.clone();
                let mut n = 2;
                while all.contains(&spare) {
                    spare = format!("{base}{n}");
                    n += 1;
                }
                let from = std::mem::replace(&mut todo[0].0, spare.clone());
                out.push((from, spare));
            }
        }
    }
    out.into_iter()
}

/// [`rename_order`] for tables (names are per schema).
fn order_table_renames(renames: Vec<Change>, current: &Design) -> Vec<Change> {
    let mut by_schema: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for c in renames {
        if let Change::RenameTable { table, to } = c {
            by_schema
                .entry(table.schema)
                .or_default()
                .push((table.name, to));
        }
    }
    let mut out = Vec::new();
    for (schema, r) in by_schema {
        let names = current
            .tables
            .iter()
            .filter(|t| t.schema == schema)
            .map(|t| &t.name);
        out.extend(
            rename_order(r, names).map(|(from, to)| Change::RenameTable {
                table: TableRef {
                    schema: schema.clone(),
                    name: from,
                },
                to,
            }),
        );
    }
    out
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
    lower_outside_quotes(strip_casts(d))
}

/// `d` without the parentheses around all of it and the `::type` casts at
/// its end: `((0)::numeric)` → `0`.
pub fn strip_casts(d: &str) -> &str {
    let mut t = d.trim();
    loop {
        let before = t;
        if wrapped(t) {
            t = t[1..t.len() - 1].trim();
        }
        if let Some(i) = t.rfind("::")
            && is_type_name(&t[i + 2..])
        {
            t = t[..i].trim();
        }
        if t == before {
            return t;
        }
    }
}

/// `character varying(20)[]`, `"My Type"`: nothing but a type.
fn is_type_name(s: &str) -> bool {
    let ok = |c: char| c.is_alphanumeric() || "_ .,\"[]()".contains(c);
    !s.trim().is_empty()
        && s.chars().all(ok)
        && s.matches('(').count() == s.matches(')').count()
        && s.matches('"').count().is_multiple_of(2)
}

/// Lower case, except inside `'…'` and `"…"` (a text default and a quoted
/// name are case-sensitive).
fn lower_outside_quotes(s: &str) -> String {
    let mut quote = None;
    s.chars()
        .map(|c| {
            match quote {
                Some(q) if q == c => quote = None,
                None if c == '\'' || c == '"' => quote = Some(c),
                None => return c.to_ascii_lowercase(),
                Some(_) => {}
            }
            c
        })
        .collect()
}

/// Does the column fill itself in: serial, identity, auto_increment, a
/// rowid key, or (as PostgreSQL's catalog shows a serial) a sequence default?
pub fn fills_itself(c: &DColumn) -> bool {
    c.is_auto()
        || c.default
            .as_deref()
            .is_some_and(|d| d.trim_start().to_ascii_lowercase().starts_with("nextval("))
}

/// Is the generation expression another one? Only when both sides say
/// (a design saved before they were kept does not).
pub fn generated_changed(old: &DColumn, new: &DColumn) -> bool {
    let norm = |g: &str| {
        lower_outside_quotes(g)
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
    };
    match (&old.generated, &new.generated) {
        (Some(a), Some(b)) => norm(a) != norm(b),
        (None, Some(_)) => true,
        _ => false,
    }
}

/// Did anything but the name / PK flag of a column change?
pub fn column_changed(engine: Engine, old: &DColumn, new: &DColumn) -> bool {
    effective(engine, old) != effective(engine, new)
        // SQLite: an integer key fills itself in, however it is written.
        || (engine != Engine::Sqlite && fills_itself(old) != fills_itself(new))
        || generated_changed(old, new)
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

/// X3 design lint: one finding (Problems pane).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub table: u32,
    pub fk: Option<u32>,
    pub message: String,
    /// Breaks Apply or loses data (not just slow).
    pub error: bool,
}

/// X3: what a reviewer would flag in a design: FK without an index, table
/// without a primary key, FK / key type mismatch, `on delete set null` on a
/// NOT NULL column.
pub fn lint(d: &Design) -> Vec<Issue> {
    let ty = |c: &DColumn| {
        let t = effective(d.engine, c).0.to_lowercase();
        let t = t.trim_end_matches(" auto_increment").trim().to_owned();
        match t.as_str() {
            "serial" | "serial4" | "int4" | "int" => "integer".to_owned(),
            "bigserial" | "serial8" | "int8" => "bigint".to_owned(),
            "smallserial" | "int2" => "smallint".to_owned(),
            _ => t,
        }
    };
    let mut out = Vec::new();
    for t in &d.tables {
        if !t.columns.iter().any(|c| c.pk) {
            out.push(Issue {
                table: t.id,
                fk: None,
                message: format!("{}: no primary key", t.name),
                error: false,
            });
        }
        for f in &t.fks {
            let cols = |ids: &[u32]| {
                ids.iter()
                    .filter_map(|i| t.col(*i).map(|c| c.name.clone()))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let rt = d.table(f.ref_table);
            let rname = rt.map(|r| r.name.clone()).unwrap_or_default();
            // Indexed when the FK columns lead the PK, a unique column or an index.
            let pk: Vec<u32> = t.columns.iter().filter(|c| c.pk).map(|c| c.id).collect();
            let leads = |key: &[u32]| {
                !f.columns.is_empty()
                    && key.len() >= f.columns.len()
                    && key[..f.columns.len()] == f.columns[..]
            };
            let indexed = leads(&pk)
                || t.indexes.iter().any(|x| leads(&x.columns))
                || (f.columns.len() == 1 && t.col(f.columns[0]).is_some_and(|c| c.unique));
            if !indexed {
                out.push(Issue {
                    table: t.id,
                    fk: Some(f.id),
                    message: format!(
                        "{}.{}: FK to {rname} has no index (joins and deletes on {rname} scan {})",
                        t.name,
                        cols(&f.columns),
                        t.name
                    ),
                    error: false,
                });
            }
            if let Some(rt) = rt {
                for (c, r) in f.columns.iter().zip(&f.ref_columns) {
                    if let (Some(c), Some(r)) = (t.col(*c), rt.col(*r))
                        && ty(c) != ty(r)
                    {
                        out.push(Issue {
                            table: t.id,
                            fk: Some(f.id),
                            message: format!(
                                "{}.{} is {} but {}.{} is {}",
                                t.name,
                                c.name,
                                ty(c),
                                rt.name,
                                r.name,
                                ty(r)
                            ),
                            error: true,
                        });
                    }
                }
            }
            let not_null = f
                .columns
                .iter()
                .filter_map(|c| t.col(*c))
                .any(|c| !c.nullable);
            if f.on_delete == FkAction::SetNull && not_null {
                out.push(Issue {
                    table: t.id,
                    fk: Some(f.id),
                    message: format!(
                        "{}.{}: on delete set null on a NOT NULL column (deleting a {} fails)",
                        t.name,
                        cols(&f.columns),
                        singular(&rname)
                    ),
                    error: true,
                });
            }
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::model::{ColumnInfo, ConstraintInfo, IndexInfo};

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
                        kind: ConstraintKind::Primary,
                        columns: vec!["id".into()],
                        ..Default::default()
                    },
                    ConstraintInfo {
                        name: "customers_email_key".into(),
                        kind: ConstraintKind::Unique,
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
                        kind: ConstraintKind::Primary,
                        columns: vec!["id".into()],
                        ..Default::default()
                    },
                    ConstraintInfo {
                        name: "orders_customer_id_fkey".into(),
                        kind: ConstraintKind::Foreign,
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

    #[test]
    fn table_named_takes_the_bare_name() {
        let (mut d, _) = seeded();
        let id = d.table_named("orders").map(|t| t.id);
        assert!(id.is_some());
        assert_eq!(
            id,
            d.tables.iter().find(|t| t.name == "orders").map(|t| t.id)
        );
        assert!(d.table_named("shop.orders").is_none());
        assert!(d.table_named("nope").is_none());
        d.table_named_mut("orders").expect("orders").name = "purchases".into();
        assert!(d.table_named("orders").is_none());
        assert_eq!(d.table_named("purchases").map(|t| t.id), id);
    }

    fn tid(d: &Design, name: &str) -> u32 {
        d.table_named(name).unwrap().id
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
        let text = d.to_json().unwrap();
        assert!(text.contains("\"version\": 2"));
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
        assert_eq!(
            back.to_json().unwrap(),
            text,
            "same text twice: stable key order"
        );
        // Keys come in declaration order.
        let v = text.find("\"version\"").unwrap();
        let n = text.find("\"name\"").unwrap();
        let t = text.find("\"tables\"").unwrap();
        assert!(v < n && n < t);
        let newer = text.replacen("\"version\": 2", "\"version\": 99", 1);
        assert!(Design::from_json(&newer).is_err());
    }

    #[test]
    fn v1_files_load_as_v2_with_empty_new_parts() {
        let v1 = r#"{"version": 1, "name": "old", "engine": "postgres", "schema": "app",
            "tables": [{"id": 1, "schema": "app", "name": "t",
              "columns": [{"id": 2, "name": "id", "type": "serial", "nullable": false, "pk": true}]}],
            "next_id": 3}"#;
        let d = Design::from_json(v1).unwrap();
        assert_eq!(d.version, VERSION);
        assert!(d.enums.is_empty() && d.groups.is_empty() && d.notes.is_empty());
        assert!(d.tables[0].color.is_none() && d.tables[0].checks.is_empty());
        let mut d2 = d.clone();
        d2.enums.push(DEnum {
            id: 3,
            schema: "app".into(),
            name: "mood".into(),
            values: vec![DEnumValue {
                name: "ok".into(),
                note: None,
            }],
            pos: [1.0, 2.0],
        });
        d2.tables[0].color = Some("#3498db".into());
        let back = Design::from_json(&d2.to_json().unwrap()).unwrap();
        assert_eq!(back, d2);
        assert!(d2.to_json().unwrap().contains("\"version\": 2"));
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
        assert_eq!(norm_default("((0)::numeric)"), "0");
        assert_eq!(norm_default("((0)::numeric(10,2))"), "0");
        assert_eq!(norm_default("(1) + (2)"), "(1) + (2)");
        assert_eq!(norm_default("1::int + 2"), "1::int + 2");
        assert_eq!(norm_default("'{}'::character varying(20)[]"), "'{}'");
        // The cast inside a call is not at the end of the whole text.
        assert_eq!(
            norm_default("nextval('\"T_seq\"'::regclass)"),
            "nextval('\"T_seq\"'::regclass)"
        );
        assert_eq!(norm_default("now()"), "now()");
        assert_eq!(norm_default("'a::b'"), "'a::b'");
    }

    #[test]
    fn mysql_string_defaults_become_literals() {
        assert_eq!(default_expr(Engine::Mysql, "varchar(9)", "new"), "'new'");
        assert_eq!(default_expr(Engine::Mysql, "int", "0"), "0");
        assert_eq!(
            default_expr(Engine::Mysql, "datetime", "CURRENT_TIMESTAMP"),
            "CURRENT_TIMESTAMP"
        );
        assert_eq!(
            default_expr(Engine::Postgres, "text", "'x'::text"),
            "'x'::text"
        );
    }

    fn pg(ch: &[Change]) -> Vec<String> {
        super::super::ddl_gen::ddl_for(ch, dialect(Engine::Postgres))
            .into_iter()
            .map(|s| s.sql)
            .collect()
    }

    fn orders_fk(d: &Design) -> (u32, u32) {
        let o = tid(d, "orders");
        (o, d.table(o).unwrap().fks[0].id)
    }

    #[test]
    fn seeded_fk_flags_come_from_the_columns() {
        let (d, _) = seeded();
        let (o, f) = orders_fk(&d);
        let fk = d.fk(o, f).unwrap();
        assert_eq!(fk.cardinality, Cardinality::OneToMany);
        assert!(fk.parent_required, "customer_id is NOT NULL");
        // A file from before X3 (no flags) gets them on load.
        let text = d
            .to_json()
            .unwrap()
            .replace("\"parent_required\": true", "\"parent_required\": false");
        let back = Design::from_json(&text).unwrap();
        assert!(back.fk(o, f).unwrap().parent_required);
    }

    #[test]
    fn lint_flags_missing_index_pk_type_and_set_null() {
        let (_, mut d) = seeded();
        let (o, f) = orders_fk(&d);
        let msgs = |d: &Design| lint(d).into_iter().map(|x| x.message).collect::<Vec<_>>();
        // The fixture indexes orders.customer_id: clean. Drop the index.
        assert!(msgs(&d).is_empty(), "{:?}", msgs(&d));
        d.table_mut(o).unwrap().indexes.clear();
        assert!(
            msgs(&d)
                .iter()
                .any(|m| m.contains("orders.customer_id: FK to customers has no index")),
            "{:?}",
            msgs(&d)
        );
        d.fk_mut(o, f).unwrap().on_delete = FkAction::SetNull;
        let c = d.fk(o, f).unwrap().columns[0];
        {
            let col = d.table_mut(o).unwrap().col_mut(c).unwrap();
            col.nullable = false;
            col.ty = PType::Text;
            col.raw = "text".into();
        }
        let t = d.add_table([0.0, 0.0]);
        for c in &mut d.table_mut(t).unwrap().columns {
            c.pk = false;
        }
        let found = lint(&d);
        assert!(
            found
                .iter()
                .any(|x| x.error && x.message.contains("set null on a NOT NULL")),
            "{found:?}"
        );
        assert!(
            found
                .iter()
                .any(|x| x.error && x.message.contains("is text but customers.id is integer")),
            "{found:?}"
        );
        assert!(
            found
                .iter()
                .any(|x| x.table == t && x.message.ends_with("no primary key"))
        );
    }

    #[test]
    fn one_to_many_to_one_to_one_is_one_add_unique() {
        let (cur, mut d) = seeded();
        let (o, f) = orders_fk(&d);
        d.set_cardinality(o, f, Cardinality::OneToOne).unwrap();
        assert_eq!(d.fk(o, f).unwrap().cardinality, Cardinality::OneToOne);
        let ch = diff(&cur, &d);
        assert_eq!(ch.len(), 1, "{ch:#?}");
        assert!(
            matches!(&ch[0], Change::AlterColumn { old, new, .. } if !old.unique && new.unique)
        );
        let sql = pg(&ch);
        assert_eq!(
            sql,
            vec![
                "alter table shop.orders add constraint orders_customer_id_key unique (customer_id)"
            ]
        );
        assert_eq!(d.to_model().relations[0].cardinality, Cardinality::OneToOne);
    }

    #[test]
    fn one_to_one_to_one_to_many_is_one_drop_unique() {
        let mut tables = shop();
        tables[1].constraints.push(ConstraintInfo {
            name: "orders_customer_id_key".into(),
            kind: ConstraintKind::Unique,
            columns: vec!["customer_id".into()],
            ..Default::default()
        });
        let cur = Design::from_schema("shop", Engine::Postgres, "shop", &tables);
        let mut d = cur.clone();
        let (o, f) = orders_fk(&d);
        assert_eq!(d.fk(o, f).unwrap().cardinality, Cardinality::OneToOne);
        d.set_cardinality(o, f, Cardinality::OneToMany).unwrap();
        let ch = diff(&cur, &d);
        assert_eq!(ch.len(), 1, "{ch:#?}");
        assert_eq!(
            pg(&ch),
            vec!["alter table shop.orders drop constraint orders_customer_id_key"]
        );
    }

    #[test]
    fn composite_fk_one_to_one_is_a_unique_index() {
        let mut d = Design::new("x", Engine::Postgres, "app");
        let a = d.add_table([0.0, 0.0]);
        let b = d.add_table([0.0, 0.0]);
        let (x, y) = (d.add_column(b).unwrap(), d.add_column(b).unwrap());
        let (ax, ay) = (d.table(a).unwrap().columns[0].id, d.add_column(a).unwrap());
        d.table_mut(a).unwrap().col_mut(ay).unwrap().pk = true;
        let f = d.add_fk((b, x), (a, ax)).unwrap();
        let fk = d.fk_mut(b, f).unwrap();
        fk.columns.push(y);
        fk.ref_columns.push(ay);
        let before = d.clone();
        d.own_all(&before);
        d.set_cardinality(b, f, Cardinality::OneToOne).unwrap();
        let ch = diff(&before, &d);
        assert!(
            matches!(&ch[..], [Change::AddIndex { index, .. }] if index.unique),
            "{ch:#?}"
        );
        d.set_cardinality(b, f, Cardinality::OneToMany).unwrap();
        assert!(diff(&before, &d).is_empty());
        // FK columns that are the primary key cannot be 1:N.
        let j = d.add_junction(a, b, None);
        assert!(j.is_none(), "b has no one-column primary key");
    }

    #[test]
    fn parent_required_toggles_not_null_per_dialect() {
        let (cur, mut d) = seeded();
        let (o, f) = orders_fk(&d);
        d.set_parent_required(o, f, false).unwrap();
        assert!(!d.fk(o, f).unwrap().parent_required);
        let ch = diff(&cur, &d);
        assert!(matches!(&ch[..], [Change::AlterColumn { new, .. }] if new.nullable));
        assert_eq!(
            pg(&ch),
            vec!["alter table shop.orders\n    alter column customer_id drop not null"]
        );
        let my = super::super::ddl_gen::ddl_for(&ch, dialect(Engine::Mysql));
        assert!(
            my[0].sql.contains("modify column customer_id integer"),
            "{my:?}"
        );
        let lite = super::super::ddl_gen::ddl_for(&ch, dialect(Engine::Sqlite));
        assert!(
            !lite[0].runnable && lite[0].sql.contains("rebuild"),
            "{lite:?}"
        );
        // And back on: SET NOT NULL.
        let cur2 = d.clone();
        d.set_parent_required(o, f, true).unwrap();
        assert!(pg(&diff(&cur2, &d))[0].ends_with("set not null"));
    }

    #[test]
    fn many_to_many_builds_a_junction_in_one_edit() {
        let (cur, mut d) = seeded();
        let (o, f) = orders_fk(&d);
        let j = d.make_many_to_many(o, f, None).unwrap();
        let jt = d.table(j).unwrap();
        assert_eq!(jt.name, "orders_customers");
        assert_eq!(jt.pk(), vec!["order_id", "customer_id"]);
        assert!(jt.fks.iter().all(|f| f.on_delete == FkAction::Cascade));
        let ch = diff(&cur, &d);
        let creates: Vec<&NewTable> = ch
            .iter()
            .filter_map(|c| match c {
                Change::CreateTable(n) => Some(n),
                _ => None,
            })
            .collect();
        assert_eq!(creates.len(), 1);
        assert_eq!(creates[0].fks.len(), 2, "both FKs inline: parents exist");
        assert_eq!(
            ch.iter()
                .filter(|c| matches!(c, Change::DropFk { .. }))
                .count(),
            1
        );
        assert_eq!(ch.len(), 2, "{ch:#?}");
        // Drawn collapsed, the junction is one N:M line.
        let mut m = d.to_model();
        assert_eq!(m.junctions().len(), 1);
        m.collapse_junctions();
        let nm: Vec<&Relation> = m.relations.iter().filter(|r| !r.hidden).collect();
        assert_eq!(nm.len(), 1);
        assert_eq!(nm[0].cardinality, Cardinality::ManyToMany);
        assert!(
            m.tables
                .iter()
                .any(|t| t.hidden && t.name == "orders_customers")
        );
    }

    #[test]
    fn junction_detection_needs_pk_of_both_fks_and_no_extra_columns() {
        let mut d = chain();
        let (a, b) = (tid(&d, "a"), tid(&d, "b"));
        let j = d.add_junction(a, b, Some("a_b")).unwrap();
        assert_eq!(d.to_model().junctions().len(), 1);
        let at = d.add_column(j).unwrap();
        d.table_mut(j).unwrap().col_mut(at).unwrap().ty = PType::TimestampTz;
        assert_eq!(d.to_model().junctions().len(), 1, "a timestamp is fine");
        d.table_mut(j).unwrap().col_mut(at).unwrap().ty = PType::Text;
        assert!(
            d.to_model().junctions().is_empty(),
            "a payload column is not"
        );
    }

    #[test]
    fn two_fks_with_the_same_name_map_to_their_own_lines() {
        let (_, mut d) = seeded();
        let (o, f1) = orders_fk(&d);
        let c = d.add_column(o).unwrap();
        let cu = tid(&d, "customers");
        let pk = cid(&d, "customers", "id");
        let f2 = d.add_fk((o, c), (cu, pk)).unwrap();
        d.fk_mut(o, f2).unwrap().name = d.fk(o, f1).unwrap().name.clone();
        let m = d.to_model();
        let ids: Vec<Option<u32>> = m.relations.iter().map(|r| r.fk_id).collect();
        assert_eq!(ids, vec![Some(f1), Some(f2)]);
        assert_eq!(m.relations[1].from_cols, vec!["column"]);
        assert_eq!(d.fk_owner(f2), Some(o));
    }

    #[test]
    fn dragging_the_child_end_to_another_column_drops_and_adds() {
        let (cur, mut d) = seeded();
        let (o, f) = orders_fk(&d);
        let billing = d.add_column(o).unwrap();
        d.table_mut(o).unwrap().col_mut(billing).unwrap().name = "billing_id".into();
        let cur = {
            let mut c = cur;
            let t = c.table_named_mut("orders").unwrap();
            let col = d.table(o).unwrap().col(billing).unwrap().clone();
            t.columns.push(DColumn {
                origin: Some("billing_id".into()),
                ..col
            });
            c
        };
        d.retarget_fk(o, f, End::Child, (o, billing)).unwrap();
        let labels: Vec<String> = diff(&cur, &d).iter().map(Change::label).collect();
        assert_eq!(
            labels,
            vec![
                "− fk orders_customer_id_fkey",
                "+ fk orders_customer_id_fkey"
            ]
        );
        let cu = tid(&d, "customers");
        assert!(
            d.retarget_fk(o, f, End::Child, (cu, cid(&d, "customers", "email")))
                .is_err()
        );
        d.retarget_fk(o, f, End::Parent, (cu, cid(&d, "customers", "email")))
            .unwrap();
        assert_eq!(
            d.fk(o, f).unwrap().ref_columns,
            vec![cid(&d, "customers", "email")]
        );
    }

    #[test]
    fn inline_refs_parse_and_create_fks() {
        let r = InlineRef::parse(" customer_id > shop.customers.id ").unwrap();
        assert_eq!(
            (
                r.column.as_str(),
                r.op.as_str(),
                r.table.as_str(),
                r.target.as_str()
            ),
            ("customer_id", ">", "shop.customers", "id")
        );
        assert_eq!(InlineRef::parse("a <> b.id").unwrap().op, "<>");
        assert!(InlineRef::parse("nonsense").is_none());
        assert!(InlineRef::parse("a > b").is_none());

        let mut d = chain();
        let (a, c) = (tid(&d, "a"), tid(&d, "c"));
        let (t, f) = d.apply_inline_ref(c, "a_id > a.id").unwrap();
        assert_eq!(t, c);
        let fk = d.fk(c, f).unwrap().clone();
        assert_eq!(fk.ref_table, a);
        let col = d.table(c).unwrap().col(fk.columns[0]).unwrap();
        assert_eq!((col.name.as_str(), col.ty), ("a_id", PType::Integer));
        let (_, f) = d.apply_inline_ref(c, "solo_id - a.id").unwrap();
        assert_eq!(d.fk(c, f).unwrap().cardinality, Cardinality::OneToOne);
        let (t, _) = d.apply_inline_ref(a, "id < c.parent_a").unwrap();
        assert_eq!(t, c);
        assert!(d.apply_inline_ref(a, "x > nope.id").is_err());
        let (j, _) = d.apply_inline_ref(a, "id <> c.id").unwrap();
        assert_eq!(d.table(j).unwrap().name, "a_c");
    }

    #[test]
    fn add_relation_and_flip_make_the_fk_column() {
        let mut d = chain();
        let (a, c) = (tid(&d, "a"), tid(&d, "c"));
        d.table_mut(a).unwrap().name = "customers".into();
        let f = d.add_relation(c, a).unwrap();
        let col = d
            .table(c)
            .unwrap()
            .col(d.fk(c, f).unwrap().columns[0])
            .unwrap();
        assert_eq!(col.name, "customer_id");
        assert_eq!(d.flip_adds_column(c, f).as_deref(), Some("customers.c_id"));
        let g = d.flip_fk(c, f).unwrap();
        assert!(d.fk(c, f).is_none());
        assert_eq!(d.fk(a, g).unwrap().ref_table, c);
        assert_eq!(singular("categories"), "category");
        assert_eq!(singular("addresses"), "address");
        assert_eq!(singular("glass"), "glass");
    }

    #[test]
    fn find_path_and_copy_join() {
        let d = chain();
        let m = d.to_model();
        let (a, c) = (
            m.tables.iter().position(|t| t.name == "a").unwrap(),
            m.tables.iter().position(|t| t.name == "c").unwrap(),
        );
        let path = m.path(c, a).unwrap();
        assert_eq!(path.len(), 2);
        assert!(
            path.iter().all(|(_, fwd)| *fwd),
            "c → b → a walks child to parent"
        );
        let sql = m.join_sql(c, &path, &|s| s.to_owned());
        assert_eq!(
            sql,
            "select *\nfrom app.c\njoin app.b on c.column = b.id\njoin app.a on b.column = a.id"
        );
        assert_eq!(m.path(a, c).unwrap().len(), 2);
        assert!(m.path(a, a).is_none());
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
