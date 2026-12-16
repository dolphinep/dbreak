//! X5: migration folders. Which tool wrote them (from file names and
//! markers), the migrations in the order the tool runs them, and the up /
//! down SQL of each. Pure on a list of files ([`SourceFile`]);
//! [`read_folder`] is the one function that touches the disk.
//!
//! Layouts (public docs of each tool):
//! - Prisma Migrate: `<ts>_<name>/migration.sql` + `migration_lock.toml`, up only.
//! - Diesel: `<ts>_<name>/up.sql` + `down.sql`.
//! - Flyway: `V<ver>__<desc>.sql` (`1.2.3` or `1_2`), `U<ver>__` undo,
//!   `R__<desc>.sql` repeatable (after every versioned one, by description).
//! - Liquibase formatted SQL: `--liquibase formatted sql`, one migration per
//!   `--changeset author:id`, `--rollback …` lines = down.
//! - dbmate: `<version>_<desc>.sql` with `-- migrate:up` / `-- migrate:down`.
//! - golang-migrate / sqlx: `<version>_<desc>.up.sql` + `.down.sql`; sqlx
//!   also plain `<version>_<desc>.sql` (up only).
//! - Anything else: every `.sql` file in natural order (`schema.sql`, dumps).
//!
//! Versions sort as numbers (Flyway part by part, so `1.10` follows `1.9`);
//! two migrations with one version are an error.

use crate::erd::ErdResult;
use dbreak_core::limits::{
    self, MAX_CHANGESETS_PER_FILE, MAX_SQL_FILE_BYTES, MAX_SQL_FOLDER_BYTES,
};
use std::collections::BTreeMap;
use std::path::Path;

use crate::model::Engine;

/// The migration tool a folder belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tool {
    Prisma,
    Diesel,
    Flyway,
    Liquibase,
    Dbmate,
    GolangMigrate,
    Sqlx,
    Plain,
}

impl Tool {
    pub const ALL: [Tool; 8] = [
        Tool::GolangMigrate,
        Tool::Flyway,
        Tool::Sqlx,
        Tool::Dbmate,
        Tool::Diesel,
        Tool::Liquibase,
        Tool::Prisma,
        Tool::Plain,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Prisma => "Prisma Migrate",
            Tool::Diesel => "Diesel",
            Tool::Flyway => "Flyway",
            Tool::Liquibase => "Liquibase (SQL)",
            Tool::Dbmate => "dbmate",
            Tool::GolangMigrate => "golang-migrate",
            Tool::Sqlx => "sqlx",
            Tool::Plain => "plain .sql files",
        }
    }

    /// Does the tool keep a down migration next to each up?
    pub fn has_down(self) -> bool {
        !matches!(self, Tool::Prisma | Tool::Plain)
    }
}

/// A file of the folder: path relative to it (`/`-separated) and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    pub path: String,
    pub text: String,
}

impl SourceFile {
    pub fn new(path: &str, text: &str) -> Self {
        Self {
            path: path.to_owned(),
            text: text.to_owned(),
        }
    }

    fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// The directory the file is in (`""` at the root).
    fn dir(&self) -> &str {
        self.path.rsplit_once('/').map_or("", |(d, _)| d)
    }

    fn dir_name(&self) -> &str {
        let d = self.dir();
        d.rsplit('/').next().unwrap_or(d)
    }
}

/// One migration step, in run order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Migration {
    /// As written (`000003`, `1.2`, `20240101120000`, `alice:4`).
    pub version: String,
    /// Sort key (numbers; part by part for Flyway).
    pub key: Vec<u64>,
    /// Description (`create_orders`).
    pub name: String,
    /// The up file (relative path; `file#changeset` for Liquibase).
    pub file: String,
    pub up: String,
    pub down: Option<String>,
    pub down_file: Option<String>,
    /// `2024-01-01 12:00` when the version is a timestamp.
    pub date: Option<String>,
}

impl Migration {
    /// `000003 create_orders`.
    pub fn title(&self) -> String {
        if self.name.is_empty() {
            self.version.clone()
        } else if self.version.is_empty() {
            self.name.clone()
        } else {
            format!("{} {}", self.version, self.name)
        }
    }
}

