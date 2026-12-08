//! DBreak's design system on egui: colour / spacing / type tokens, fonts,
//! icons, widgets, the theme engine (TOML presets, VS Code import), the
//! keymap, SQL highlighting and the ER diagram canvas.

mod ui;
pub use ui::*;

pub mod error;
pub mod keymap;
pub mod theme;

pub use error::{UiError, UiResult};

use dbreak_core::suggest;
use dbreak_erd::erd;
