//! X9 (3) "Open data file": CSV / TSV / Parquet / JSON (Excel when DuckDB's
//! excel extension is installed) opened as tables of an unsaved in-memory
//! DuckDB source, one view per file. From the palette ("Open data file…"),
//! the explorer header button, or files dropped on the explorer (a `.csv`
//! dropped while a source is connected still opens the W2c Import window).
//!
//! Nothing is copied: each view reads its file again on every query. The
//! view SQL is DBreak's own (`dbreak_core::datafile`, SAFETY.md audit) and is
//! written to Output before the source connects.

use std::path::{Path, PathBuf};

use super::*;
use dbreak_core::datafile;

/// Does DuckDB open this file as a table (by extension)?
pub(super) fn is_data_path(path: &Path) -> bool {
    path.to_str().and_then(datafile::FileKind::of).is_some()
}

/// The unsaved source for `files` (id unique among `taken`).
pub(super) fn data_source(files: &[String], taken: &[String]) -> DataSource {
    let id = (1..)
        .map(|n| format!("datafile-{n}"))
        .find(|id| !taken.contains(id))
        .unwrap_or_else(|| "datafile".into());
    DataSource {
        id,
        name: datafile::source_name(files),
        kind: wsp::Kind::Duckdb,
        path: ":memory:".into(),
        port: 0,
        user: String::new(),
        database: String::new(),
        group: Group::Dev,
        data_files: files.to_vec(),
        ..Default::default()
    }
}

impl DBreakApp {
    /// Palette / explorer button: pick files, open them.
    pub(super) fn pick_data_files(&mut self) {
        let Some(files) = rfd::FileDialog::new()
            .set_title("Open data file")
            .add_filter("Data files", datafile::EXTENSIONS)
            .add_filter("All files", &["*"])
            .pick_files()
        else {
            return;
        };
        self.open_data_files(files);
    }

    /// One new in-memory DuckDB source with a view per file; a console is
    /// bound to it and the source connects at once.
    pub(super) fn open_data_files(&mut self, paths: Vec<PathBuf>) {
        let (ok, other): (Vec<PathBuf>, Vec<PathBuf>) =
            paths.into_iter().partition(|p| is_data_path(p));
        for p in &other {
            self.log(
                format!(
                    "{}: not a data file DuckDB opens (csv, tsv, parquet, json, xlsx)",
                    p.display()
                ),
                true,
            );
        }
        if ok.is_empty() {
            return;
        }
        if !cfg!(feature = "duckdb") {
            self.log(
                "Open data file needs the DuckDB engine; this build has no `duckdb` feature",
                true,
            );
            return;
        }
        let files: Vec<String> = ok
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let taken: Vec<String> = self.sources.iter().map(|s| s.ds.id.clone()).collect();
        let ds = data_source(&files, &taken);
        let id = ds.id.clone();
        let (views, _) = datafile::views(&files);
        for v in &views {
            self.log(
                format!("{} ({}): {}", ds.name, v.kind.label(), v.sql),
                false,
            );
        }
        let ctx = self.ctx.clone();
        let at = self.sources.iter().take_while(|s| !s.saved).count();
        self.sources.insert(at, SourceState::new(ds, false, &ctx));
        let first = views.first().map(|v| v.name.clone()).unwrap_or_default();
        let name = self.unique_console_name();
        self.push_console(name, format!("select * from {first};\n"), id.clone());
        if let Some(si) = self.src_index(&id) {
            self.connect_source(si);
        }
        self.show_welcome = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_files_make_one_unsaved_duckdb_source() {
        assert!(is_data_path(Path::new("/d/sales.parquet")));
        assert!(!is_data_path(Path::new("/d/notes.txt")));
        let ds = data_source(
            &["/d/a.csv".into(), "/d/b.parquet".into()],
            &["datafile-1".into()],
        );
        assert_eq!(ds.id, "datafile-2");
        assert_eq!(ds.kind, wsp::Kind::Duckdb);
        assert_eq!(ds.path, ":memory:");
        assert_eq!(ds.name, "2 data files");
        assert_eq!(ds.data_files.len(), 2);
    }
}