/// A folder read as migrations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub tool: Tool,
    /// The SQL dialect the files look like (`None` = no clue).
    pub engine: Option<Engine>,
    pub migrations: Vec<Migration>,
}

/// Which tool wrote these files (the first layout that matches).
pub fn detect(files: &[SourceFile]) -> Tool {
    let sql: Vec<&SourceFile> = files
        .iter()
        .filter(|f| f.name().ends_with(".sql"))
        .collect();
    if files.iter().any(|f| f.name() == "migration_lock.toml")
        || sql
            .iter()
            .any(|f| f.name() == "migration.sql" && version_prefix(f.dir_name()).is_some())
    {
        return Tool::Prisma;
    }
    if sql.iter().any(|f| f.name() == "up.sql") {
        return Tool::Diesel;
    }
    if sql.iter().any(|f| flyway_name(f.name()).is_some()) {
        return Tool::Flyway;
    }
    if sql.iter().any(|f| is_liquibase(&f.text)) {
        return Tool::Liquibase;
    }
    if sql.iter().any(|f| dbmate_marker(&f.text, "up").is_some()) {
        return Tool::Dbmate;
    }
    let ups: Vec<&str> = sql
        .iter()
        .filter_map(|f| f.name().strip_suffix(".up.sql"))
        .filter_map(version_prefix)
        .map(|(v, _)| v)
        .collect();
    if !ups.is_empty() {
        // sqlx names by timestamp (`sqlx migrate add -r`); golang-migrate
        // is usually sequential (`-seq`, `000001`). Both read the same.
        return if ups.iter().all(|v| v.len() >= 14) {
            Tool::Sqlx
        } else {
            Tool::GolangMigrate
        };
    }
    if !sql.is_empty()
        && sql
            .iter()
            .all(|f| version_prefix(f.name().trim_end_matches(".sql")).is_some())
    {
        return Tool::Sqlx;
    }
    Tool::Plain
}

/// `000003_create_orders` → (`000003`, `create_orders`).
fn version_prefix(stem: &str) -> Option<(&str, &str)> {
    let digits = stem.len() - stem.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    if digits == 0 {
        return None;
    }
    let (v, rest) = stem.split_at(digits);
    let name = rest.strip_prefix('_').or_else(|| rest.strip_prefix('-'));
    match name {
        Some(n) => Some((v, n)),
        None if rest.is_empty() => Some((v, "")),
        None => None,
    }
}

/// Flyway file name → (kind `V`/`U`/`R`, version, description).
fn flyway_name(name: &str) -> Option<(char, &str, &str)> {
    let stem = name.strip_suffix(".sql")?;
    let kind = stem.chars().next()?;
    if !matches!(kind, 'V' | 'U' | 'R') {
        return None;
    }
    let (ver, desc) = stem[1..].split_once("__")?;
    if kind == 'R' {
        return ver.is_empty().then_some((kind, ver, desc));
    }
    let ok = !ver.is_empty()
        && ver
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == '_')
        && ver.starts_with(|c: char| c.is_ascii_digit());
    ok.then_some((kind, ver, desc))
}

fn is_liquibase(text: &str) -> bool {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .is_some_and(|l| {
            l.trim_start_matches('-')
                .trim()
                .to_ascii_lowercase()
                .starts_with("liquibase formatted sql")
        })
}

/// Line index of `-- migrate:<what>` in a dbmate file.
fn dbmate_marker(text: &str, what: &str) -> Option<usize> {
    let tag = format!("migrate:{what}");
    text.lines().position(|l| {
        let t = l.trim();
        t.starts_with("--")
            && t.trim_start_matches('-')
                .trim()
                .to_ascii_lowercase()
                .starts_with(&tag)
    })
}

/// Numbers of a version (`1.10.2` → `[1, 10, 2]`, `2024-01-01-120000` →
/// `[20240101120000]`).
fn version_key(v: &str, dotted: bool) -> Vec<u64> {
    if dotted {
        v.split(['.', '_'])
            .map(|p| p.parse().unwrap_or(0))
            .collect()
    } else {
        let digits: String = v.chars().filter(char::is_ascii_digit).collect();
        vec![digits.parse().unwrap_or(u64::MAX)]
    }
}

