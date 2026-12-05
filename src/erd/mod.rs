//! V4: ER diagram and relationship graph. `model` (schema → tables +
//! relations), `layout` (layered auto-layout), `geom` (cards, edges,
//! crow's feet), `graph` (force layout), `svg` / `png` (export) are pure;
//! `canvas` draws them on the egui painter. W3a: `design` (the Design-mode
//! document + diff against the live schema) and `ddl_gen` (DDL per dialect).

pub mod canvas;
#[allow(dead_code)] // wired into the ERD tab by the Design-mode commit
pub mod ddl_gen;
#[allow(dead_code)]
pub mod design;
pub mod geom;
pub mod graph;
pub mod layout;
pub mod model;
pub mod png;
pub mod svg;
