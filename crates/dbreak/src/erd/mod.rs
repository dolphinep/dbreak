//! V4: ER diagram and relationship graph. `model` (schema → tables +
//! relations), `layout` (layered auto-layout), `geom` (cards, edges,
//! crow's feet), `graph` (force layout), `svg` / `png` (export) are pure;
//! `canvas` draws them on the egui painter. W3a: `design` (the Design-mode
//! document + diff against the live schema) and `ddl_gen` (DDL per dialect);
//! W3b: `compare` (schema compare + migration script). X4: `dbml` (ERD as
//! code: DBML parser, span-patching printer, Mermaid export). X5:
//! `sqlimport` (SQL files and migration folders → a design, in memory).

pub mod canvas;
pub mod compare;
pub mod dbml;
pub mod ddl_gen;
pub mod design;
pub mod extras;
pub mod geom;
pub mod graph;
pub mod layout;
pub mod model;
pub mod png;
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the Import migrations window (next X5 step) wires the SQL import into the app"
    )
)]
pub mod sqlimport;
pub mod structure;
pub mod svg;
