//! X5: one parsed SQL statement applied to a [`Design`] in memory. This is
//! the only file that reads the `sqlparser` AST (its shape changes between
//! minor versions; the crate is pinned in the workspace `Cargo.toml`).
//!
//! The rules follow what the engines do: unquoted PostgreSQL names fold to
//! lower case, a PostgreSQL `serial` / identity, a MySQL `AUTO_INCREMENT`,
//! a SQLite `INTEGER PRIMARY KEY [AUTOINCREMENT]` and a `nextval(…)` default
//! all end up as [`DColumn::is_auto`]; constraint names default to the
//! engine's own pattern (`t_pkey`, `t_col_fkey`, `t_ibfk_1`), so a later
//! `DROP CONSTRAINT` by that name finds them.

use sqlparser::ast::{
    AlterColumnOperation, AlterIndexOperation, AlterTableOperation, AlterTypeAddValuePosition,
    AlterTypeOperation, CheckConstraint, ColumnDef, ColumnOption, CommentObject, DataType, Expr,
    ForeignKeyConstraint, GeneratedExpressionMode, Ident, IndexColumn, ObjectName, ObjectType,
    ReferentialAction, RenameTableNameKind, Statement, TableConstraint,
    UserDefinedTypeRepresentation,
};

use crate::erd::design::{
    DCheck, DColumn, DEnum, DEnumValue, DFk, DIndex, DTable, Design, FkAction, PType,
};
use crate::model::Engine;
use dbreak_core::text::clip;

/// What became of one statement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Changed the design (or was understood and had nothing to change).
    Applied,
    /// Data / session statement (INSERT, SET, COPY, …): not part of a schema.
    Data,
    /// Understood but not part of the design (views, functions, …): a warning.
    Skipped(String),
    /// Could not be applied (unknown table, …): an error.
    Failed(String),
}

/// A foreign key waiting for its target table (a forward reference).
#[derive(Debug, Clone)]
pub struct PendingFk {
    pub owner: u32,
    pub spec: FkSpec,
    /// Statement index, for the warning when it never resolves.
    pub stmt: usize,
}

#[derive(Debug, Clone)]
pub struct FkSpec {
    pub name: Option<String>,
    pub columns: Vec<String>,
    pub ref_schema: String,
    pub ref_table: String,
    pub ref_columns: Vec<String>,
    pub on_delete: FkAction,
    pub on_update: FkAction,
}

/// The state that lives across statements of one import.
pub struct Applier<'a> {
    pub d: &'a mut Design,
    pub engine: Engine,
    pub pending: Vec<PendingFk>,
    /// Index of the statement being applied (for pending FKs).
    pub stmt: usize,
}

type Res = Result<Outcome, String>;

/// What a failed statement puts back.
enum Undo {
    Nothing,
    Table(Box<DTable>, Vec<PendingFk>),
    All(Box<Design>),
}

/// Are `a` and `b` the same name? Only PostgreSQL tells case apart (its
/// unquoted names are folded before this).
fn same_name(e: Engine, a: &str, b: &str) -> bool {
    if e == Engine::Postgres {
        a == b
    } else {
        a.eq_ignore_ascii_case(b)
    }
}

