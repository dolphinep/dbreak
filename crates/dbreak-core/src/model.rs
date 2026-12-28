//! The data model shared by every layer (X7): engines, result pages, the
//! catalog (tables, columns, keys, indexes, routines) and DML statements.
//! Pure data: no I/O, no UI. Moved out of `driver/mod.rs` and
//! `workspace.rs` so the pure modules no longer depend on the driver.

use serde::{Deserialize, Serialize};

use crate::dialect::Dialect;
pub use crate::rows::{RowRef, Rows, Value};

/// Database engine of a data source (`kind` in workspace.toml).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    #[default]
    Postgres,
    Sqlite,
    /// MySQL and MariaDB (same wire protocol).
    Mysql,
    /// X9 (3): DuckDB, in process: a `.duckdb` file, in-memory, or data
    /// files (CSV / Parquet / JSON) opened as views.
    Duckdb,
}

impl Engine {
    pub const ALL: [Engine; 4] = [
        Engine::Postgres,
        Engine::Sqlite,
        Engine::Mysql,
        Engine::Duckdb,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Engine::Postgres => "PostgreSQL",
            Engine::Sqlite => "SQLite",
            Engine::Mysql => "MySQL",
            Engine::Duckdb => "DuckDB",
        }
    }

    /// Short tag for the explorer root.
    pub fn short(self) -> &'static str {
        match self {
            Engine::Postgres => "pg",
            Engine::Sqlite => "sqlite",
            Engine::Mysql => "mysql",
            Engine::Duckdb => "duckdb",
        }
    }

    /// The engine talks to a server (host, port, user, TLS, SSH).
    pub fn networked(self) -> bool {
        !matches!(self, Engine::Sqlite | Engine::Duckdb)
    }

    pub fn default_port(self) -> u16 {
        match self {
            Engine::Postgres => 5432,
            Engine::Sqlite => 0,
            Engine::Mysql => 3306,
            Engine::Duckdb => 0,
        }
    }
}

/// What a column's values are, for alignment, sorting, stats and export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TypeKind {
    Number,
    #[default]
    Text,
    /// date / time / timestamp: compared chronologically.
    Date,
    Json,
    Bool,
    Bytes,
}

/// Default page size (same default a DataGrip user sees).
pub const DEFAULT_PAGE_SIZE: usize = 500;

/// How a `Run` request turns a statement into one page of rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    /// Console statement: executed exactly as written, the whole result is
    /// streamed, `offset` rows are skipped client-side, the exact total is known.
    Console,
    /// Table opened from the explorer: the SQL already carries
    /// `OFFSET … LIMIT page_size + 1`; the extra row is a look-ahead that
    /// tells the UI "there is more" (total shown as "N+").
    Table,
    /// Last page of a console/table statement: stream everything through a
    /// ring buffer of `page_size` rows and keep the tail.
    LastPage,
    /// X9: console statement, sent exactly as written, with a stream cut:
    /// `offset` rows are skipped client-side, `page_size` rows are kept and
    /// one more is read as a look-ahead. When more rows remain, a read keeps
    /// the rest open on the session (the next `Stream` request at that
    /// offset continues it) and the page says "N+"; a write is read to the
    /// end (stopping it would undo it). See `docs/SAFETY.md`.
    Stream,
}

/// X9: the page of a stream cut: `rows` from `offset`, `more` = the
/// look-ahead found another row (total shown as "N+").
pub fn cut_page(
    columns: Vec<Column>,
    rows: impl Into<Rows>,
    offset: usize,
    page_size: usize,
    more: bool,
) -> Page {
    let rows = rows.into().typed(columns.iter().map(|c| c.kind));
    let end = offset + rows.len();
    Page {
        columns,
        rows,
        offset,
        page_size,
        total: if more { end + 1 } else { end },
        precise: !more,
    }
}

/// One DML statement of a submit, with text-format bind parameters.
#[derive(Debug, Clone)]
pub struct Dml {
    pub sql: String,
    /// Same statement with literals instead of placeholders, for display only.
    pub preview: String,
    pub params: Vec<Option<String>>,
    /// Rows the statement must touch; a mismatch rolls the submit back.
    pub expected: u64,
}

#[derive(Debug, Clone, Default)]
pub struct Column {
    pub name: String,
    pub type_name: String,
    /// What the values are, from the dialect's type mapping.
    pub kind: TypeKind,
}

