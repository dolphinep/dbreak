//! Named caps on input size, nesting and work (security audit S5b).
//!
//! Every parser, importer and quadratic algorithm that reads text from a
//! file, a server or a model reply checks one of these before it starts, so a
//! crafted input is refused with a clear message (or handled in a cheaper,
//! bounded way) instead of hanging or crashing the UI thread. Keep the values
//! generous: real files are far below every cap.

/// Mebibyte, for the byte caps below.
pub const MIB: u64 = 1024 * 1024;

/// A CSV / TSV file imported into a table (read whole, parsed into records).
pub const MAX_CSV_IMPORT_BYTES: u64 = 128 * MIB;
/// A `.sql` file opened as a design or as one migration step.
pub const MAX_SQL_FILE_BYTES: u64 = 32 * MIB;
/// All `.sql` files of one migration folder together.
pub const MAX_SQL_FOLDER_BYTES: u64 = 128 * MIB;
/// A `.dbml` file opened in the design code pane.
pub const MAX_DBML_FILE_BYTES: u64 = 8 * MIB;
/// An imported theme (VS Code JSON or TextMate `.tmTheme`).
pub const MAX_THEME_FILE_BYTES: u64 = 8 * MIB;
/// A connection export from another tool (plist / XML / JSON).
pub const MAX_CONN_IMPORT_BYTES: u64 = 16 * MIB;

/// Nesting depth of recursive parsers (property lists, plan trees, the SQL
/// formatter's sub-queries, the suggestion engine's derived tables).
pub const MAX_NESTING: usize = 64;
/// Tokens the suggestion engine analyses around the caret; above it the
/// statement gets no suggestions.
pub const MAX_SUGGEST_TOKENS: usize = 20_000;
/// Nodes of a query plan tree built from result rows.
pub const MAX_PLAN_NODES: usize = 10_000;

/// Cells of an LCS table (`(n + 1) * (m + 1)`) for a line diff; above it the
/// diff is shown as a plain replacement.
pub const MAX_LCS_CELLS: usize = 1_000_000;
/// Bytes of an identifier compared by edit distance ("did you mean").
pub const MAX_EDIT_DISTANCE_LEN: usize = 128;
/// Columns one table may have after DBML `TablePartial` injection.
pub const MAX_PARTIAL_COLUMNS: usize = 4_096;
/// Columns and indexes `TablePartial` injection may add to a whole design.
pub const MAX_INJECTED_COLUMNS: usize = 50_000;
/// Characters of a design note that are wrapped and drawn.
pub const MAX_NOTE_CHARS: usize = 2_000;
/// Changesets read from one Liquibase SQL file.
pub const MAX_CHANGESETS_PER_FILE: usize = 10_000;
/// Steps of a migration timeline (each keeps a design snapshot).
pub const MAX_TIMELINE_STEPS: usize = 5_000;

/// Encoded bytes of an image the cell viewer decodes.
pub const MAX_IMAGE_BYTES: usize = 64 * MIB as usize;
/// Decoded pixels (width x height) of an image the cell viewer shows.
pub const MAX_IMAGE_PIXELS: u64 = 40_000_000;

/// Bytes of one streamed reply from an AI provider (Claude API, Ollama, an
/// OpenAI-compatible server). It bounds everything built from that stream:
/// the reply text, tool-call arguments and the line buffer (security audit
/// #18). Over it the reply stops with an error.
pub const MAX_AI_STREAM_BYTES: u64 = 32 * MIB;
/// Bytes of an AI provider's error body that are read (only the start is
/// shown anyway).
pub const MAX_AI_ERROR_BODY_BYTES: u64 = 64 * 1024;
/// A font file of the user's own (the largest CJK faces are ~30 MB).
pub const MAX_FONT_FILE_BYTES: u64 = 64 * MIB;
/// Seconds an AI provider's stream may send nothing before the reply stops
/// with an error (security audit #17; models that think long still send
/// pings or partial text well within it).
pub const AI_STREAM_IDLE_SECS: u64 = 120;

/// A readable message for a file over its cap.
pub fn too_big(what: &str, size: u64, cap: u64) -> String {
    format!(
        "{what} is {} MB, over the {} MB limit; not opened",
        size.div_ceil(MIB),
        cap / MIB
    )
}

/// Refuse a file whose length on disk is over `cap`. Reads metadata only.
pub fn check_file_size(path: &std::path::Path, what: &str, cap: u64) -> Result<(), String> {
    let len = std::fs::metadata(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .len();
    if len > cap {
        return Err(too_big(what, len, cap));
    }
    Ok(())
}

/// Read a whole file as bytes, refusing it when it is over `cap` (checked on
/// the metadata first and again while reading, so a file that grows or a
/// special file that reports length 0 still stops at the cap).
pub fn read_capped(path: &std::path::Path, what: &str, cap: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    check_file_size(path, what, cap)?;
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut buf = Vec::new();
    f.take(cap + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if buf.len() as u64 > cap {
        return Err(too_big(what, buf.len() as u64, cap));
    }
    Ok(buf)
}

/// [`read_capped`] as UTF-8 text (invalid bytes replaced).
pub fn read_text_capped(path: &std::path::Path, what: &str, cap: u64) -> Result<String, String> {
    let bytes = read_capped(path, what, cap)?;
    Ok(match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_capped_refuses_a_file_over_the_cap() {
        let dir = std::env::temp_dir().join(format!("dbreak-limits-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("big.txt");
        std::fs::write(&p, vec![b'a'; 2048]).unwrap();
        let err = read_capped(&p, "Test file", 1024).unwrap_err();
        assert!(err.contains("limit"), "{err}");
        assert_eq!(read_text_capped(&p, "Test file", 4096).unwrap().len(), 2048);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn too_big_names_the_sizes() {
        assert_eq!(
            too_big("CSV file", 300 * MIB, 256 * MIB),
            "CSV file is 300 MB, over the 256 MB limit; not opened"
        );
    }
}