impl Applier<'_> {
    /// Apply one statement. An ALTER / DROP / RENAME that fails leaves the
    /// design as it was, as the engines do.
    pub fn apply(&mut self, st: &Statement) -> Outcome {
        let undo = self.undo_for(st);
        match self.apply_inner(st) {
            Ok(o) => o,
            Err(e) => {
                match undo {
                    Undo::Nothing => {}
                    Undo::Table(t, pending) => {
                        if let Some(now) = self.d.table_mut(t.id) {
                            *now = *t;
                        }
                        self.pending = pending;
                    }
                    Undo::All(d) => *self.d = *d,
                }
                Outcome::Failed(e)
            }
        }
    }

    fn undo_for(&self, st: &Statement) -> Undo {
        match st {
            // Dropping a column also changes the foreign keys that use it.
            Statement::AlterTable(at)
                if at
                    .operations
                    .iter()
                    .any(|o| matches!(o, AlterTableOperation::DropColumn { .. })) =>
            {
                Undo::All(Box::new(self.d.clone()))
            }
            Statement::AlterTable(at) => self
                .find_table(&at.name)
                .and_then(|id| self.d.table(id))
                .map_or(Undo::Nothing, |t| {
                    Undo::Table(Box::new(t.clone()), self.pending.clone())
                }),
            Statement::Drop { names, .. } if names.len() > 1 => Undo::All(Box::new(self.d.clone())),
            Statement::RenameTable(list) if list.len() > 1 => Undo::All(Box::new(self.d.clone())),
            _ => Undo::Nothing,
        }
    }

    fn apply_inner(&mut self, st: &Statement) -> Res {
        let out = match st {
            Statement::CreateTable(ct) => {
                if ct.query.is_some() {
                    return Ok(Outcome::Skipped(
                        "CREATE TABLE … AS SELECT: columns unknown".into(),
                    ));
                }
                if ct.temporary {
                    return Ok(Outcome::Skipped("temporary table".into()));
                }
                self.create_table(&ct.name, &ct.columns, &ct.constraints, ct.if_not_exists)?
            }
            Statement::AlterTable(at) => {
                let tid = match self.find_table(&at.name) {
                    Some(t) => t,
                    None if at.if_exists => return Ok(Outcome::Applied),
                    None => return Err(format!("ALTER TABLE: no table {}", at.name)),
                };
                let mut skipped = Vec::new();
                for op in &at.operations {
                    if let Some(s) = self.alter_table(tid, op)? {
                        skipped.push(s);
                    }
                }
                if skipped.is_empty() {
                    Outcome::Applied
                } else {
                    Outcome::Skipped(skipped.join("; "))
                }
            }
            Statement::CreateIndex(ci) => {
                let tid = self
                    .find_table(&ci.table_name)
                    .ok_or_else(|| format!("CREATE INDEX: no table {}", ci.table_name))?;
                let cols = self.index_columns(tid, &ci.columns)?;
                let Some(cols) = cols else {
                    return Ok(Outcome::Skipped(
                        "expression index (not part of the design)".into(),
                    ));
                };
                let t = self.table(tid);
                let name = match &ci.name {
                    Some(n) => self.last(n),
                    None => format!("{}_{}_idx", t.name, t_names(t, &cols).join("_")),
                };
                if t.indexes.iter().any(|i| self.same(&i.name, &name)) {
                    if ci.if_not_exists {
                        return Ok(Outcome::Applied);
                    }
                    return Err(format!("index {name} exists"));
                }
                let text = crate::erd::index_def::read(&ci.to_string(), &t_names(t, &cols));
                let id = self.d.fresh_id();
                self.table_mut(tid).indexes.push(DIndex {
                    id,
                    name,
                    columns: cols,
                    unique: ci.unique,
                    method: text.method,
                    tail: text.tail,
                    constraint: false,
                });
                self.d.sync_fks();
                Outcome::Applied
            }
            Statement::AlterIndex { name, operation } => match operation {
                AlterIndexOperation::RenameIndex { index_name } => {
                    let old = self.last(name);
                    let new = self.last(index_name);
                    let e = self.engine;
                    let mut found = false;
                    for t in &mut self.d.tables {
                        for i in &mut t.indexes {
                            if same_name(e, &i.name, &old) {
                                i.name = new.clone();
                                found = true;
                            }
                        }
                    }
                    if !found {
                        return Err(format!("ALTER INDEX: no index {old}"));
                    }
                    Outcome::Applied
                }
            },
            Statement::Drop {
                object_type,
                if_exists,
                names,
                table,
                ..
            } => self.drop(*object_type, *if_exists, names, table.as_ref())?,
            Statement::RenameTable(list) => {
                for r in list {
                    let tid = self
                        .find_table(&r.old_name)
                        .ok_or_else(|| format!("RENAME TABLE: no table {}", r.old_name))?;
                    self.rename_table(tid, &r.new_name);
                }
                Outcome::Applied
            }
            Statement::CreateType {
                name,
                representation,
            } => match representation {
                Some(UserDefinedTypeRepresentation::Enum { labels }) => {
                    let (schema, n) = self.qname(name);
                    if self
                        .d
                        .enums
                        .iter()
                        .any(|e| e.schema == schema && e.name == n)
                    {
                        return Err(format!("type {n} exists"));
                    }
                    let id = self.d.fresh_id();
                    self.d.enums.push(DEnum {
                        id,
                        schema,
                        name: n,
                        values: labels
                            .iter()
                            .map(|l| DEnumValue {
                                name: l.value.clone(),
                                note: None,
                            })
                            .collect(),
                        pos: [0.0, 0.0],
                    });
                    Outcome::Applied
                }
                _ => Outcome::Skipped("CREATE TYPE (only enums are part of the design)".into()),
            },
            Statement::AlterType(at) => {
                let (schema, n) = self.qname(&at.name);
                let Some(ei) = self
                    .d
                    .enums
                    .iter()
                    .position(|e| e.schema == schema && e.name == n)
                else {
                    return Ok(Outcome::Skipped(format!(
                        "ALTER TYPE {n}: not an enum of this design"
                    )));
                };
                match &at.operation {
                    AlterTypeOperation::AddValue(v) => {
                        let e = &mut self.d.enums[ei];
                        if e.values.iter().any(|x| x.name == v.value.value) {
                            if v.if_not_exists {
                                return Ok(Outcome::Applied);
                            }
                            return Err(format!("enum {n} already has '{}'", v.value.value));
                        }
                        let new = DEnumValue {
                            name: v.value.value.clone(),
                            note: None,
                        };
                        let at = match &v.position {
                            Some(AlterTypeAddValuePosition::Before(x)) => {
                                e.values.iter().position(|y| y.name == x.value)
                            }
                            Some(AlterTypeAddValuePosition::After(x)) => e
                                .values
                                .iter()
                                .position(|y| y.name == x.value)
                                .map(|i| i + 1),
                            None => None,
                        };
                        match at {
                            Some(i) => e.values.insert(i, new),
                            None => e.values.push(new),
                        }
                    }
                    AlterTypeOperation::RenameValue(r) => {
                        if let Some(x) = self.d.enums[ei]
                            .values
                            .iter_mut()
                            .find(|x| x.name == r.from.value)
                        {
                            x.name = r.to.value.clone();
                        }
                    }
                    AlterTypeOperation::Rename(r) => {
                        let old = self.d.enums[ei].clone();
                        let new = self.ident(&r.new_name);
                        self.d.enums[ei].name = new.clone();
                        let def = self.d.schema.clone();
                        for t in &mut self.d.tables {
                            for c in &mut t.columns {
                                if old.named_by(&c.raw, &def) {
                                    c.raw = if old.schema == def {
                                        new.clone()
                                    } else {
                                        format!("{}.{new}", old.schema)
                                    };
                                }
                            }
                        }
                    }
                }
                Outcome::Applied
            }
            Statement::Comment {
                object_type,
                object_name,
                comment,
                ..
            } => match object_type {
                CommentObject::Table => {
                    let tid = self
                        .find_table(object_name)
                        .ok_or_else(|| format!("COMMENT ON TABLE: no table {object_name}"))?;
                    self.table_mut(tid).comment = comment.clone().filter(|c| !c.is_empty());
                    Outcome::Applied
                }
                CommentObject::Column => {
                    let parts = &object_name.0;
                    if parts.len() < 2 {
                        return Err(format!("COMMENT ON COLUMN {object_name}: no table"));
                    }
                    let tname = ObjectName(parts[..parts.len() - 1].to_vec());
                    let col = self.last(object_name);
                    let tid = self
                        .find_table(&tname)
                        .ok_or_else(|| format!("COMMENT ON COLUMN: no table {tname}"))?;
                    let c = self.col_mut(tid, &col)?;
                    c.comment = comment.clone().filter(|c| !c.is_empty());
                    Outcome::Applied
                }
                _ => Outcome::Applied,
            },
            Statement::CreateSchema { .. } => Outcome::Applied,
            Statement::CreateSequence { .. } => Outcome::Data,
            Statement::CreateView(_) => {
                Outcome::Skipped("CREATE VIEW (views are not part of the design)".into())
            }
            Statement::CreateFunction(_) => Outcome::Skipped("CREATE FUNCTION skipped".into()),
            Statement::CreateTrigger(_) => Outcome::Skipped("CREATE TRIGGER skipped".into()),
            Statement::CreateExtension(_) => Outcome::Data,
            other => {
                let text = other.to_string();
                classify(&text)
            }
        };
        Ok(out)
    }

    // ------------------------------------------------------------ names

    /// An identifier as the engine stores it (unquoted PostgreSQL names fold
    /// to lower case).
    pub fn ident(&self, i: &Ident) -> String {
        if i.quote_style.is_none() && self.engine == Engine::Postgres {
            i.value.to_lowercase()
        } else {
            i.value.clone()
        }
    }

    fn last(&self, n: &ObjectName) -> String {
        n.0.last()
            .and_then(|p| p.as_ident())
            .map(|i| self.ident(i))
            .unwrap_or_default()
    }

    /// `(schema, name)`; the design's schema when not qualified.
    pub fn qname(&self, n: &ObjectName) -> (String, String) {
        let parts: Vec<String> =
            n.0.iter()
                .filter_map(|p| p.as_ident().map(|i| self.ident(i)))
                .collect();
        match parts.as_slice() {
            [] => (self.d.schema.clone(), String::new()),
            [one] => (self.d.schema.clone(), one.clone()),
            [.., s, t] => (s.clone(), t.clone()),
        }
    }

    fn same(&self, a: &str, b: &str) -> bool {
        same_name(self.engine, a, b)
    }

    pub fn find_table(&self, n: &ObjectName) -> Option<u32> {
        let (s, t) = self.qname(n);
        self.find_table_by(&s, &t)
    }

    fn find_table_by(&self, s: &str, t: &str) -> Option<u32> {
        self.d
            .tables
            .iter()
            .find(|x| self.same(&x.schema, s) && self.same(&x.name, t))
            .map(|x| x.id)
    }

    fn table(&self, tid: u32) -> &DTable {
        self.d.table(tid).unwrap_or_else(|| unreachable_table())
    }

    fn table_mut(&mut self, tid: u32) -> &mut DTable {
        match self.d.table_mut(tid) {
            Some(t) => t,
            None => unreachable_table(),
        }
    }

    fn col_id(&self, tid: u32, name: &str) -> Option<u32> {
        self.table(tid)
            .columns
            .iter()
            .find(|c| self.same(&c.name, name))
            .map(|c| c.id)
    }

    fn col_mut(&mut self, tid: u32, name: &str) -> Result<&mut DColumn, String> {
        let id = self
            .col_id(tid, name)
            .ok_or_else(|| format!("no column {}.{name}", self.table(tid).name))?;
        self.table_mut(tid)
            .col_mut(id)
            .ok_or_else(|| format!("no column {name}"))
    }

    // ------------------------------------------------------------ CREATE TABLE

    fn create_table(
        &mut self,
        name: &ObjectName,
        columns: &[ColumnDef],
        constraints: &[TableConstraint],
        if_not_exists: bool,
    ) -> Res {
        let (schema, tname) = self.qname(name);
        if self.find_table_by(&schema, &tname).is_some() {
            if if_not_exists {
                return Ok(Outcome::Applied);
            }
            return Err(format!("table {tname} exists"));
        }
        let tid = self.d.fresh_id();
        let pos = next_pos(self.d);
        self.d.tables.push(DTable {
            id: tid,
            schema,
            name: tname,
            pos,
            ..Default::default()
        });
        let mut skipped = Vec::new();
        for def in columns {
            self.add_column(tid, def)?;
        }
        for c in constraints {
            if let Some(s) = self.add_constraint(tid, c)? {
                skipped.push(s);
            }
        }
        // SQLite: a lone INTEGER PRIMARY KEY is the rowid (fills itself in).
        if self.engine == Engine::Sqlite {
            let t = self.table_mut(tid);
            let pk: Vec<usize> = (0..t.columns.len()).filter(|i| t.columns[*i].pk).collect();
            if let [i] = pk.as_slice() {
                let c = &mut t.columns[*i];
                if c.raw.trim().eq_ignore_ascii_case("integer") {
                    c.auto = true;
                    c.nullable = false;
                }
            }
        }
        self.resolve_pending();
        self.d.sync_fks();
        Ok(if skipped.is_empty() {
            Outcome::Applied
        } else {
            Outcome::Skipped(skipped.join("; "))
        })
    }

    /// The type of a column: `(portable type, engine text, auto)`.
    fn column_type(&self, dt: &DataType) -> (PType, String, bool) {
        if let DataType::Custom(n, args) = dt
            && args.is_empty()
        {
            let base = self.last(n).to_ascii_lowercase();
            match base.as_str() {
                "serial" | "serial4" => return (PType::Serial, String::new(), false),
                "bigserial" | "serial8" => return (PType::BigSerial, String::new(), false),
                "smallserial" | "serial2" => return (PType::SmallInt, "smallint".into(), true),
                _ => {}
            }
            // An enum or other user type: keep the name as written.
            let (s, t) = self.qname(n);
            let raw = if n.0.len() > 1 { format!("{s}.{t}") } else { t };
            return (PType::Custom, raw, false);
        }
        let raw = lower_outside_quotes(&dt.to_string());
        (PType::parse(&raw), raw, false)
    }

    /// Add `def` to table `tid`.
    fn add_column(&mut self, tid: u32, def: &ColumnDef) -> Result<(), String> {
        let name = self.ident(&def.name);
        if self.col_id(tid, &name).is_some() {
            return Err(format!("column {name} exists"));
        }
        let (ty, raw, auto) = self.column_type(&def.data_type);
        let id = self.d.fresh_id();
        self.table_mut(tid).columns.push(DColumn {
            id,
            name: name.clone(),
            ty,
            raw,
            nullable: true,
            auto,
            ..Default::default()
        });
        let opts: Vec<(Option<String>, ColumnOption)> = def
            .options
            .iter()
            .map(|o| (o.name.as_ref().map(|n| self.ident(n)), o.option.clone()))
            .collect();
        self.column_options(tid, id, &opts)
    }

    /// Apply column options (inline constraints) to column `cid`.
    fn column_options(
        &mut self,
        tid: u32,
        cid: u32,
        opts: &[(Option<String>, ColumnOption)],
    ) -> Result<(), String> {
        let tname = self.table(tid).name.clone();
        let cname = self
            .table(tid)
            .col(cid)
            .map(|c| c.name.clone())
            .unwrap_or_default();
        for (cons, o) in opts {
            match o {
                ColumnOption::Null => self.set_col(tid, cid, |c| c.nullable = true),
                ColumnOption::NotNull => self.set_col(tid, cid, |c| c.nullable = false),
                ColumnOption::Default(e) => {
                    let text = e.to_string();
                    if text
                        .trim_start()
                        .to_ascii_lowercase()
                        .starts_with("nextval(")
                    {
                        self.set_col(tid, cid, |c| {
                            c.auto = true;
                            c.default = None;
                        });
                    } else {
                        self.set_col(tid, cid, |c| c.default = Some(text));
                    }
                }
                ColumnOption::PrimaryKey(_) => {
                    self.set_col(tid, cid, |c| {
                        c.pk = true;
                        c.nullable = false;
                    });
                    let n = cons.clone().unwrap_or_else(|| self.pk_default(&tname));
                    self.table_mut(tid).pk_name = Some(n);
                }
                ColumnOption::Unique(_) => {
                    let n = cons
                        .clone()
                        .unwrap_or_else(|| self.unique_default(&tname, &cname));
                    self.set_col(tid, cid, |c| {
                        c.unique = true;
                        c.unique_name = Some(n);
                    });
                }
                ColumnOption::ForeignKey(fk) => {
                    let mut spec = self.fk_spec(fk);
                    if spec.name.is_none() {
                        spec.name = cons.clone();
                    }
                    spec.columns = vec![cname.clone()];
                    self.add_fk(tid, spec)?;
                }
                ColumnOption::Check(ck) => {
                    let name = cons
                        .clone()
                        .or_else(|| ck.name.as_ref().map(|n| self.ident(n)));
                    self.table_mut(tid).checks.push(check(name, ck));
                }
                ColumnOption::Comment(s) => {
                    let s = s.clone();
                    self.set_col(tid, cid, |c| c.comment = Some(s).filter(|s| !s.is_empty()));
                }
                ColumnOption::Generated {
                    generation_expr: None,
                    ..
                }
                | ColumnOption::Identity(_) => self.set_col(tid, cid, |c| c.auto = true),
                ColumnOption::Generated {
                    generation_expr: Some(e),
                    generation_expr_mode,
                    ..
                } => {
                    let kind = match (generation_expr_mode, self.engine) {
                        (Some(GeneratedExpressionMode::Stored), _) | (None, Engine::Postgres) => {
                            "stored"
                        }
                        _ => "virtual",
                    };
                    let g = format!("({e}) {kind}");
                    self.set_col(tid, cid, |c| c.generated = Some(g));
                }
                ColumnOption::OnUpdate(e) => {
                    let a = format!("on update {e}");
                    self.set_col(tid, cid, |c| c.attrs.push(a));
                }
                ColumnOption::DialectSpecific(tokens) => {
                    let auto = tokens.iter().any(|t| {
                        let s = t.to_string().to_ascii_uppercase();
                        s == "AUTO_INCREMENT" || s == "AUTOINCREMENT"
                    });
                    if auto {
                        self.set_col(tid, cid, |c| c.auto = true);
                    }
                }
                // Collation, character set, ON UPDATE, storage options:
                // not part of the design, nothing to report.
                _ => {}
            }
        }
        Ok(())
    }

    fn set_col(&mut self, tid: u32, cid: u32, f: impl FnOnce(&mut DColumn)) {
        if let Some(c) = self.table_mut(tid).col_mut(cid) {
            f(c);
        }
    }

    fn pk_default(&self, table: &str) -> String {
        match self.engine {
            Engine::Mysql => "PRIMARY".into(),
            _ => format!("{table}_pkey"),
        }
    }

    fn unique_default(&self, table: &str, col: &str) -> String {
        match self.engine {
            Engine::Mysql => col.to_owned(),
            _ => format!("{table}_{col}_key"),
        }
    }

    fn index_columns(&self, tid: u32, cols: &[IndexColumn]) -> Result<Option<Vec<u32>>, String> {
        let mut out = Vec::new();
        for c in cols {
            let name = match &c.column.expr {
                Expr::Identifier(i) => self.ident(i),
                Expr::CompoundIdentifier(v) => v.last().map(|i| self.ident(i)).unwrap_or_default(),
                _ => return Ok(None),
            };
            let id = self
                .col_id(tid, &name)
                .ok_or_else(|| format!("no column {}.{name}", self.table(tid).name))?;
            out.push(id);
        }
        Ok(Some(out))
    }

    fn names(&self, idents: &[Ident]) -> Vec<String> {
        idents.iter().map(|i| self.ident(i)).collect()
    }

    fn fk_spec(&self, fk: &ForeignKeyConstraint) -> FkSpec {
        let (rs, rt) = self.qname(&fk.foreign_table);
        FkSpec {
            name: fk.name.as_ref().map(|n| self.ident(n)),
            columns: self.names(&fk.columns),
            ref_schema: rs,
            ref_table: rt,
            ref_columns: self.names(&fk.referred_columns),
            on_delete: fk.on_delete.map(action).unwrap_or_default(),
            on_update: fk.on_update.map(action).unwrap_or_default(),
        }
    }

    /// A table-level constraint; returns a note when it was left out.
    fn add_constraint(&mut self, tid: u32, c: &TableConstraint) -> Result<Option<String>, String> {
        let tname = self.table(tid).name.clone();
        match c {
            TableConstraint::PrimaryKey(pk) => {
                let Some(cols) = self.index_columns(tid, &pk.columns)? else {
                    return Ok(Some("expression primary key skipped".into()));
                };
                let t = self.table_mut(tid);
                for c in &mut t.columns {
                    c.pk = cols.contains(&c.id);
                    if c.pk {
                        c.nullable = false;
                    }
                }
                let n = pk
                    .name
                    .as_ref()
                    .map(|n| self.ident(n))
                    .unwrap_or_else(|| self.pk_default(&tname));
                self.table_mut(tid).pk_name = Some(n);
            }
            TableConstraint::Unique(u) => {
                let Some(cols) = self.index_columns(tid, &u.columns)? else {
                    return Ok(Some("expression unique key skipped".into()));
                };
                let given = u
                    .name
                    .as_ref()
                    .or(u.index_name.as_ref())
                    .map(|n| self.ident(n));
                if let [one] = cols.as_slice() {
                    let cname = self
                        .table(tid)
                        .col(*one)
                        .map(|c| c.name.clone())
                        .unwrap_or_default();
                    let n = given.unwrap_or_else(|| self.unique_default(&tname, &cname));
                    self.set_col(tid, *one, |c| {
                        c.unique = true;
                        c.unique_name = Some(n);
                    });
                } else {
                    let n = given.unwrap_or_else(|| {
                        format!("{tname}_{}_key", t_names(self.table(tid), &cols).join("_"))
                    });
                    let id = self.d.fresh_id();
                    self.table_mut(tid).indexes.push(DIndex {
                        id,
                        name: n,
                        columns: cols,
                        unique: true,
                        constraint: true,
                        ..Default::default()
                    });
                }
            }
            TableConstraint::ForeignKey(fk) => {
                let spec = self.fk_spec(fk);
                self.add_fk(tid, spec)?;
            }
            TableConstraint::Check(ck) => {
                let name = ck.name.as_ref().map(|n| self.ident(n));
                self.table_mut(tid).checks.push(check(name, ck));
            }
            TableConstraint::Index(ix) => {
                let Some(cols) = self.index_columns(tid, &ix.columns)? else {
                    return Ok(Some("expression index skipped".into()));
                };
                let n = ix.name.as_ref().map(|n| self.ident(n)).unwrap_or_else(|| {
                    t_names(self.table(tid), &cols)
                        .first()
                        .cloned()
                        .unwrap_or_default()
                });
                let id = self.d.fresh_id();
                self.table_mut(tid).indexes.push(DIndex {
                    id,
                    name: n,
                    columns: cols,
                    ..Default::default()
                });
            }
            other => {
                let s = other.to_string();
                return Ok(Some(format!(
                    "{tname}: constraint not part of the design: {}",
                    clip(&s, 60)
                )));
            }
        }
        self.d.sync_fks();
        Ok(None)
    }

    /// Add an FK to `tid`, or queue it when its target does not exist yet.
    fn add_fk(&mut self, tid: u32, spec: FkSpec) -> Result<(), String> {
        let Some(rt) = self.find_table_by(&spec.ref_schema, &spec.ref_table) else {
            self.pending.push(PendingFk {
                owner: tid,
                spec,
                stmt: self.stmt,
            });
            return Ok(());
        };
        self.add_fk_to(tid, rt, spec)
    }

    fn add_fk_to(&mut self, tid: u32, rt: u32, spec: FkSpec) -> Result<(), String> {
        let tname = self.table(tid).name.clone();
        let cols: Vec<u32> = spec
            .columns
            .iter()
            .map(|n| {
                self.col_id(tid, n)
                    .ok_or_else(|| format!("foreign key: no column {tname}.{n}"))
            })
            .collect::<Result<_, _>>()?;
        let refs: Vec<u32> = if spec.ref_columns.is_empty() {
            self.table(rt)
                .columns
                .iter()
                .filter(|c| c.pk)
                .map(|c| c.id)
                .collect()
        } else {
            spec.ref_columns
                .iter()
                .map(|n| {
                    self.col_id(rt, n)
                        .ok_or_else(|| format!("foreign key: no column {}.{n}", spec.ref_table))
                })
                .collect::<Result<_, _>>()?
        };
        if refs.len() != cols.len() {
            return Err(format!(
                "foreign key on {tname}: {} column(s) refer to {} key column(s)",
                cols.len(),
                refs.len()
            ));
        }
        let name = match spec.name {
            Some(n) => n,
            None => match self.engine {
                Engine::Mysql => (1..)
                    .map(|i| format!("{tname}_ibfk_{i}"))
                    .find(|n| !self.table(tid).fks.iter().any(|f| &f.name == n))
                    .unwrap_or_default(),
                _ => format!("{tname}_{}_fkey", spec.columns.join("_")),
            },
        };
        let id = self.d.fresh_id();
        self.table_mut(tid).fks.push(DFk {
            id,
            name,
            columns: cols,
            ref_table: rt,
            ref_columns: refs,
            on_delete: spec.on_delete,
            on_update: spec.on_update,
            ..Default::default()
        });
        self.d.sync_fks();
        Ok(())
    }

    /// Retry queued FKs whose target table exists now.
    pub fn resolve_pending(&mut self) {
        let pending = std::mem::take(&mut self.pending);
        for p in pending {
            if self.d.table(p.owner).is_none() {
                continue;
            }
            match self.find_table_by(&p.spec.ref_schema, &p.spec.ref_table) {
                Some(rt) => {
                    // A failure here surfaces as an unresolved FK at the end.
                    if self.add_fk_to(p.owner, rt, p.spec.clone()).is_err() {
                        self.pending.push(p);
                    }
                }
                None => self.pending.push(p),
            }
        }
    }

    // ------------------------------------------------------------ ALTER TABLE

    fn rename_table(&mut self, tid: u32, to: &ObjectName) {
        let (s, n) = self.qname(to);
        let qualified = to.0.len() > 1;
        let t = self.table_mut(tid);
        t.name = n;
        if qualified {
            t.schema = s;
        }
    }

    /// One ALTER TABLE operation; `Some(note)` when it was left out.
    fn alter_table(
        &mut self,
        tid: u32,
        op: &AlterTableOperation,
    ) -> Result<Option<String>, String> {
        let tname = self.table(tid).name.clone();
        match op {
            AlterTableOperation::AddColumn {
                if_not_exists,
                column_def,
                ..
            } => {
                let n = self.ident(&column_def.name);
                if *if_not_exists && self.col_id(tid, &n).is_some() {
                    return Ok(None);
                }
                self.add_column(tid, column_def)?;
                self.d.sync_fks();
                return Ok(None);
            }
            AlterTableOperation::DropColumn {
                column_names,
                if_exists,
                ..
            } => {
                for c in column_names {
                    let n = self.ident(c);
                    match self.col_id(tid, &n) {
                        Some(cid) => self.d.remove_column(tid, cid),
                        None if *if_exists => {}
                        None => return Err(format!("DROP COLUMN: no column {tname}.{n}")),
                    }
                }
            }
            AlterTableOperation::RenameColumn {
                old_column_name,
                new_column_name,
            } => {
                let old = self.ident(old_column_name);
                let new = self.ident(new_column_name);
                self.col_mut(tid, &old)?.name = new;
            }
            AlterTableOperation::RenameTable { table_name } => {
                let to = match table_name {
                    RenameTableNameKind::As(n) | RenameTableNameKind::To(n) => n,
                };
                self.rename_table(tid, to);
            }
            AlterTableOperation::AlterColumn { column_name, op } => {
                let n = self.ident(column_name);
                let cid = self
                    .col_id(tid, &n)
                    .ok_or_else(|| format!("ALTER COLUMN: no column {tname}.{n}"))?;
                match op {
                    AlterColumnOperation::SetNotNull => {
                        self.set_col(tid, cid, |c| c.nullable = false)
                    }
                    AlterColumnOperation::DropNotNull => {
                        self.set_col(tid, cid, |c| c.nullable = true)
                    }
                    AlterColumnOperation::SetDefault { value } => {
                        let opt = vec![(None, ColumnOption::Default(value.clone()))];
                        self.column_options(tid, cid, &opt)?;
                    }
                    AlterColumnOperation::DropDefault => {
                        self.set_col(tid, cid, |c| c.default = None)
                    }
                    AlterColumnOperation::SetDataType { data_type, .. } => {
                        let (ty, raw, auto) = self.column_type(data_type);
                        self.set_col(tid, cid, |c| {
                            c.ty = ty;
                            c.raw = raw;
                            c.auto = c.auto || auto;
                        });
                    }
                    AlterColumnOperation::AddGenerated { .. } => {
                        self.set_col(tid, cid, |c| c.auto = true)
                    }
                    AlterColumnOperation::GenericOptions { .. } => {
                        return Ok(Some(format!("{tname}.{n}: column options skipped")));
                    }
                }
            }
            AlterTableOperation::ModifyColumn {
                col_name,
                data_type,
                options,
                ..
            } => {
                let n = self.ident(col_name);
                self.redefine(tid, &n, &n, data_type, options)?;
            }
            AlterTableOperation::ChangeColumn {
                old_name,
                new_name,
                data_type,
                options,
                ..
            } => {
                let old = self.ident(old_name);
                let new = self.ident(new_name);
                self.redefine(tid, &old, &new, data_type, options)?;
            }
            AlterTableOperation::AddConstraint { constraint, .. } => {
                return self.add_constraint(tid, constraint);
            }
            AlterTableOperation::DropConstraint {
                if_exists, name, ..
            } => {
                let n = self.ident(name);
                if !self.drop_constraint(tid, &n) && !*if_exists {
                    return Err(format!("DROP CONSTRAINT: no constraint {n} on {tname}"));
                }
            }
            AlterTableOperation::DropPrimaryKey { .. } => {
                let t = self.table_mut(tid);
                for c in &mut t.columns {
                    c.pk = false;
                }
                t.pk_name = None;
            }
            AlterTableOperation::DropForeignKey { name, .. } => {
                let n = self.ident(name);
                let e = self.engine;
                let t = self.table_mut(tid);
                let before = t.fks.len();
                t.fks.retain(|f| !same_name(e, &f.name, &n));
                if t.fks.len() == before {
                    return Err(format!("DROP FOREIGN KEY: no foreign key {n} on {tname}"));
                }
            }
            AlterTableOperation::DropIndex { name } => {
                let n = self.ident(name);
                if !self.drop_constraint(tid, &n) {
                    return Err(format!("DROP INDEX: no index {n} on {tname}"));
                }
            }
            AlterTableOperation::RenameConstraint { old_name, new_name } => {
                let old = self.ident(old_name);
                let new = self.ident(new_name);
                let e = self.engine;
                let is_old = |n: &str| same_name(e, n, &old);
                let t = self.table_mut(tid);
                let mut found = false;
                for f in &mut t.fks {
                    if is_old(&f.name) {
                        f.name = new.clone();
                        found = true;
                    }
                }
                for i in &mut t.indexes {
                    if is_old(&i.name) {
                        i.name = new.clone();
                        found = true;
                    }
                }
                for c in &mut t.checks {
                    if c.name.as_deref().is_some_and(is_old) {
                        c.name = Some(new.clone());
                        found = true;
                    }
                }
                for c in &mut t.columns {
                    if c.unique_name.as_deref().is_some_and(is_old) {
                        c.unique_name = Some(new.clone());
                        found = true;
                    }
                }
                if t.pk_name.as_deref().is_some_and(is_old) {
                    t.pk_name = Some(new.clone());
                    found = true;
                }
                if !found {
                    return Err(format!("RENAME CONSTRAINT: no constraint {old} on {tname}"));
                }
            }
            other => {
                return Ok(Some(format!(
                    "{tname}: ALTER TABLE {} skipped",
                    clip(&other.to_string(), 40)
                )));
            }
        }
        self.d.sync_fks();
        Ok(None)
    }

    /// MySQL MODIFY / CHANGE: the column gets a new definition (same id).
    fn redefine(
        &mut self,
        tid: u32,
        old: &str,
        new: &str,
        dt: &DataType,
        options: &[ColumnOption],
    ) -> Result<(), String> {
        let (ty, raw, auto) = self.column_type(dt);
        let c = self.col_mut(tid, old)?;
        let cid = c.id;
        c.name = new.to_owned();
        c.ty = ty;
        c.raw = raw;
        c.auto = auto;
        c.nullable = true;
        c.default = None;
        c.comment = None;
        let opts: Vec<(Option<String>, ColumnOption)> =
            options.iter().map(|o| (None, o.clone())).collect();
        self.column_options(tid, cid, &opts)?;
        Ok(())
    }

    /// Drop a constraint / index named `n` on table `tid`; `false` if none.
    fn drop_constraint(&mut self, tid: u32, n: &str) -> bool {
        let e = self.engine;
        let is_n = |x: &str| same_name(e, x, n);
        let t = self.table_mut(tid);
        let before = (t.fks.len(), t.indexes.len(), t.checks.len());
        t.fks.retain(|f| !is_n(&f.name));
        t.indexes.retain(|i| !is_n(&i.name));
        t.checks.retain(|c| !c.name.as_deref().is_some_and(is_n));
        let mut found = before != (t.fks.len(), t.indexes.len(), t.checks.len());
        for c in &mut t.columns {
            if c.unique && c.unique_name.as_deref().is_some_and(is_n) {
                c.unique = false;
                c.unique_name = None;
                found = true;
            }
        }
        if t.pk_name.as_deref().is_some_and(is_n) {
            for c in &mut t.columns {
                c.pk = false;
            }
            t.pk_name = None;
            found = true;
        }
        found
    }

    // ------------------------------------------------------------ DROP

    fn drop(
        &mut self,
        kind: ObjectType,
        if_exists: bool,
        names: &[ObjectName],
        table: Option<&ObjectName>,
    ) -> Res {
        match kind {
            ObjectType::Table => {
                for n in names {
                    match self.find_table(n) {
                        Some(tid) => self.d.remove_table(tid),
                        None if if_exists => {}
                        None => return Err(format!("DROP TABLE: no table {n}")),
                    }
                }
            }
            ObjectType::Index => {
                for n in names {
                    let iname = self.last(n);
                    let owner = match table {
                        Some(t) => self.find_table(t),
                        None => self
                            .d
                            .tables
                            .iter()
                            .find(|t| {
                                t.indexes.iter().any(|i| self.same(&i.name, &iname))
                                    || t.columns.iter().any(|c| {
                                        c.unique_name
                                            .as_deref()
                                            .is_some_and(|u| self.same(u, &iname))
                                    })
                            })
                            .map(|t| t.id),
                    };
                    let dropped = owner.is_some_and(|tid| self.drop_constraint(tid, &iname));
                    if !dropped && !if_exists {
                        return Err(format!("DROP INDEX: no index {iname}"));
                    }
                }
            }
            ObjectType::Type => {
                for n in names {
                    let (s, t) = self.qname(n);
                    let before = self.d.enums.len();
                    let en = self.engine;
                    self.d
                        .enums
                        .retain(|e| !(same_name(en, &e.schema, &s) && same_name(en, &e.name, &t)));
                    if self.d.enums.len() == before && !if_exists {
                        return Ok(Outcome::Skipped(format!(
                            "DROP TYPE {t}: not an enum of this design"
                        )));
                    }
                }
            }
            ObjectType::Schema => {
                for n in names {
                    let s = self.last(n);
                    let ids: Vec<u32> = self
                        .d
                        .tables
                        .iter()
                        .filter(|t| self.same(&t.schema, &s))
                        .map(|t| t.id)
                        .collect();
                    for id in ids {
                        self.d.remove_table(id);
                    }
                    let en = self.engine;
                    self.d.enums.retain(|e| !same_name(en, &e.schema, &s));
                }
            }
            ObjectType::Sequence => return Ok(Outcome::Data),
            _ => {
                return Ok(Outcome::Skipped(format!(
                    "DROP {kind}: not part of the design"
                )));
            }
        }
        self.d.sync_fks();
        Ok(Outcome::Applied)
    }
}

