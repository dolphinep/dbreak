//! DuckDB's SQL text rules (X9 (3)).

use super::Dialect;
use crate::model::{Engine, TypeKind};

pub struct Duckdb;
pub static DUCKDB: Duckdb = Duckdb;

/// DuckDB keywords and table functions for completion.
/// `PRAGMA x` without a value that only shows something.
const READ_PRAGMAS: &[&str] = &[
    "collations",
    "database_list",
    "database_size",
    "functions",
    "metadata_info",
    "platform",
    "show",
    "show_databases",
    "show_tables",
    "show_tables_expanded",
    "storage_info",
    "table_info",
    "user_agent",
    "version",
];

/// `SET` names that make the instance write files, read others' extensions
/// or lift a restriction: not for a read-only session.
const GUARDED_SETTINGS: &[&str] = &[
    "allow_community_extensions",
    "allow_unsigned_extensions",
    "autoinstall_extension_repository",
    "autoinstall_known_extensions",
    "autoload_known_extensions",
    "custom_extension_repository",
    "enable_external_access",
    "enable_logging",
    "extension_directory",
    "home_directory",
    "log_query_path",
    "logging_storage",
    "profile_output",
    "profiling_output",
    "secret_directory",
    "temp_directory",
];

const KEYWORDS: &[&str] = &[
    "select",
    "from",
    "where",
    "and",
    "or",
    "not",
    "in",
    "is",
    "null",
    "as",
    "join",
    "left",
    "inner",
    "cross",
    "full",
    "on",
    "using",
    "group by",
    "group by all",
    "order by",
    "order by all",
    "limit",
    "offset",
    "qualify",
    "having",
    "distinct",
    "distinct on",
    "union",
    "union by name",
    "except",
    "intersect",
    "with",
    "recursive",
    "case",
    "when",
    "then",
    "else",
    "end",
    "like",
    "ilike",
    "similar to",
    "between",
    "exists",
    "true",
    "false",
    "insert into",
    "insert or replace into",
    "values",
    "update",
    "set",
    "delete from",
    "returning",
    "create table",
    "create or replace table",
    "create view",
    "create or replace view",
    "create index",
    "create schema",
    "create sequence",
    "create type",
    "drop table",
    "drop view",
    "alter table",
    "begin",
    "commit",
    "rollback",
    "explain",
    "explain analyze",
    "describe",
    "summarize",
    "show tables",
    "pivot",
    "unpivot",
    "exclude",
    "replace",
    "columns(*)",
    "count(*)",
    "coalesce",
    "list",
    "struct",
    "map",
    "unnest",
    "read_csv_auto",
    "read_parquet",
    "read_json_auto",
    "copy",
    "attach",
    "detach",
    "pragma",
    "primary key",
    "references",
    "default",
    "current_date",
    "now()",
];

impl Dialect for Duckdb {
    fn engine(&self) -> Engine {
        Engine::Duckdb
    }
    fn name(&self) -> &'static str {
        "DuckDB"
    }
    fn quote_ident(&self, s: &str) -> String {
        crate::sql::quote_ident(s)
    }
    fn literal(&self, v: Option<&str>) -> String {
        crate::sql::literal(v)
    }
    fn bytes_literal(&self, hex: &str) -> String {
        format!("from_hex('{hex}')")
    }
    fn placeholder(&self, n: usize) -> String {
        format!("${n}")
    }
    /// DuckDB type names as `typeof()` / `information_schema` spell them.
    fn kind_of(&self, type_name: &str) -> TypeKind {
        let t = type_name.to_ascii_lowercase();
        let base = t.split(['(', ' ']).next().unwrap_or("");
        match base {
            "tinyint" | "smallint" | "integer" | "int" | "bigint" | "hugeint" | "utinyint"
            | "usmallint" | "uinteger" | "ubigint" | "uhugeint" | "float" | "real" | "double"
            | "decimal" | "numeric" => TypeKind::Number,
            "date" | "time" | "timestamp" | "timestamptz" | "timestamp_s" | "timestamp_ms"
            | "timestamp_ns" | "datetime" => TypeKind::Date,
            "boolean" | "bool" => TypeKind::Bool,
            "json" => TypeKind::Json,
            "blob" | "bytea" => TypeKind::Bytes,
            _ => TypeKind::Text,
        }
    }
    fn keywords(&self) -> &'static [&'static str] {
        KEYWORDS
    }
    /// DuckDB's JSON plan (`explain (format json)`; with `analyze` the
    /// statement runs, as everywhere).
    /// DuckDB's own reads (`describe`, `summarize`, FROM-first `from t`,
    /// `pivot`, `pragma x`) and writes (`install` / `load` / `attach` /
    /// `detach` / `export database` / `checkpoint` change the instance).
    fn class_of(&self, sql: &str) -> crate::sql::Class {
        use crate::sql::{Class, Effect};
        let w = crate::sql::words(self.flavor(), sql);
        match w.first().map(String::as_str) {
            Some("describe" | "desc" | "summarize" | "from" | "pivot" | "unpivot") => Class::READ,
            // Review #14: `pragma x(v)` sets too.
            // Without a value only the ones that list something are reads:
            // `pragma force_checkpoint` writes the file.
            Some("pragma")
                if !crate::sql::pragma_sets(self.flavor(), sql)
                    && w.get(1).is_some_and(|p| READ_PRAGMAS.contains(&p.as_str())) =>
            {
                Class::READ
            }
            Some("pragma") => Class::new(Effect::Ddl, false),
            // Settings that write files or open the instance up.
            // The whole text: the name may be quoted, which is no word.
            Some("set" | "reset")
                if {
                    let lower = sql.to_ascii_lowercase();
                    GUARDED_SETTINGS.iter().any(|s| lower.contains(s))
                } =>
            {
                Class::new(Effect::Ddl, false)
            }
            // Review #29: DuckDB has no `TO STDOUT`; every COPY reads a file
            // into a table or writes one (`'/dev/stdout'` is a file too).
            Some("copy") => Class::new(Effect::Dml, false),
            Some(
                "install" | "load" | "attach" | "detach" | "export" | "import" | "checkpoint"
                | "force" | "vacuum",
            ) => Class::new(Effect::Ddl, false),
            _ => crate::sql::class_of(self.flavor(), sql),
        }
    }
    fn explain(&self, sql: &str, analyze: bool) -> Option<String> {
        Some(if analyze {
            format!("explain (analyze, format json) {sql}")
        } else {
            format!("explain (format json) {sql}")
        })
    }
    /// An error inside a transaction aborts it ("Current transaction is
    /// aborted (please ROLLBACK)"), like PostgreSQL.
    fn error_aborts_tx(&self) -> bool {
        true
    }
    /// DuckDB has no SAVEPOINT.
    fn savepoints(&self) -> bool {
        false
    }
    fn row_id(&self) -> Option<&'static str> {
        Some("rowid")
    }
    fn text_like(&self, col: &str, pattern: &str, negate: bool) -> String {
        let not = if negate { "not " } else { "" };
        format!("cast({col} as varchar) {not}ilike {pattern} escape '\\'")
    }
    fn regex_match(&self, col: &str, pattern: &str) -> Option<String> {
        Some(format!("regexp_matches(cast({col} as varchar), {pattern})"))
    }
    fn binds_parameters(&self) -> bool {
        true
    }
    fn ddl_note(&self) -> &'static str {
        "as stored by DuckDB (duckdb_tables().sql / duckdb_views().sql)"
    }
    fn comparable(&self, type_name: &str) -> bool {
        let t = type_name.to_ascii_lowercase();
        !(t.contains("map") || t.contains("struct") || t.ends_with("[]") || t == "json")
    }
}

