//! DBreak ("DB + breakfast") — a database IDE in Rust.
//!
//! The "rebuild DataGrip in Rust" series: one window with a schema explorer,
//! a SQL console with completion, an editable paged grid and DDL views,
//! talking to PostgreSQL.

// Windows: a window app, or the system opens a console window beside it. A
// debug build keeps the console for its log. What this program says without
// a window (`--help`, start errors) goes through `cli_out`.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use dbreak_ai as ai;
use dbreak_config::{connimport, env, secrets, semantics, snippets, workspace};
use dbreak_core::{
    celledit, chartspec, complete, datanav, ddl, editing, export, find, format, import, lint,
    logging, parsecheck, plan, plangraph, sql, suggest, view,
};
use dbreak_driver as driver;
use dbreak_erd::{datagen, erd};
use dbreak_mcp as mcp;
use dbreak_ui as ui;
use dbreak_ui::{keymap, theme};

mod app;
mod cli_out;

/// The app icon (docs/app-icon.png: the mark on a white tile, Apple's icon
/// grid), decoded at start for the window / Dock icon.
/// The first window size: 1280×820, or `DBREAK_WINDOW=1180x820` (X6b, for
/// checking layouts at other widths in screenshot runs).
fn window_size() -> [f32; 2] {
    env::var("WINDOW")
        .and_then(|v| {
            let (w, h) = v.split_once('x')?;
            Some([w.trim().parse().ok()?, h.trim().parse().ok()?])
        })
        .filter(|[w, h]: &[f32; 2]| *w >= 900.0 && *h >= 600.0)
        .unwrap_or([1280.0, 820.0])
}

fn window_icon() -> egui::IconData {
    let bytes = include_bytes!("../../../docs/app-icon.png");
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

/// `--workspace <name>` (or `--workspace=<name>`); `None` = not given (the
/// window opens the last workspace, `--mcp` the default one).
/// `--mcp`: run the MCP server on stdio instead of the window; X17 (P3)
/// `--client <name>`: as that named client (its sources and Act ceiling).
fn workspace_arg() -> Result<(Option<String>, bool, Option<String>), String> {
    let mut args = std::env::args().skip(1);
    let mut name = None;
    let mut mcp = false;
    let mut client = None;
    while let Some(a) = args.next() {
        if a == "--mcp" {
            mcp = true;
        } else if a == "--client" {
            client = Some(args.next().ok_or("--client needs a name")?);
        } else if let Some(v) = a.strip_prefix("--client=") {
            client = Some(v.to_owned());
        } else if a == "--workspace" || a == "-w" {
            name = Some(args.next().ok_or("--workspace needs a name")?);
        } else if let Some(v) = a.strip_prefix("--workspace=") {
            name = Some(v.to_owned());
        } else if a == "--help" || a == "-h" {
            cli_out::CliOut::stdout().line(
                "usage: dbreak [--workspace <name>] [--mcp [--client <name>]] | --update\n  --update  check GitHub for a newer release and, on macOS, install it over this DBreak.app\n  --mcp     serve the workspace's data sources read-only over MCP (stdio), no window\n  --client  as a client from Settings -> MCP -> clients (its sources and limits)",
            );
            std::process::exit(0);
        } else {
            return Err(format!("unknown argument {a:?} (try --help)"));
        }
    }
    if let Some(name) = name.as_deref().filter(|n| !workspace::valid_name(n)) {
        return Err(format!(
            "workspace name {name:?}: use letters, digits, - and _ only"
        ));
    }
    if client.is_some() && !mcp {
        return Err("--client goes with --mcp".into());
    }
    Ok((name, mcp, client))
}

/// X9 (3): kills the system `ssh` tunnel children that are still running
/// when `main` returns or unwinds from a panic (sessions kill their own on
/// disconnect; this catches the ones alive at exit).
struct SshChildren;

impl Drop for SshChildren {
    fn drop(&mut self) {
        let n = dbreak_driver::ssh_system::shutdown();
        if n > 0 {
            tracing::info!("stopped {n} system ssh tunnel(s) at exit");
        }
    }
}

fn main() -> eframe::Result {
    app::bench::mark_start();
    // `dbreak --update`: the in-app update from a terminal, no window.
    if std::env::args().nth(1).as_deref() == Some("--update") {
        logging::init();
        std::process::exit(app::update::run_cli());
    }
    let args = workspace_arg();
    let demo = env::var("DEMO").is_some() || env::var("SCREENSHOT").is_some();
    if matches!(args, Ok((_, true, _))) {
        logging::init_headless_mcp();
    } else if demo {
        // Demo / screenshot runs leave the owner's log files alone.
        logging::init();
    } else {
        // X16: a log file under ~/.config/dbreak/logs (0700), for bug reports.
        match workspace::private_dir("logs") {
            Ok(dir) => logging::init_with_file(&dir),
            Err(_) => logging::init(),
        }
    }
    let _ssh_children = SshChildren;
    let ws = match args {
        Ok((Some(n), false, _)) => n,
        // A plain start reopens the workspace used last (demo / screenshot
        // runs never read the saved state).
        Ok((None, false, _)) => match workspace::config_root() {
            Some(root) if !demo => workspace::last_workspace(&root),
            _ => workspace::DEFAULT_WORKSPACE.to_owned(),
        },
        Ok((n, true, client)) => {
            // MCP clients name the workspace they want; never "the last one".
            let n = n.unwrap_or_else(|| workspace::DEFAULT_WORKSPACE.to_owned());
            if let Err(e) = mcp::run_headless(&n, client.as_deref()) {
                eprintln!("dbreak mcp: {e}");
                std::process::exit(1);
            }
            return Ok(());
        }
        Err(e) => {
            cli_out::CliOut::stderr().line(&format!("dbreak: {e}"));
            std::process::exit(2);
        }
    };
    let titlebar = app::titlebar_mode(&ws);
    let options = eframe::NativeOptions {
        viewport: app::titlebar_viewport(
            egui::ViewportBuilder::default()
                .with_title(app::window_title(&ws))
                .with_inner_size(window_size())
                .with_min_inner_size([900.0, 600.0])
                .with_icon(window_icon()),
            titlebar,
        ),
        ..Default::default()
    };
    app::bench::phase("main: arguments, window icon");
    let done = eframe::run_native(
        "DBreak",
        options,
        Box::new(move |cc| Ok(Box::new(app::DBreakApp::new(cc, ws)))),
    );
    // Other systems print the returned error; a Windows app has nowhere to.
    if cfg!(windows)
        && let Err(e) = &done
    {
        tracing::error!("the window could not open: {e}");
        cli_out::CliOut::stderr().line(&format!(
            "DBreak could not open its window: {e}\n\nIt needs OpenGL 2.0 or newer: update the graphics driver."
        ));
    }
    done
}