impl Column {
    pub fn new(name: impl Into<String>, type_name: impl Into<String>, d: &dyn Dialect) -> Self {
        let type_name = type_name.into();
        Self {
            name: name.into(),
            kind: d.kind_of(&type_name),
            type_name,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Page {
    pub columns: Vec<Column>,
    /// X9 (2): the cells, packed (see [`crate::rows`]); NULL = `Value::Null`.
    pub rows: Rows,
    pub offset: usize,
    pub page_size: usize,
    /// Rows known to exist in total; `precise == false` means "at least".
    pub total: usize,
    pub precise: bool,
}

/// One table / view / materialized view with everything the explorer, the
/// DDL generator and completion need. Loaded in one go at connect time
/// (five catalog queries), the way DataGrip introspects up front.
#[derive(Debug, Clone, Default)]
pub struct TableInfo {
    pub oid: u32,
    pub schema: String,
    pub name: String,
    /// `TABLE`, `VIEW`, `MATERIALIZED VIEW`, `PARTITIONED TABLE`, `FOREIGN TABLE`
    pub kind: String,
    pub comment: Option<String>,
    pub columns: Vec<ColumnInfo>,
    pub constraints: Vec<ConstraintInfo>,
    pub indexes: Vec<IndexInfo>,
    pub view_def: Option<String>,
    /// The engine's own DDL text when it keeps one (SQLite `sqlite_master.sql`
    /// + its indexes, MySQL `SHOW CREATE TABLE`); `None` = generate it.
    pub ddl: Option<String>,
    /// Planner estimate of the row count (`pg_class.reltuples`); `None` when
    /// the table was never analysed.
    pub row_estimate: Option<i64>,
}

#[derive(Debug, Clone, Default)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub is_pk: bool,
    /// The column has a DEFAULT (serial, now(), …), so new rows may omit it.
    pub has_default: bool,
    pub default: Option<String>,
    /// `a` always / `d` by default.
    pub identity: String,
    /// `s` stored / `v` virtual; the expression is `default`.
    pub generated: String,
    pub comment: Option<String>,
    /// Column attributes no other field has (MySQL: `collate …` when it is
    /// not the table's, `on update …`), as SQL.
    pub attrs: Vec<String>,
}

/// What a constraint is (review S13: one enum instead of catalog letters
/// compared as strings). Engines map their catalog codes with
/// [`ConstraintKind::from_code`] (PostgreSQL `pg_constraint.contype`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ConstraintKind {
    Primary,
    Foreign,
    Unique,
    Check,
    /// PostgreSQL `EXCLUDE` constraints.
    Exclusion,
    /// Anything else, with the engine's code (for example PostgreSQL `t`,
    /// a constraint trigger); empty when unknown.
    Other(String),
}

impl Default for ConstraintKind {
    fn default() -> Self {
        Self::Other(String::new())
    }
}

impl ConstraintKind {
    /// From the one-letter catalog code (`p` `f` `u` `c` `x`).
    pub fn from_code(code: &str) -> Self {
        match code {
            "p" => Self::Primary,
            "f" => Self::Foreign,
            "u" => Self::Unique,
            "c" => Self::Check,
            "x" => Self::Exclusion,
            other => Self::Other(other.to_owned()),
        }
    }

    /// The one-letter catalog code (the engine's own code for `Other`).
    pub fn code(&self) -> &str {
        match self {
            Self::Primary => "p",
            Self::Foreign => "f",
            Self::Unique => "u",
            Self::Check => "c",
            Self::Exclusion => "x",
            Self::Other(c) => c,
        }
    }

    /// Words for people and the MCP tools (`primary key`, …; `Other` = its code).
    pub fn label(&self) -> &str {
        match self {
            Self::Primary => "primary key",
            Self::Foreign => "foreign key",
            Self::Unique => "unique",
            Self::Check => "check",
            Self::Exclusion => "exclusion",
            Self::Other(c) => c,
        }
    }

    /// The two-letter badge in the explorer and the ERD side pane (`""` for `Other`).
    pub fn badge(&self) -> &'static str {
        match self {
            Self::Primary => "PK",
            Self::Foreign => "FK",
            Self::Unique => "UQ",
            Self::Check => "CK",
            Self::Exclusion => "EX",
            Self::Other(_) => "",
        }
    }

    /// A primary key or unique constraint (identifies a row).
    pub fn is_key(&self) -> bool {
        matches!(self, Self::Primary | Self::Unique)
    }
}

/// What a [`RoutineInfo`] is (review S13).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub enum RoutineKind {
    #[default]
    Function,
    Procedure,
    Aggregate,
    Window,
    /// X6: a trigger (`RoutineInfo.table` = the table it fires on).
    Trigger,
    /// X6: a sequence.
    Sequence,
    /// Anything else the engine reports, upper-case.
    Other(String),
}