#[cfg(test)]
mod tests {
    use crate::dialect::dialect;
    use crate::model::{Engine, TypeKind};

    #[test]
    fn only_listing_pragmas_and_harmless_settings_are_reads() {
        let d = dialect(Engine::Duckdb);
        for sql in [
            "pragma database_list",
            "PRAGMA version;",
            "set threads = 4",
            "set timezone = 'Asia/Bangkok'",
        ] {
            assert!(d.is_read(sql), "{sql}");
        }
        for sql in [
            "pragma force_checkpoint",
            "pragma enable_profiling",
            "set log_query_path = '/tmp/x'",
            "SET GLOBAL enable_external_access = true",
            "reset enable_external_access",
            "set \"enable_external_access\" = true",
            "SET \"Profiling_Output\" = '/tmp/x'",
        ] {
            assert!(!d.is_read(sql), "{sql}");
        }
    }

    #[test]
    fn duckdb_dialect() {
        let d = dialect(Engine::Duckdb);
        assert_eq!(d.engine(), Engine::Duckdb);
        assert_eq!(d.name(), "DuckDB");
        assert_eq!(d.quote_ident("Order Items"), "\"Order Items\"");
        assert_eq!(d.placeholder(2), "$2");
        assert_eq!(d.paging(500, 501), " limit 501 offset 500");
        assert_eq!(d.kind_of("BIGINT"), TypeKind::Number);
        assert_eq!(d.kind_of("DECIMAL(18,3)"), TypeKind::Number);
        assert_eq!(d.kind_of("TIMESTAMP WITH TIME ZONE"), TypeKind::Date);
        assert_eq!(d.kind_of("VARCHAR"), TypeKind::Text);
        assert_eq!(d.kind_of("JSON"), TypeKind::Json);
        assert_eq!(d.kind_of("BLOB"), TypeKind::Bytes);
        assert_eq!(d.kind_of("BOOLEAN"), TypeKind::Bool);
        assert_eq!(d.kind_of("INTEGER[]"), TypeKind::Text);
        assert!(d.is_read("select * from read_csv_auto('a.csv')"));
        assert!(d.is_read("summarize orders"));
        assert!(d.is_read("describe orders"));
        assert!(d.is_read("from orders limit 3"));
        assert!(!d.is_read("install excel"));
        assert!(!d.is_read("attach 'x.duckdb'"));
        assert!(!d.is_read("create view v as select 1"));
        assert_eq!(
            d.explain("select 1", false).as_deref(),
            Some("explain (format json) select 1")
        );
        assert!(d.binds_parameters());
        let (sql, names) = d.placeholders("select * from t where a = :a");
        assert_eq!(sql, "select * from t where a = $1");
        assert_eq!(names, vec!["a"]);
        assert!(d.keywords().contains(&"read_parquet"));
        assert!(!d.comparable("STRUCT(a INTEGER)"));
    }
}