fn unreachable_table() -> ! {
    // Table ids come from `find_table` / `fresh_id` within one statement.
    panic!("sqlimport: table id vanished while applying a statement")
}

fn t_names(t: &DTable, ids: &[u32]) -> Vec<String> {
    ids.iter()
        .filter_map(|i| t.col(*i).map(|c| c.name.clone()))
        .collect()
}

fn check(name: Option<String>, ck: &CheckConstraint) -> DCheck {
    DCheck {
        name,
        expr: ck.expr.to_string(),
    }
}

fn action(a: ReferentialAction) -> FkAction {
    match a {
        ReferentialAction::Restrict => FkAction::Restrict,
        ReferentialAction::Cascade => FkAction::Cascade,
        ReferentialAction::SetNull => FkAction::SetNull,
        ReferentialAction::NoAction => FkAction::NoAction,
        ReferentialAction::SetDefault => FkAction::SetDefault,
    }
}

/// A grid position for a new card (a later auto-layout replaces it).
fn next_pos(d: &Design) -> [f32; 2] {
    let i = d.tables.len() as f32;
    [(i % 4.0) * 280.0, (i / 4.0).floor() * 260.0]
}

/// Lower-case a type text outside quotes, no space after commas
/// (`ENUM('New', 'b')` → `enum('New','b')`).
pub fn lower_outside_quotes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut quote: Option<char> = None;
    for ch in s.chars() {
        match quote {
            Some(q) => {
                if ch == q {
                    quote = None;
                }
                out.push(ch);
            }
            None => {
                if ch == '\'' || ch == '"' || ch == '`' {
                    quote = Some(ch);
                }
                if ch == ' ' && out.ends_with(',') {
                    continue;
                }
                out.extend(ch.to_lowercase());
            }
        }
    }
    out
}