impl RoutineKind {
    /// From the engine's word (`FUNCTION`, `procedure`, …; any case).
    pub fn from_name(name: &str) -> Self {
        match name.trim().to_ascii_uppercase().as_str() {
            "FUNCTION" => Self::Function,
            "PROCEDURE" => Self::Procedure,
            "AGGREGATE" => Self::Aggregate,
            "WINDOW" => Self::Window,
            "TRIGGER" => Self::Trigger,
            "SEQUENCE" => Self::Sequence,
            other => Self::Other(other.to_owned()),
        }
    }

    /// The upper-case word (`FUNCTION`, …); also the DDL object type.
    pub fn name(&self) -> &str {
        match self {
            Self::Function => "FUNCTION",
            Self::Procedure => "PROCEDURE",
            Self::Aggregate => "AGGREGATE",
            Self::Window => "WINDOW",
            Self::Trigger => "TRIGGER",
            Self::Sequence => "SEQUENCE",
            Self::Other(n) => n,
        }
    }

    /// A callable routine (not a trigger or sequence riding along).
    pub fn is_routine(&self) -> bool {
        !matches!(self, Self::Trigger | Self::Sequence)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ConstraintInfo {
    pub name: String,
    pub kind: ConstraintKind,
    pub definition: String,
    /// Constrained columns, in key order (PK, FK, unique).
    pub columns: Vec<String>,
    /// Foreign keys: the referenced table (`schema`, `name`) and columns.
    pub ref_table: Option<(String, String)>,
    pub ref_columns: Vec<String>,
    /// Foreign keys: `a` no action, `r` restrict, `c` cascade, `n` set null,
    /// `d` set default (empty for other kinds).
    pub on_delete: String,
    pub on_update: String,
}

#[derive(Debug, Clone, Default)]
pub struct IndexInfo {
    pub name: String,
    pub definition: String,
    pub primary: bool,
    pub unique: bool,
    /// Plain key columns (expression parts are left out).
    pub columns: Vec<String>,
}

/// SQL words of a referential action code (`pg_constraint.confdeltype`).
pub fn fk_action(code: &str) -> &'static str {
    match code {
        "r" => "restrict",
        "c" => "cascade",
        "n" => "set null",
        "d" => "set default",
        _ => "no action",
    }
}

/// X12: one database of a server (a "server source" lists them: a
/// PostgreSQL / MySQL source saved with an empty database).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DatabaseInfo {
    pub name: String,
    /// The owner (PostgreSQL), when the engine has one.
    pub owner: Option<String>,
    /// The comment (`COMMENT ON DATABASE`), when there is one.
    pub comment: Option<String>,
    /// The session that listed it is connected to this one (the
    /// maintenance database on PostgreSQL).
    pub is_current: bool,
}

/// W2c: one function / procedure with its definition text.
#[derive(Debug, Clone, Default)]
pub struct RoutineInfo {
    pub schema: String,
    pub name: String,
    /// X6: triggers and sequences ride along (shown in the explorer, Show DDL).
    pub kind: RoutineKind,
    /// Argument list as the engine prints it (`p_id integer`).
    pub args: String,
    /// `CREATE … FUNCTION …` text, when the engine gives it.
    pub definition: String,
    /// X6: triggers: the table they fire on.
    pub table: String,
}

/// Collects one page out of a stream of rows, the same way for every engine:
/// console results skip `offset` rows client-side and count them all, table
/// pages keep a one-row look-ahead, the last page keeps a ring buffer.
pub struct PageBuilder {
    mode: RunMode,
    offset: usize,
    page_size: usize,
    skip: usize,
    want: usize,
    seen: usize,
    rows: Rows,
    tail: std::collections::VecDeque<Vec<Option<String>>>,
}

impl PageBuilder {
    pub fn new(offset: usize, page_size: usize, mode: RunMode) -> Self {
        Self {
            mode,
            offset,
            page_size,
            skip: if matches!(mode, RunMode::Console | RunMode::Stream) {
                offset
            } else {
                0
            },
            want: page_size.saturating_add(1),
            seen: 0,
            rows: Rows::new(),
            tail: std::collections::VecDeque::new(),
        }
    }

    /// X9 (2): the column kinds, once known (before the first row), so the
    /// packed store can keep numbers / timestamps typed.
    pub fn set_kinds(&mut self, kinds: impl IntoIterator<Item = TypeKind>) {
        self.rows.set_kinds(kinds);
    }