/// `20240101120000` → `2024-01-01 12:00`; a 10-digit Unix time too.
pub fn version_date(v: &str) -> Option<String> {
    let d: String = v.chars().filter(char::is_ascii_digit).collect();
    if d.len() >= 14 {
        let (y, mo, da, h, mi) = (&d[0..4], &d[4..6], &d[6..8], &d[8..10], &d[10..12]);
        let ok = y.starts_with('1') || y.starts_with('2');
        return ok.then(|| format!("{y}-{mo}-{da} {h}:{mi}"));
    }
    if d.len() == 10 {
        let secs: i64 = d.parse().ok()?;
        let t = chrono::DateTime::from_timestamp(secs, 0)?;
        return Some(t.format("%Y-%m-%d %H:%M").to_string());
    }
    None
}

/// Text of lines `[from, to)` with the lines before blanked, so line
/// numbers inside it are the file's.
fn section(text: &str, from: usize, to: usize) -> String {
    let mut out = String::new();
    for (i, l) in text.split_inclusive('\n').enumerate() {
        if i >= from && i < to {
            out.push_str(l);
        } else if i < from {
            out.push('\n');
        }
    }
    out
}

/// Natural order: digit runs compare as numbers (`2_x` before `10_x`).
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn parts(s: &str) -> Vec<(u8, u64, String)> {
        let mut out = Vec::new();
        let mut cur = String::new();
        let mut digit = false;
        for c in s.chars() {
            if c.is_ascii_digit() != digit && !cur.is_empty() {
                out.push(part(&cur, digit));
                cur.clear();
            }
            digit = c.is_ascii_digit();
            cur.push(c);
        }
        if !cur.is_empty() {
            out.push(part(&cur, digit));
        }
        out
    }
    fn part(s: &str, digit: bool) -> (u8, u64, String) {
        if digit {
            (0, s.parse().unwrap_or(u64::MAX), String::new())
        } else {
            (1, 0, s.to_ascii_lowercase())
        }
    }
    parts(a).cmp(&parts(b))
}

/// The migrations of `files` as `tool` runs them. More than
/// [`MAX_TIMELINE_STEPS`](dbreak_core::limits::MAX_TIMELINE_STEPS) is an
/// error: the timeline keeps a design snapshot per step (S5b #36).
pub fn collect(tool: Tool, files: &[SourceFile]) -> ErdResult<Vec<Migration>> {
    use dbreak_core::limits::MAX_TIMELINE_STEPS;
    let out = collect_all(tool, files)?;
    if out.len() > MAX_TIMELINE_STEPS {
        return Err(format!(
            "{} migrations, over the timeline limit of {MAX_TIMELINE_STEPS}",
            out.len()
        )
        .into());
    }
    Ok(out)
}

