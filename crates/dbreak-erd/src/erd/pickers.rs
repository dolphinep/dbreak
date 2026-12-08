//! X14: the finite choices behind the editors' pickers (pure + tested):
//! common column types per engine, foreign-key actions an engine accepts,
//! index methods. The UI shows these as combos; a typed value outside the
//! list stays valid (custom types, engine extensions).

use super::design::{FkAction, PType, norm_type};
use crate::model::Engine;

/// Common column types of `engine`, in menu order, spelled the way the
/// engine prints them. Parameterised types carry a typical default
/// (`varchar(255)`, `numeric(10,2)`); typing other values is fine.
pub fn type_menu(engine: Engine) -> &'static [&'static str] {
    match engine {
        Engine::Postgres => &[
            "integer",
            "bigint",
            "smallint",
            "serial",
            "bigserial",
            "numeric(10,2)",
            "real",
            "double precision",
            "boolean",
            "text",
            "varchar(255)",
            "char(1)",
            "date",
            "time",
            "timestamp",
            "timestamptz",
            "interval",
            "uuid",
            "jsonb",
            "json",
            "bytea",
            "inet",
            "citext",
        ],
        Engine::Mysql => &[
            "int",
            "bigint",
            "smallint",
            "tinyint",
            "decimal(10,2)",
            "float",
            "double",
            "boolean",
            "varchar(255)",
            "char(36)",
            "text",
            "mediumtext",
            "longtext",
            "date",
            "time",
            "datetime",
            "timestamp",
            "year",
            "json",
            "blob",
        ],
        Engine::Sqlite => &[
            "integer",
            "real",
            "text",
            "blob",
            "numeric",
            "boolean",
            "date",
            "datetime",
            "varchar(255)",
        ],
        Engine::Duckdb => &[
            "integer",
            "bigint",
            "smallint",
            "tinyint",
            "hugeint",
            "decimal(18,3)",
            "real",
            "double",
            "boolean",
            "varchar",
            "date",
            "time",
            "timestamp",
            "timestamptz",
            "interval",
            "uuid",
            "json",
            "blob",
        ],
    }
}

/// The menu entry `current` is (same type in any spelling the engine
/// prints: `character varying(255)` = `varchar(255)`), else None = a custom
/// type shown as typed.
pub fn type_index(engine: Engine, current: &str) -> Option<usize> {
    let cur = norm_type(current);
    if cur.is_empty() {
        return None;
    }
    type_menu(engine).iter().position(|t| norm_type(t) == cur)
}

/// The `on delete` / `on update` rules `engine` accepts, in menu order
/// (NO ACTION first = the default). MySQL's InnoDB refuses SET DEFAULT;
/// DuckDB has no cascading actions.
pub fn fk_actions(engine: Engine) -> &'static [FkAction] {
    match engine {
        Engine::Postgres | Engine::Sqlite => &[
            FkAction::NoAction,
            FkAction::Restrict,
            FkAction::Cascade,
            FkAction::SetNull,
            FkAction::SetDefault,
        ],
        Engine::Mysql => &[
            FkAction::NoAction,
            FkAction::Restrict,
            FkAction::Cascade,
            FkAction::SetNull,
        ],
        Engine::Duckdb => &[FkAction::NoAction, FkAction::Restrict],
    }
}

/// Index methods of `engine` (empty = the engine has one kind of index).
/// The first one is the engine's default.
pub fn index_methods(engine: Engine) -> &'static [&'static str] {
    match engine {
        Engine::Postgres => &["btree", "hash", "gin", "gist", "brin"],
        Engine::Mysql => &["BTREE", "HASH"],
        Engine::Sqlite | Engine::Duckdb => &[],
    }
}

/// The portable type of a menu entry (what the design keeps beside the
/// typed text).
pub fn ptype_of(entry: &str) -> PType {
    PType::parse(entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENGINES: [Engine; 4] = [
        Engine::Postgres,
        Engine::Mysql,
        Engine::Sqlite,
        Engine::Duckdb,
    ];

    #[test]
    fn type_menus_are_non_empty_and_unique_per_engine() {
        for e in ENGINES {
            let m = type_menu(e);
            assert!(m.len() >= 8, "{e:?}");
            let mut norm: Vec<String> = m.iter().map(|t| norm_type(t)).collect();
            norm.sort();
            norm.dedup();
            assert_eq!(norm.len(), m.len(), "{e:?}: two entries are one type");
            for (i, t) in m.iter().enumerate() {
                assert_eq!(type_index(e, t), Some(i), "{e:?} {t}");
            }
        }
    }

    /// Every entry parses into a `PType`, and a portable type prints back
    /// in the engine's spelling as the same `PType` (the X6 `PType`
    /// parsing stays the one source of truth).
    #[test]
    fn type_menu_entries_round_trip_through_ptype() {
        for e in ENGINES {
            let mut portable = 0;
            for t in type_menu(e) {
                let p = ptype_of(t);
                if p == PType::Custom {
                    continue;
                }
                portable += 1;
                let printed = p.sql(e);
                assert!(!printed.is_empty(), "{e:?} {t}");
                assert_eq!(PType::parse(&printed), p, "{e:?} {t} → {printed}");
            }
            assert!(portable >= 6, "{e:?}: only {portable} portable types");
        }
        // The everyday types are portable on every engine.
        for t in ["integer", "boolean", "date", "timestamp"] {
            assert_ne!(ptype_of(t), PType::Custom, "{t}");
        }
    }

    #[test]
    fn current_value_matches_in_any_engine_spelling() {
        let pg = Engine::Postgres;
        let at = |t: &str| type_index(pg, t).map(|i| type_menu(pg)[i]);
        assert_eq!(at("character varying(255)"), Some("varchar(255)"));
        assert_eq!(at("timestamp with time zone"), Some("timestamptz"));
        assert_eq!(at("double precision"), Some("double precision"));
        assert_eq!(at("INT4"), Some("integer"));
        assert_eq!(at("numeric(10, 2)"), Some("numeric(10,2)"));
        // Not in the list: shown as custom text.
        assert_eq!(at("varchar(20)"), None);
        assert_eq!(at("geometry(Point,4326)"), None);
        assert_eq!(at(""), None);
        let my = Engine::Mysql;
        assert_eq!(
            type_index(my, "decimal(10,2)").map(|i| type_menu(my)[i]),
            Some("decimal(10,2)")
        );
    }

    #[test]
    fn fk_actions_and_index_methods_per_engine() {
        for e in ENGINES {
            let a = fk_actions(e);
            assert_eq!(a.first(), Some(&FkAction::NoAction), "{e:?}");
            assert!(a.contains(&FkAction::Restrict));
        }
        assert_eq!(fk_actions(Engine::Postgres).len(), 5);
        assert!(!fk_actions(Engine::Mysql).contains(&FkAction::SetDefault));
        assert!(!fk_actions(Engine::Duckdb).contains(&FkAction::Cascade));
        assert_eq!(index_methods(Engine::Postgres)[0], "btree");
        assert_eq!(index_methods(Engine::Mysql), ["BTREE", "HASH"]);
        assert!(index_methods(Engine::Sqlite).is_empty());
        assert!(index_methods(Engine::Duckdb).is_empty());
    }
}
