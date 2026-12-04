//! DataFastz — a database IDE in Rust .
//!
//! The "rebuild DataGrip in Rust" series: one window with a schema explorer,
//! a SQL console with completion, an editable paged grid and DDL views,
//! talking to PostgreSQL.

mod app;
mod complete;
mod db;
mod ddl;
mod export;
mod plan;
mod sql;
mod ui;
mod view;

/// The DataFastz mark (docs/logo.png), decoded at start for the window icon.
fn window_icon() -> egui::IconData {
    let bytes = include_bytes!("../docs/logo.png");
    match image::load_from_memory(bytes) {
        Ok(img) => {
            let img = img.into_rgba8();
            let (width, height) = img.dimensions();
            egui::IconData {
                rgba: img.into_raw(),
                width,
                height,
            }
        }
        Err(_) => egui::IconData::default(),
    }
}

fn main() -> eframe::Result {
    env_logger::init();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("DataFastz")
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([900.0, 600.0])
            .with_icon(window_icon()),
        ..Default::default()
    };
    eframe::run_native(
        "DataFastz",
        options,
        Box::new(|cc| Ok(Box::new(app::DataFastzApp::new(cc)))),
    )
}