fn collect_all(tool: Tool, files: &[SourceFile]) -> ErdResult<Vec<Migration>> {
    let sql: Vec<&SourceFile> = files
        .iter()
        .filter(|f| f.name().ends_with(".sql"))
        .collect();
    let mut out: Vec<Migration> = Vec::new();
    match tool {
        Tool::Prisma | Tool::Diesel => {
            let up_name = if tool == Tool::Prisma {
                "migration.sql"
            } else {
                "up.sql"
            };
            for f in sql.iter().filter(|f| f.name() == up_name) {
                let dir = f.dir_name();
                let Some((v, n)) = version_prefix(dir) else {
                    continue;
                };
                let down = (tool == Tool::Diesel)
                    .then(|| {
                        let p = format!("{}/down.sql", f.dir());
                        sql.iter().find(|x| x.path == p)
                    })
                    .flatten();
                out.push(Migration {
                    version: v.to_owned(),
                    key: version_key(dir.split('_').next().unwrap_or(v), false),
                    name: n.to_owned(),
                    file: f.path.clone(),
                    up: f.text.clone(),
                    down: down.map(|d| d.text.clone()),
                    down_file: down.map(|d| d.path.clone()),
                    date: version_date(dir.split('_').next().unwrap_or(v)),
                });
            }
            // Diesel's version is the whole `2023-01-01-120000` prefix.
            if tool == Tool::Diesel {
                for m in &mut out {
                    let dir = m.file.rsplit('/').nth(1).unwrap_or("");
                    let ver = dir.split('_').next().unwrap_or(dir);
                    m.version = ver.to_owned();
                    m.name = dir[ver.len()..].trim_start_matches('_').to_owned();
                    m.key = version_key(ver, false);
                    m.date = version_date(ver);
                }
            }
        }
        Tool::Flyway => {
            let mut undo: BTreeMap<Vec<u64>, &SourceFile> = BTreeMap::new();
            let mut repeat: Vec<Migration> = Vec::new();
            for f in &sql {
                let Some((kind, ver, desc)) = flyway_name(f.name()) else {
                    continue;
                };
                let name = desc.replace('_', " ");
                match kind {
                    'U' => {
                        undo.insert(version_key(ver, true), f);
                    }
                    'R' => repeat.push(Migration {
                        version: String::new(),
                        key: vec![u64::MAX],
                        name,
                        file: f.path.clone(),
                        up: f.text.clone(),
                        down: None,
                        down_file: None,
                        date: None,
                    }),
                    _ => out.push(Migration {
                        version: ver.replace('_', "."),
                        key: version_key(ver, true),
                        name,
                        file: f.path.clone(),
                        up: f.text.clone(),
                        down: None,
                        down_file: None,
                        date: None,
                    }),
                }
            }
            for m in &mut out {
                if let Some(u) = undo.get(&m.key) {
                    m.down = Some(u.text.clone());
                    m.down_file = Some(u.path.clone());
                }
            }
            check_dupes(&mut out)?;
            repeat.sort_by(|a, b| a.name.cmp(&b.name));
            out.extend(repeat);
            return Ok(out);
        }
        Tool::Liquibase => {
            let mut files: Vec<&&SourceFile> =
                sql.iter().filter(|f| is_liquibase(&f.text)).collect();
            files.sort_by(|a, b| natural_cmp(&a.path, &b.path));
            let mut n = 0u64;
            for f in files {
                let sets = liquibase_changesets(&f.text);
                if sets.len() > MAX_CHANGESETS_PER_FILE {
                    return Err(format!(
                        "{}: {} changesets, over the limit of {MAX_CHANGESETS_PER_FILE} per file",
                        f.path,
                        sets.len()
                    )
                    .into());
                }
                for cs in sets {
                    n += 1;
                    out.push(Migration {
                        version: cs.id.clone(),
                        key: vec![n],
                        name: cs.comment.unwrap_or_default(),
                        file: format!("{}#{}", f.path, cs.id),
                        up: cs.up,
                        down: cs.down,
                        down_file: None,
                        date: None,
                    });
                }
            }
            return Ok(out);
        }
        Tool::Dbmate => {
            for f in &sql {
                let stem = f.name().trim_end_matches(".sql");
                let Some((v, n)) = version_prefix(stem) else {
                    continue;
                };
                let lines = f.text.lines().count() + 1;
                let up_at = dbmate_marker(&f.text, "up");
                let down_at = dbmate_marker(&f.text, "down");
                let (up, down) = match (up_at, down_at) {
                    (Some(u), Some(d)) if d > u => (
                        section(&f.text, u + 1, d),
                        Some(section(&f.text, d + 1, lines)),
                    ),
                    (Some(u), Some(d)) => (
                        section(&f.text, u + 1, lines),
                        Some(section(&f.text, d + 1, u)),
                    ),
                    (Some(u), None) => (section(&f.text, u + 1, lines), None),
                    (None, _) => (f.text.clone(), None),
                };
                out.push(Migration {
                    version: v.to_owned(),
                    key: version_key(v, false),
                    name: n.to_owned(),
                    file: f.path.clone(),
                    up,
                    down,
                    down_file: None,
                    date: version_date(v),
                });
            }
        }
        Tool::GolangMigrate | Tool::Sqlx => {
            for f in &sql {
                let name = f.name();
                if name.ends_with(".down.sql") {
                    continue;
                }
                let stem = name
                    .strip_suffix(".up.sql")
                    .unwrap_or_else(|| name.trim_end_matches(".sql"));
                let Some((v, n)) = version_prefix(stem) else {
                    continue;
                };
                let down_path = format!(
                    "{}{}.down.sql",
                    if f.dir().is_empty() {
                        String::new()
                    } else {
                        format!("{}/", f.dir())
                    },
                    stem
                );
                let down = sql.iter().find(|x| x.path == down_path);
                out.push(Migration {
                    version: v.to_owned(),
                    key: version_key(v, false),
                    name: n.to_owned(),
                    file: f.path.clone(),
                    up: f.text.clone(),
                    down: down.map(|d| d.text.clone()),
                    down_file: down.map(|d| d.path.clone()),
                    date: version_date(v),
                });
            }
        }
        Tool::Plain => {
            let mut files = sql.clone();
            files.sort_by(|a, b| natural_cmp(&a.path, &b.path));
            for (i, f) in files.iter().enumerate() {
                out.push(Migration {
                    version: String::new(),
                    key: vec![i as u64],
                    name: f.path.clone(),
                    file: f.path.clone(),
                    up: f.text.clone(),
                    down: None,
                    down_file: None,
                    date: None,
                });
            }
            return Ok(out);
        }
    }
    check_dupes(&mut out)?;
    Ok(out)
}

