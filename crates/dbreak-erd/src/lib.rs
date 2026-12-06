//! DBreak's ER diagrams without a UI (X7): the schema model, layouts and
//! geometry (emath only), Design documents + DDL diff per dialect, schema
//! compare, DBML, SQL / migration import, SVG / PNG export and the data
//! generator. The egui canvas that draws them is `dbreak-ui`'s.

/// The ERD modules (`dbreak_erd::erd::{model, design, …}`; the extra level
/// keeps `model` from clashing with `dbreak_core::model`, which the modules
/// name as `crate::model`).
pub mod erd;

pub mod datagen;

// The modules name these as `crate::…`.
#[cfg(test)]
use dbreak_config::{env, workspace};
use dbreak_core::{celledit, dialect, model, sql, suggest};
#[cfg(test)]
use dbreak_driver as driver;
