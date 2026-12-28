//! PostgreSQL's SQL text rules.

use super::Dialect;
use crate::model::{Engine, TypeKind};

/// Keywords common to the SQL engines we support (PostgreSQL's list; each
/// dialect may pass its own).
pub const KEYWORDS: &[&str] = &[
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
    "left join",
    "right join",
    "inner join",
    "full join",
    "cross join",
    "on",
    "using",
    "group by",
    "order by",
    "limit",
    "offset",
    "insert into",
    "values",
    "update",
    "set",
    "delete from",
    "create table",
    "drop table",
    "alter table",
    "truncate",
    "with",
    "returning",
    "distinct",
    "having",
    "union",
    "union all",
    "case",
    "when",
    "then",
    "else",
    "end",
    "like",
    "ilike",
    "between",
    "exists",
    "true",
    "false",
    "asc",
    "desc",
    "nulls last",
    "begin",
    "commit",
    "rollback",
    "explain",
    "analyze",
    "primary key",
    "references",
    "default",
    "index",
    "view",
    "count(*)",
];

pub struct Postgres;
pub static PG: Postgres = Postgres;

impl Dialect for Postgres {
    fn engine(&self) -> Engine {
        Engine::Postgres
    }
    fn name(&self) -> &'static str {
        "PostgreSQL"
    }
    fn quote_ident(&self, s: &str) -> String {
        crate::sql::quote_ident(s)
    }
    /// A value with a backslash becomes `E'…'` with the backslash doubled
    /// (review #5): read the same whatever `standard_conforming_strings` is.
    fn literal(&self, v: Option<&str>) -> String {
        match v {
            Some(s) if s.contains('\\') => {
                format!("E'{}'", s.replace('\\', "\\\\").replace('\'', "''"))
            }
            v => crate::sql::literal(v),
        }
    }
    fn bytes_literal(&self, hex: &str) -> String {
        format!("'\\x{hex}'::bytea")
    }
    fn placeholder(&self, n: usize) -> String {
        format!("${n}")
    }
    fn param_cast(&self, type_name: &str) -> String {
        if type_name.is_empty() {
            return String::new();
        }
        // Review #59: the catalog name is an identifier, quoted when it
        // needs it (`"char"`, a name with spaces or quotes).
        let ty = match type_name.strip_prefix('_') {
            Some(inner) => format!("{}[]", crate::sql::quote_ident(inner)),
            None => crate::sql::quote_ident(type_name),
        };
        format!("::{ty}")
    }
    fn paging(&self, offset: usize, limit: usize) -> String {
        format!(" offset {offset} limit {limit}")
    }
    /// Kind of a `pg_type.typname`.
    fn kind_of(&self, type_name: &str) -> TypeKind {
        match type_name {
            "int2" | "int4" | "int8" | "float4" | "float8" | "numeric" | "money" | "oid" => {
                TypeKind::Number
            }
            "date" | "time" | "timetz" | "timestamp" | "timestamptz" => TypeKind::Date,
            "bool" => TypeKind::Bool,
            "json" | "jsonb" => TypeKind::Json,
            "bytea" => TypeKind::Bytes,
            _ => TypeKind::Text,
        }
    }
    fn keywords(&self) -> &'static [&'static str] {
        KEYWORDS
    }
    fn explain(&self, sql: &str, analyze: bool) -> Option<String> {
        let opts = if analyze {
            "analyze, buffers, format json"
        } else {
            "format json"
        };
        Some(format!("explain ({opts}) {sql}"))
    }
    fn row_id(&self) -> Option<&'static str> {
        Some("ctid")
    }
    fn error_aborts_tx(&self) -> bool {
        true
    }
    fn ddl_note(&self) -> &'static str {
        "generated from the catalog (pg_class / pg_attribute / pg_constraint / pg_index)"
    }
    fn comparable(&self, type_name: &str) -> bool {
        !matches!(
            type_name,
            "json" | "xml" | "point" | "line" | "lseg" | "box" | "polygon" | "path"
        )
    }
}