/// Sort by version; two migrations with one version are an error.
fn check_dupes(out: &mut [Migration]) -> ErdResult<()> {
    out.sort_by(|a, b| a.key.cmp(&b.key).then_with(|| a.file.cmp(&b.file)));
    for w in out.windows(2) {
        if w[0].key == w[1].key {
            return Err(format!(
                "two migrations with version {}: {} and {}",
                w[1].version, w[0].file, w[1].file
            )
            .into());
        }
    }
    Ok(())
}

struct Changeset {
    id: String,
    comment: Option<String>,
    up: String,
    down: Option<String>,
}

/// `--changeset author:id` blocks; `--rollback` lines collect the down.
///
/// Each changeset's `up` starts with blank lines so parse reports keep the
/// file's line numbers. That padding is charged to a budget of twice the
/// file's size (S5b #33: `"\n".repeat(i + 1)` per changeset was quadratic);
/// past it the remaining changesets are not padded, so their reported lines
/// count from the changeset instead of the file.
fn liquibase_changesets(text: &str) -> Vec<Changeset> {
    let mut out: Vec<Changeset> = Vec::new();
    let mut pad_budget = text.len().saturating_mul(2);
    for (i, line) in text.split_inclusive('\n').enumerate() {
        let t = line.trim();
        let directive = t
            .strip_prefix("--")
            .map(|r| r.trim_start_matches('-').trim())
            .unwrap_or("");
        if let Some(rest) = directive.strip_prefix("changeset ") {
            let id = rest.split_whitespace().next().unwrap_or("").to_owned();
            // Blank lines up to here keep the file's line numbers.
            let pad = if i < pad_budget {
                pad_budget -= i + 1;
                i + 1
            } else {
                pad_budget = 0;
                1
            };
            out.push(Changeset {
                id,
                comment: None,
                up: "\n".repeat(pad),
                down: None,
            });
            continue;
        }
        let Some(cs) = out.last_mut() else { continue };
        if let Some(rb) = directive.strip_prefix("rollback") {
            let d = cs.down.get_or_insert_with(String::new);
            d.push_str(rb.trim());
            d.push('\n');
            cs.up.push('\n');
        } else if let Some(c) = directive.strip_prefix("comment:") {
            cs.comment = Some(c.trim().to_owned());
            cs.up.push('\n');
        } else {
            cs.up.push_str(line);
            if !line.ends_with('\n') {
                cs.up.push('\n');
            }
        }
    }
    out
}

/// The dialect the files look like: Prisma's lock file says it; else the
/// engine whose idioms show up most.
pub fn guess_engine(files: &[SourceFile]) -> Option<Engine> {
    if let Some(lock) = files.iter().find(|f| f.name() == "migration_lock.toml") {
        let t = lock.text.to_ascii_lowercase();
        if t.contains("\"postgresql\"") || t.contains("\"postgres\"") {
            return Some(Engine::Postgres);
        }
        if t.contains("\"mysql\"") {
            return Some(Engine::Mysql);
        }
        if t.contains("\"sqlite\"") {
            return Some(Engine::Sqlite);
        }
    }
    let mut score = [0usize; 3];
    for f in files.iter().filter(|f| f.name().ends_with(".sql")) {
        let t = f.text.to_ascii_lowercase();
        let n = |s: &str| t.matches(s).count();
        score[0] += n("serial")
            + n("::")
            + n("create type")
            + n("$$")
            + n("timestamptz")
            + n("jsonb")
            + n("nextval(")
            + n("create extension");
        score[1] += n("`") / 2
            + n("auto_increment")
            + n("engine=")
            + n("engine =")
            + n(" unsigned")
            + n("modify column");
        score[2] += n("autoincrement") * 2 + n("pragma ") + n("without rowid");
    }
    let best = (0..3).max_by_key(|i| score[*i])?;
    if score[best] == 0 {
        return None;
    }
    Some([Engine::Postgres, Engine::Mysql, Engine::Sqlite][best])
}