/// Statements the AST maps no further: data / session ones are not part of
/// a schema; anything else is reported.
pub fn classify(text: &str) -> Outcome {
    let words: Vec<String> = text
        .split_whitespace()
        .take(3)
        .map(|w| {
            w.trim_matches(|c: char| !c.is_alphanumeric() && c != '_')
                .to_ascii_lowercase()
        })
        .collect();
    let first = words.first().map(String::as_str).unwrap_or("");
    const DATA: [&str; 26] = [
        "insert",
        "update",
        "delete",
        "select",
        "with",
        "set",
        "copy",
        "begin",
        "start",
        "commit",
        "rollback",
        "end",
        "analyze",
        "vacuum",
        "pragma",
        "use",
        "grant",
        "revoke",
        "lock",
        "unlock",
        "savepoint",
        "release",
        "values",
        "truncate",
        "show",
        "reset",
    ];
    if DATA.contains(&first) || matches!(first, "explain" | "call" | "load" | "replace" | "merge") {
        return Outcome::Data;
    }
    let second = words.get(1).map(String::as_str).unwrap_or("");
    if first == "alter" && second == "sequence" || first == "alter" && second == "owner" {
        return Outcome::Data;
    }
    if first == "do" {
        return Outcome::Skipped("DO block skipped (procedural code)".into());
    }
    let head: Vec<String> = text
        .split_whitespace()
        .take(3)
        .map(|w| w.to_ascii_uppercase())
        .collect();
    Outcome::Skipped(format!(
        "{} skipped (not part of the design)",
        head.join(" ")
    ))
}