    /// Push a row of borrowed cells (no allocation per cell when kept).
    pub fn push_cells<'s>(&mut self, cells: impl ExactSizeIterator<Item = Option<&'s str>>) {
        if self.mode == RunMode::LastPage {
            self.push(cells.map(|c| c.map(str::to_owned)).collect());
            return;
        }
        self.seen += 1;
        if self.seen <= self.skip || self.rows.len() >= self.want {
            return;
        }
        self.rows.push_cells(cells);
    }

    pub fn push(&mut self, cells: Vec<Option<String>>) {
        self.seen += 1;
        match self.mode {
            RunMode::LastPage => {
                if self.tail.len() == self.page_size.max(1) {
                    self.tail.pop_front();
                }
                self.tail.push_back(cells);
            }
            _ => {
                if self.seen <= self.skip || self.rows.len() >= self.want {
                    return;
                }
                self.rows.push(cells);
            }
        }
    }

    pub fn finish(self, columns: Vec<Column>) -> Page {
        let Self {
            mode,
            offset,
            page_size,
            seen,
            rows,
            tail,
            ..
        } = self;
        let mut rows = rows.typed(columns.iter().map(|c| c.kind));
        match mode {
            // A Stream page built here was read to the end (a write).
            RunMode::Console | RunMode::Stream => {
                rows.truncate(page_size);
                let shown_end = offset + rows.len();
                Page {
                    columns,
                    rows,
                    offset,
                    page_size,
                    total: seen.max(shown_end),
                    precise: true,
                }
            }
            RunMode::Table => {
                // The look-ahead row says "more pages"; drop it, report "N+".
                let has_more = rows.len() > page_size;
                if has_more {
                    rows.truncate(page_size);
                }
                let shown_end = offset + rows.len();
                Page {
                    columns,
                    rows,
                    offset,
                    page_size,
                    total: if has_more { shown_end + 1 } else { shown_end },
                    precise: !has_more,
                }
            }
            RunMode::LastPage => {
                for r in tail {
                    rows.push(r);
                }
                Page {
                    columns,
                    offset: seen - rows.len(),
                    rows,
                    page_size,
                    total: seen,
                    precise: true,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialect::dialect;

    /// Review S13: one place maps catalog codes; exclusion constraints get
    /// the same badge everywhere (the explorer used to drop it).
    #[test]
    fn constraint_and_routine_kinds_round_trip() {
        for code in ["p", "f", "u", "c", "x", "t", ""] {
            assert_eq!(ConstraintKind::from_code(code).code(), code);
        }
        assert_eq!(ConstraintKind::from_code("x"), ConstraintKind::Exclusion);
        assert_eq!(ConstraintKind::Exclusion.badge(), "EX");
        assert_eq!(ConstraintKind::Foreign.label(), "foreign key");
        assert_eq!(ConstraintKind::from_code("t").label(), "t");
        assert!(ConstraintKind::Primary.is_key() && ConstraintKind::Unique.is_key());
        assert!(!ConstraintKind::Check.is_key());
        assert_eq!(
            ConstraintInfo::default().kind,
            ConstraintKind::Other(String::new())
        );
        for name in [
            "FUNCTION",
            "PROCEDURE",
            "AGGREGATE",
            "WINDOW",
            "TRIGGER",
            "SEQUENCE",
        ] {
            assert_eq!(RoutineKind::from_name(name).name(), name);
        }
        assert_eq!(RoutineKind::from_name("procedure"), RoutineKind::Procedure);
        assert!(!RoutineKind::Trigger.is_routine() && !RoutineKind::Sequence.is_routine());
        assert!(RoutineKind::Function.is_routine());
    }

    fn rows(n: usize) -> Vec<Vec<Option<String>>> {
        (0..n).map(|i| vec![Some(i.to_string())]).collect()
    }

    fn collect(n: usize, offset: usize, size: usize, mode: RunMode) -> Page {
        let mut b = PageBuilder::new(offset, size, mode);
        for r in rows(n) {
            b.push(r);
        }
        b.finish(vec![Column::new("n", "int4", dialect(Engine::Postgres))])
    }

    #[test]
    fn table_page_uses_the_lookahead_row() {
        // 501 rows back for a page of 500: "500+" and one more page.
        let p = collect(501, 0, 500, RunMode::Table);
        assert_eq!(p.rows.len(), 500);
        assert_eq!((p.total, p.precise), (501, false));
        // Exactly 500: the last page, exact.
        let p = collect(500, 0, 500, RunMode::Table);
        assert_eq!((p.rows.len(), p.total, p.precise), (500, 500, true));
    }

    #[test]
    fn console_page_skips_client_side_and_counts_all() {
        let p = collect(1200, 500, 500, RunMode::Console);
        assert_eq!(p.rows.len(), 500);
        assert_eq!(p.rows.text(0, 0).as_deref(), Some("500"));
        assert_eq!((p.total, p.precise), (1200, true));
    }

    #[test]
    fn last_page_keeps_the_tail() {
        let p = collect(1201, 0, 500, RunMode::LastPage);
        assert_eq!(p.offset, 701);
        assert_eq!(p.rows.len(), 500);
        assert_eq!(p.rows.text(499, 0).as_deref(), Some("1200"));
    }
}