/// Detect and collect: the folder as migrations (`tool` overrides the
/// detected one).
pub fn load(files: &[SourceFile], tool: Option<Tool>) -> ErdResult<Folder> {
    let tool = tool.unwrap_or_else(|| detect(files));
    let migrations = collect(tool, files)?;
    Ok(Folder {
        tool,
        engine: guess_engine(files),
        migrations,
    })
}

/// The `.sql` files (and `migration_lock.toml`) under `root`, up to six
/// levels deep, skipping hidden folders, `node_modules` and `target`.
///
/// S5b #34 / #35: symbolic links and anything but regular files and folders
/// are skipped (never followed, so the walk stays inside `root`), and a file
/// over [`MAX_SQL_FILE_BYTES`] or a folder over [`MAX_SQL_FOLDER_BYTES`] in
/// total is refused with an error naming it.
pub fn read_folder(root: &Path) -> std::io::Result<Vec<SourceFile>> {
    fn walk(
        root: &Path,
        dir: &Path,
        depth: usize,
        total: &mut u64,
        out: &mut Vec<SourceFile>,
    ) -> std::io::Result<()> {
        if depth > 6 || out.len() > 20_000 {
            return Ok(());
        }
        let mut entries: Vec<_> = std::fs::read_dir(dir)?.filter_map(Result::ok).collect();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for e in entries {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            // `DirEntry::file_type` does not follow links.
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if name.starts_with('.') || name == "node_modules" || name == "target" {
                    continue;
                }
                walk(root, &p, depth + 1, total, out)?;
            } else if ft.is_file() && (name.ends_with(".sql") || name == "migration_lock.toml") {
                let rel = p
                    .strip_prefix(root)
                    .unwrap_or(&p)
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                let bytes = limits::read_capped(&p, &rel, MAX_SQL_FILE_BYTES)
                    .map_err(std::io::Error::other)?;
                *total += bytes.len() as u64;
                if *total > MAX_SQL_FOLDER_BYTES {
                    return Err(std::io::Error::other(format!(
                        "the .sql files under this folder are over the {} MB limit together; not opened",
                        MAX_SQL_FOLDER_BYTES / limits::MIB
                    )));
                }
                out.push(SourceFile {
                    path: rel,
                    text: match String::from_utf8(bytes) {
                        Ok(s) => s,
                        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
                    },
                });
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    let mut total = 0u64;
    walk(root, root, 0, &mut total, &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(p: &str, t: &str) -> SourceFile {
        SourceFile::new(p, t)
    }

    fn order(m: &[Migration]) -> Vec<String> {
        m.iter().map(Migration::title).collect()
    }

    #[test]
    fn flyway_orders_dotted_versions_and_puts_repeatables_last() {
        let files = [
            f("V1.10__later.sql", "create table c (id int);"),
            f("V1.9__earlier.sql", "create table b (id int);"),
            f("V1__init.sql", "create table a (id int);"),
            f("R__views.sql", "create view v as select 1;"),
            f("U1.9__earlier.sql", "drop table b;"),
            f("V2_1__underscore.sql", "create table d (id int);"),
            f("notes.txt", ""),
        ];
        assert_eq!(detect(&files), Tool::Flyway);
        let m = collect(Tool::Flyway, &files).unwrap();
        assert_eq!(
            order(&m),
            [
                "1 init",
                "1.9 earlier",
                "1.10 later",
                "2.1 underscore",
                "views"
            ]
        );
        assert_eq!(m[1].down.as_deref(), Some("drop table b;"));
        assert!(m[0].down.is_none());
    }

    #[test]
    fn golang_migrate_pairs_up_and_down_and_rejects_duplicates() {
        let files = [
            f("000002_orders.up.sql", "b"),
            f("000002_orders.down.sql", "b-"),
            f("000010_tenth.up.sql", "j"),
            f("000001_init.up.sql", "a"),
            f("000001_init.down.sql", "a-"),
        ];
        assert_eq!(detect(&files), Tool::GolangMigrate);
        let m = collect(Tool::GolangMigrate, &files).unwrap();
        assert_eq!(order(&m), ["000001 init", "000002 orders", "000010 tenth"]);
        assert_eq!(m[1].down.as_deref(), Some("b-"));
        assert_eq!(m[1].down_file.as_deref(), Some("000002_orders.down.sql"));
        assert!(m[2].down.is_none());
        let dup = [f("1_a.up.sql", ""), f("01_b.up.sql", "")];
        let e = collect(Tool::GolangMigrate, &dup).unwrap_err().to_string();
        assert!(e.starts_with("two migrations with version"), "{e}");
    }

    #[test]
    fn sqlx_both_layouts() {
        let rev = [
            f("migrations/20240102000000_b.up.sql", "b"),
            f("migrations/20240102000000_b.down.sql", "b-"),
            f("migrations/20240101093000_a.up.sql", "a"),
            f("migrations/20240101093000_a.down.sql", "a-"),
        ];
        assert_eq!(detect(&rev), Tool::Sqlx);
        let m = collect(Tool::Sqlx, &rev).unwrap();
        assert_eq!(order(&m), ["20240101093000 a", "20240102000000 b"]);
        assert_eq!(m[0].date.as_deref(), Some("2024-01-01 09:30"));
        assert_eq!(m[0].down.as_deref(), Some("a-"));
        let simple = [f("migrations/2_b.sql", "b"), f("migrations/1_a.sql", "a")];
        assert_eq!(detect(&simple), Tool::Sqlx);
        assert_eq!(
            order(&collect(Tool::Sqlx, &simple).unwrap()),
            ["1 a", "2 b"]
        );
    }

    #[test]
    fn dbmate_splits_up_and_down_keeping_line_numbers() {
        let text = "-- migrate:up\ncreate table a (id int);\n\n-- migrate:down\ndrop table a;\n";
        let files = [f("db/migrations/20240101000000_a.sql", text)];
        assert_eq!(detect(&files), Tool::Dbmate);
        let m = collect(Tool::Dbmate, &files).unwrap();
        assert_eq!(m[0].up, "\ncreate table a (id int);\n\n");
        assert_eq!(m[0].down.as_deref(), Some("\n\n\n\ndrop table a;\n"));
        assert_eq!(m[0].date.as_deref(), Some("2024-01-01 00:00"));
    }

    #[test]
    fn diesel_and_prisma_folders() {
        let diesel = [
            f("migrations/00000000000000_diesel_initial_setup/up.sql", "x"),
            f(
                "migrations/00000000000000_diesel_initial_setup/down.sql",
                "x-",
            ),
            f("migrations/2024-01-02-120000_create_posts/up.sql", "p"),
            f("migrations/2024-01-02-120000_create_posts/down.sql", "p-"),
        ];
        assert_eq!(detect(&diesel), Tool::Diesel);
        let m = collect(Tool::Diesel, &diesel).unwrap();
        assert_eq!(
            order(&m),
            [
                "00000000000000 diesel_initial_setup",
                "2024-01-02-120000 create_posts"
            ]
        );
        assert_eq!(m[1].down.as_deref(), Some("p-"));
        assert_eq!(m[1].date.as_deref(), Some("2024-01-02 12:00"));

        let prisma = [
            f(
                "migrations/migration_lock.toml",
                "provider = \"postgresql\"\n",
            ),
            f("migrations/20240105000000_add_tags/migration.sql", "t"),
            f("migrations/20240101000000_init/migration.sql", "i"),
        ];
        assert_eq!(detect(&prisma), Tool::Prisma);
        let folder = load(&prisma, None).unwrap();
        assert_eq!(folder.engine, Some(Engine::Postgres));
        assert_eq!(
            order(&folder.migrations),
            ["20240101000000 init", "20240105000000 add_tags"]
        );
        assert!(folder.migrations[0].down.is_none());
    }

    #[test]
    fn liquibase_padding_stays_linear_and_too_many_changesets_are_refused() {
        let mut text = String::from("--liquibase formatted sql\n");
        for k in 0..9_000 {
            text.push_str(&format!("--changeset a:{k}\n"));
        }
        let t = std::time::Instant::now();
        let sets = liquibase_changesets(&text);
        assert_eq!(sets.len(), 9_000);
        let padded: usize = sets.iter().map(|c| c.up.len()).sum();
        assert!(padded <= 3 * text.len(), "{padded}");
        assert!(t.elapsed().as_secs() < 1);
        for k in 9_000..10_001 {
            text.push_str(&format!("--changeset a:{k}\n"));
        }
        let files = [f("changelog.sql", &text)];
        let e = collect(Tool::Liquibase, &files).unwrap_err().to_string();
        assert!(e.contains("over the limit"), "{e}");
    }

    #[test]
    fn more_migrations_than_the_timeline_limit_are_refused() {
        let files: Vec<SourceFile> = (0..=limits::MAX_TIMELINE_STEPS)
            .map(|k| f(&format!("{k:06}_m.up.sql"), ""))
            .collect();
        let e = collect(detect(&files), &files).unwrap_err().to_string();
        assert!(e.contains("timeline limit"), "{e}");
    }

    #[cfg(unix)]
    #[test]
    fn read_folder_skips_symlinks_and_refuses_big_files() {
        let dir = std::env::temp_dir().join(format!("dbreak-s5b-folder-{}", std::process::id()));
        let outside = dir.join("outside");
        let root = dir.join("root");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(outside.join("secret.sql"), "select 'secret';").unwrap();
        std::fs::write(root.join("001_a.sql"), "create table a (id int);").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("linked")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.sql"), root.join("002_b.sql")).unwrap();
        let files = read_folder(&root).unwrap();
        let names: Vec<&str> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(names, ["001_a.sql"]);
        // A file over the per-file cap is refused, not truncated.
        let big = std::fs::File::create(root.join("003_big.sql")).unwrap();
        big.set_len(MAX_SQL_FILE_BYTES + 1).unwrap();
        let e = read_folder(&root).unwrap_err().to_string();
        assert!(e.contains("limit"), "{e}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn liquibase_changesets_with_rollbacks() {
        let text = "--liquibase formatted sql\n\n--changeset alice:1\n--comment: first table\ncreate table a (id int);\n--rollback drop table a;\n\n--changeset bob:2\nalter table a add column b int;\n";
        let files = [f("changelog.sql", text), f("other.sql", "select 1;")];
        assert_eq!(detect(&files), Tool::Liquibase);
        let m = collect(Tool::Liquibase, &files).unwrap();
        assert_eq!(order(&m), ["alice:1 first table", "bob:2"]);
        assert_eq!(m[0].down.as_deref(), Some("drop table a;\n"));
        assert_eq!(m[0].file, "changelog.sql#alice:1");
        // Line 5 of the file is line 5 of the up text.
        assert_eq!(m[0].up.lines().nth(4), Some("create table a (id int);"));
        assert!(m[1].down.is_none());
    }

    #[test]
    fn plain_files_in_natural_order_and_engine_guess() {
        let files = [
            f("10_more.sql", "create table b (id serial);"),
            f(
                "2_base.sql",
                "create table a (id int auto_increment primary key) engine=InnoDB;",
            ),
            f("schema.sql", "create table `c` (`id` int);"),
        ];
        assert_eq!(detect(&files), Tool::Plain);
        let m = collect(Tool::Plain, &files).unwrap();
        assert_eq!(order(&m), ["2_base.sql", "10_more.sql", "schema.sql"]);
        assert_eq!(guess_engine(&files), Some(Engine::Mysql));
        assert_eq!(
            guess_engine(&[f("a.sql", "create table t (id int);")]),
            None
        );
    }

    #[test]
    fn the_bundled_demo_folder_reads() {
        let root =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../demo/migrations/golang-migrate");
        let files = read_folder(&root).unwrap();
        let folder = load(&files, None).unwrap();
        assert_eq!(folder.tool, Tool::GolangMigrate);
        assert_eq!(folder.engine, Some(Engine::Postgres));
        assert_eq!(folder.migrations.len(), 6);
        assert!(folder.migrations.iter().all(|m| m.down.is_some()));
    }
}
