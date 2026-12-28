//! DBreak's pure core (X7): the data model, the SQL dialects and every
//! pure SQL-text / grid / plan / export module. No egui, no tokio, no
//! network I/O; the app and the other `dbreak-*` crates build on it.

pub use error::{CoreError, CoreResult};

pub mod celledit;
pub mod chartspec;
pub mod complete;
pub mod datafile;
pub mod datanav;
pub mod ddl;
pub mod dialect;
pub mod editing;
pub mod error;
pub mod export;
pub mod find;
pub mod format;
pub mod home;
pub mod import;
pub mod lex;
pub mod limits;
pub mod lint;
pub mod logging;
pub mod model;
pub mod parsecheck;
pub mod plan;
pub mod plangraph;
pub mod process;
pub mod rows;
pub mod sql;
pub mod suggest;
pub mod text;
pub mod view;
