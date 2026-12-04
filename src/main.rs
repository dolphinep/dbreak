//! DataFastz — a database IDE in Rust .
//!
//! Release R1 of the "rebuild DataGrip in Rust" series: one window with a
//! schema tree, a SQL editor and a paged result grid, talking to PostgreSQL.

mod app;
mod db;
mod sql;

fn main() -> eframe::Result {
    env_logger::init();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("DataFastz")
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([900.0, 600.0]),
        ..Default::default()
    };
    eframe::run_native(
        "DataFastz",
        options,
        Box::new(|cc| Ok(Box::new(app::DataFastzApp::new(cc)))),
    )
}
