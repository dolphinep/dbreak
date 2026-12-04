//! V4: ER diagram and relationship graph. `model` (schema → tables +
//! relations), `layout` (layered auto-layout), `geom` (cards, edges,
//! crow's feet), `graph` (force layout), `svg` / `png` (export) are pure;
//! `canvas` draws them on the egui painter.

pub mod canvas;
pub mod geom;
pub mod graph;
pub mod layout;
pub mod model;
pub mod png;
pub mod svg;
