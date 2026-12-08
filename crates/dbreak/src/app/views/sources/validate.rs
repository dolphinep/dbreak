//! X12: inline validation of the connection editor. [`validate`] lists
//! every problem of the draft by field (in the order the fields are drawn);
//! [`Touch`] decides which of them are shown: nothing when the window
//! opens, a field once the user left it after editing, every field after
//! the first Save / Save & connect / Test connection click.
//! X12 C: a problem has a [`Severity`]; a warning (another source has the
//! same name) shows at once and never blocks Save. Browse… checks only the
//! fields a connection needs ([`connect_errors`]).
//!
//! Pure apart from the file checks, which go through an `exists` function
//! so the table tests run without a disk.

use std::collections::HashSet;
use std::path::Path;

use super::SourceEditor;
use crate::workspace as wsp;

/// A field of the connection editor that can carry an error.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(in crate::app) enum Field {
    Name,
    Host,
    Port,
    User,
    /// Never an error since X12: an empty database on a networked engine is
    /// allowed (browse the server). Kept so the row takes part in focus.
    Database,
    Path,
    DataFiles,
    SshHost,
    SshUser,
    SshPort,
    SshKey,
    PasswordCommand,
}

/// How bad a problem is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::app) enum Severity {
    /// Save / Test connection refuse the draft until it is fixed.
    Error,
    /// Said under the field (theme `yolk`), never blocks anything.
    Warning,
}

/// One problem of the draft.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(in crate::app) struct FieldError {
    pub field: Field,
    pub msg: String,
    pub severity: Severity,
}

impl FieldError {
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}

/// The fields a connection needs (Browse… checks only these).
const CONNECT_FIELDS: [Field; 8] = [
    Field::Host,
    Field::Port,
    Field::User,
    Field::PasswordCommand,
    Field::SshHost,
    Field::SshUser,
    Field::SshPort,
    Field::SshKey,
];

/// X12 C: the errors that stop a connection to the server (Browse…): host,
/// port, user, password command and the SSH tunnel; not the name or the
/// database.
pub(in crate::app) fn connect_errors(errs: &[FieldError]) -> Vec<&FieldError> {
    errs.iter()
        .filter(|e| e.is_error() && CONNECT_FIELDS.contains(&e.field))
        .collect()
}

/// A TCP port: a number from 1 to 65535 (spaces around it are fine).
pub(super) fn port(s: &str) -> Option<u16> {
    s.trim().parse::<u16>().ok().filter(|p| *p != 0)
}

/// Every problem of the editor's draft, checked against the real disk.
pub(in crate::app) fn validate(e: &SourceEditor) -> Vec<FieldError> {
    validate_with(e, &|p| p.exists())
}

/// [`validate`] with the file check passed in (tests).
pub(super) fn validate_with(e: &SourceEditor, exists: &dyn Fn(&Path) -> bool) -> Vec<FieldError> {
    let mut out = Vec::new();
    let mut add = |field: Field, msg: String, severity: Severity| {
        out.push(FieldError {
            field,
            msg,
            severity,
        })
    };
    let d = &e.draft;
    let name = d.name.trim();
    if name.is_empty() {
        add(
            Field::Name,
            "give the data source a name".into(),
            Severity::Error,
        );
    } else if name_taken(&e.taken_names, name) {
        add(
            Field::Name,
            format!("another source is called {name}"),
            Severity::Warning,
        );
    }
    let mut err = |field: Field, msg: String| add(field, msg, Severity::Error);
    if d.kind.networked() {
        if d.host.trim().is_empty() {
            err(
                Field::Host,
                "type the host (localhost for this machine)".into(),
            );
        }
        if port(&e.port).is_none() {
            err(Field::Port, "a port from 1 to 65535".into());
        }
        if d.user.trim().is_empty() {
            err(Field::User, "type the user name".into());
        }
        if e.pw_kind == wsp::PwKind::Command && e.pw_cmd.trim().is_empty() {
            err(
                Field::PasswordCommand,
                "type the password command, or choose another password option".into(),
            );
        }
        // X12: no check on `database` — empty = browse every database.
        if e.use_ssh {
            ssh_errors(e, exists, &mut err);
        }
    } else {
        let path = d.path.trim();
        if path.is_empty() {
            err(Field::Path, "choose a database file, or In-memory".into());
        } else if path != ":memory:" {
            let full = crate::env::expand_home(path);
            if d.kind == wsp::Kind::Duckdb && e.path_new {
                // "Create new…": DuckDB makes the file on Connect, in a
                // folder that must exist.
                if let Some(dir) = full.parent()
                    && !dir.as_os_str().is_empty()
                    && !exists(dir)
                {
                    err(Field::Path, format!("no such folder: {}", dir.display()));
                }
            } else if !exists(&full) {
                err(
                    Field::Path,
                    format!("no such file: {path} (Create new… makes an empty database)"),
                );
            }
        }
        let missing: Vec<&str> = d
            .data_files
            .iter()
            .map(|f| f.trim())
            .filter(|f| !exists(&crate::env::expand_home(f)))
            .collect();
        if !missing.is_empty() {
            err(
                Field::DataFiles,
                format!(
                    "missing data file{}: {}",
                    if missing.len() == 1 { "" } else { "s" },
                    missing.join(", ")
                ),
            );
        }
    }
    out
}

/// X12 C: `name` is already used by one of `taken` (the other sources),
/// trimmed and ignoring case (Unicode lower case, so Thai and accented
/// names compare too).
fn name_taken(taken: &[String], name: &str) -> bool {
    let want = name.trim().to_lowercase();
    taken.iter().any(|t| t.trim().to_lowercase() == want)
}

/// The SSH tunnel rows (only when the tunnel is on).
fn ssh_errors(
    e: &SourceEditor,
    exists: &dyn Fn(&Path) -> bool,
    err: &mut impl FnMut(Field, String),
) {
    let s = &e.ssh;
    let builtin = s.mode == wsp::SshMode::Builtin;
    if s.host.trim().is_empty() {
        err(
            Field::SshHost,
            if builtin {
                "type the SSH host".into()
            } else {
                "type the SSH host or a ~/.ssh/config alias".into()
            },
        );
    }
    if port(&e.ssh_port).is_none() {
        err(Field::SshPort, "an SSH port from 1 to 65535".into());
    }
    if builtin && s.user.trim().is_empty() {
        err(
            Field::SshUser,
            "the built-in client needs a user (the system client can take it from ~/.ssh/config)"
                .into(),
        );
    }
    let key = s.key_path.trim();
    if builtin && !key.is_empty() && !exists(&crate::env::expand_home(key)) {
        err(Field::SshKey, format!("no such key file: {key}"));
    }
}

/// Which fields show their error.
#[derive(Default, Debug)]
pub(in crate::app) struct Touch {
    edited: HashSet<Field>,
    left: HashSet<Field>,
    all: bool,
}

impl Touch {
    /// The user typed in the field.
    pub fn changed(&mut self, f: Field) {
        self.edited.insert(f);
    }

    /// The field lost the keyboard focus: show it from now on if it was
    /// edited (tabbing through an untouched form shows nothing).
    pub fn left(&mut self, f: Field) {
        if self.edited.contains(&f) {
            self.left.insert(f);
        }
    }

    /// Save / Save & connect / Test connection was clicked.
    pub fn all(&mut self) {
        self.all = true;
    }

    /// X12 C: show `f` from now on (Browse… with a field a connection
    /// needs left wrong).
    pub fn reveal(&mut self, f: Field) {
        self.left.insert(f);
    }

    pub fn shows(&self, f: Field) -> bool {
        self.all || self.left.contains(&f)
    }
}

/// The editor's inline-error state.
#[derive(Default, Debug)]
pub(in crate::app) struct Inline {
    pub touch: Touch,
    /// The field to give the keyboard focus on the next frame (the first
    /// failing one after Save / Test).
    pub focus: Option<Field>,
}

/// The problem to draw under `f`, if any: an error once the field shows
/// ([`Touch`]), a warning at once.
pub(in crate::app) fn shown<'a>(
    errs: &'a [FieldError],
    touch: &Touch,
    f: Field,
) -> Option<&'a FieldError> {
    errs.iter()
        .find(|e| e.field == f && (!e.is_error() || touch.shows(f)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{DataSource, Kind, PwKind, SshMode};

    const FILE: &str = "/data/shop.sqlite";
    const DUCK: &str = "/data/shop.duckdb";
    const CSV: &str = "/data/sales.csv";
    const KEY: &str = "/keys/id_ed25519";

    fn on_disk(p: &Path) -> bool {
        [FILE, DUCK, CSV, KEY, "/data"]
            .iter()
            .any(|x| p == Path::new(x))
    }

    fn net(kind: Kind) -> SourceEditor {
        let ds = DataSource {
            name: "shop".into(),
            kind,
            host: "localhost".into(),
            port: kind.default_port(),
            user: "app".into(),
            database: "shop".into(),
            ..Default::default()
        };
        let mut e = SourceEditor::new(ds, None);
        e.pw_kind = PwKind::Ask;
        e
    }

    fn file(kind: Kind, path: &str) -> SourceEditor {
        let ds = DataSource {
            name: "shop".into(),
            kind,
            path: path.into(),
            port: 0,
            ..Default::default()
        };
        SourceEditor::new(ds, None)
    }

    /// The fields with an error (warnings left out).
    fn fields(e: &SourceEditor) -> Vec<Field> {
        validate_with(e, &on_disk)
            .iter()
            .filter(|x| x.is_error())
            .map(|x| x.field)
            .collect()
    }

    #[test]
    fn valid_drafts_have_no_errors() {
        for k in [Kind::Postgres, Kind::Mysql] {
            assert_eq!(fields(&net(k)), [], "{k:?}");
        }
        assert_eq!(fields(&file(Kind::Sqlite, FILE)), []);
        assert_eq!(fields(&file(Kind::Sqlite, ":memory:")), []);
        assert_eq!(fields(&file(Kind::Duckdb, DUCK)), []);
        assert_eq!(fields(&file(Kind::Duckdb, ":memory:")), []);
    }

    #[test]
    fn empty_database_is_fine_on_networked_engines() {
        for k in [Kind::Postgres, Kind::Mysql] {
            let mut e = net(k);
            e.draft.database.clear();
            assert_eq!(fields(&e), [], "{k:?}");
        }
    }

    #[test]
    fn networked_rules_table() {
        type Edit = fn(&mut SourceEditor);
        let rows: [(&str, Edit, Field); 9] = [
            ("name", |e| e.draft.name = "  ".into(), Field::Name),
            ("host", |e| e.draft.host.clear(), Field::Host),
            ("user", |e| e.draft.user = " ".into(), Field::User),
            ("port text", |e| e.port = "54x".into(), Field::Port),
            ("port 0", |e| e.port = "0".into(), Field::Port),
            ("port too big", |e| e.port = "65536".into(), Field::Port),
            ("port empty", |e| e.port.clear(), Field::Port),
            (
                "password command",
                |e| {
                    e.pw_kind = PwKind::Command;
                    e.pw_cmd = "  ".into();
                },
                Field::PasswordCommand,
            ),
            (
                "ssh host",
                |e| {
                    e.use_ssh = true;
                    e.ssh.mode = SshMode::System;
                    e.ssh.host.clear();
                },
                Field::SshHost,
            ),
        ];
        for k in [Kind::Postgres, Kind::Mysql] {
            for (what, edit, want) in &rows {
                let mut e = net(k);
                edit(&mut e);
                assert_eq!(fields(&e), [*want], "{k:?} {what}");
            }
        }
    }

    #[test]
    fn ports_in_range_pass() {
        for p in ["1", " 5432 ", "65535"] {
            assert!(port(p).is_some(), "{p}");
        }
    }

    #[test]
    fn ssh_rules() {
        let mut e = net(Kind::Postgres);
        e.use_ssh = true;
        e.ssh.mode = SshMode::Builtin;
        e.ssh.host = "bastion".into();
        e.ssh.user = String::new();
        e.ssh_port = "70000".into();
        e.ssh.key_path = "/keys/missing".into();
        assert_eq!(
            fields(&e),
            [Field::SshPort, Field::SshUser, Field::SshKey],
            "built-in: port, user, key"
        );
        e.ssh_port = "22".into();
        e.ssh.user = "ops".into();
        e.ssh.key_path = KEY.into();
        assert_eq!(fields(&e), []);
        // An empty key = the agent.
        e.ssh.key_path.clear();
        assert_eq!(fields(&e), []);
        // The system client takes the user and key from ~/.ssh/config and
        // checks nothing on disk itself.
        e.ssh.mode = SshMode::System;
        e.ssh.user.clear();
        e.ssh.key_path = "/keys/missing".into();
        assert_eq!(fields(&e), []);
        // A tunnel that is off is not checked.
        e.use_ssh = false;
        e.ssh.host.clear();
        assert_eq!(fields(&e), []);
    }

    #[test]
    fn file_rules_table() {
        for k in [Kind::Sqlite, Kind::Duckdb] {
            assert_eq!(fields(&file(k, "")), [Field::Path], "{k:?} empty");
            assert_eq!(
                fields(&file(k, "/data/missing.db")),
                [Field::Path],
                "{k:?} missing file"
            );
            // Networked fields are not asked for.
            let mut e = file(k, ":memory:");
            e.port = "x".into();
            e.pw_kind = PwKind::Command;
            e.pw_cmd.clear();
            assert_eq!(fields(&e), [], "{k:?} networked fields ignored");
        }
    }

    #[test]
    fn duckdb_create_new_needs_only_the_folder() {
        let mut e = file(Kind::Duckdb, "/data/new.duckdb");
        e.path_new = true;
        assert_eq!(fields(&e), []);
        e.draft.path = "/nowhere/new.duckdb".into();
        let errs = validate_with(&e, &on_disk);
        assert_eq!(errs.len(), 1);
        assert!(errs[0].msg.contains("no such folder"), "{}", errs[0].msg);
        // SQLite's Create new… writes the file at once: it must exist.
        let mut e = file(Kind::Sqlite, "/data/new.sqlite");
        e.path_new = true;
        assert_eq!(fields(&e), [Field::Path]);
    }

    #[test]
    fn duckdb_data_files_must_exist() {
        let mut e = file(Kind::Duckdb, ":memory:");
        e.draft.data_files = vec![CSV.into()];
        assert_eq!(fields(&e), []);
        e.draft.data_files.push("/data/gone.parquet".into());
        let errs = validate_with(&e, &on_disk);
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].field, Field::DataFiles);
        assert!(errs[0].msg.contains("gone.parquet"), "{}", errs[0].msg);
    }

    #[test]
    fn errors_come_in_form_order() {
        let mut e = net(Kind::Postgres);
        e.draft.name.clear();
        e.draft.host.clear();
        e.port = "x".into();
        e.draft.user.clear();
        e.pw_kind = PwKind::Command;
        e.use_ssh = true;
        e.ssh.mode = SshMode::Builtin;
        e.ssh.host.clear();
        e.ssh_port = "x".into();
        e.ssh.key_path = "/keys/missing".into();
        assert_eq!(
            fields(&e),
            [
                Field::Name,
                Field::Host,
                Field::Port,
                Field::User,
                Field::PasswordCommand,
                Field::SshHost,
                Field::SshPort,
                Field::SshUser,
                Field::SshKey,
            ]
        );
    }

    fn msg<'a>(errs: &'a [FieldError], t: &Touch, f: Field) -> Option<&'a str> {
        shown(errs, t, f).map(|e| e.msg.as_str())
    }

    #[test]
    fn nothing_shows_until_a_field_is_left_after_editing() {
        let errs = vec![
            FieldError {
                field: Field::Host,
                msg: "host".into(),
                severity: Severity::Error,
            },
            FieldError {
                field: Field::User,
                msg: "user".into(),
                severity: Severity::Error,
            },
        ];
        let mut t = Touch::default();
        assert_eq!(msg(&errs, &t, Field::Host), None, "fresh dialog");
        // Tabbing through without typing shows nothing.
        t.left(Field::Host);
        assert_eq!(msg(&errs, &t, Field::Host), None);
        // Typing alone is not enough: wait until the field is left.
        t.changed(Field::Host);
        assert_eq!(msg(&errs, &t, Field::Host), None);
        t.left(Field::Host);
        assert_eq!(msg(&errs, &t, Field::Host), Some("host"));
        assert_eq!(msg(&errs, &t, Field::User), None, "other fields stay quiet");
        // A field without an error shows nothing even when touched.
        t.changed(Field::Name);
        t.left(Field::Name);
        assert_eq!(msg(&errs, &t, Field::Name), None);
        // Save / Test shows them all.
        t.all();
        assert_eq!(msg(&errs, &t, Field::User), Some("user"));
    }

    #[test]
    fn a_name_another_source_has_is_a_warning_only() {
        for k in [Kind::Postgres, Kind::Mysql, Kind::Sqlite, Kind::Duckdb] {
            let mut e = if k.networked() { net(k) } else { file(k, FILE) };
            e.taken_names = vec!["dev".into(), " Shop ".into()];
            let all = validate_with(&e, &on_disk);
            assert_eq!(all.len(), 1, "{k:?}: {all:?}");
            assert_eq!(all[0].field, Field::Name);
            assert_eq!(all[0].severity, Severity::Warning);
            assert_eq!(all[0].msg, "another source is called shop");
            // Never blocks: no error for Save / Test.
            assert_eq!(fields(&e), [], "{k:?}");
            // Shown at once, before the field was touched.
            assert_eq!(
                msg(&all, &Touch::default(), Field::Name),
                Some("another source is called shop")
            );
        }
        // Case and spaces do not matter; Unicode lower case too.
        let mut e = net(Kind::Postgres);
        e.taken_names = vec!["ร้านกาแฟ Ä".into()];
        e.draft.name = "  ร้านกาแฟ ä ".into();
        assert_eq!(validate_with(&e, &on_disk).len(), 1);
        // A different name, or no name at all (that is an error, not both).
        e.draft.name = "ร้านกาแฟ 2".into();
        assert_eq!(validate_with(&e, &on_disk), []);
        e.draft.name = " ".into();
        let all = validate_with(&e, &on_disk);
        assert_eq!(all.len(), 1);
        assert!(all[0].is_error());
    }

    #[test]
    fn browse_checks_only_what_a_connection_needs() {
        let mut e = net(Kind::Postgres);
        e.draft.name.clear();
        e.draft.database.clear();
        let all = validate_with(&e, &on_disk);
        assert!(
            connect_errors(&all).is_empty(),
            "no name is fine for Browse…"
        );
        e.draft.host.clear();
        e.port = "0".into();
        e.use_ssh = true;
        e.ssh.mode = SshMode::Builtin;
        e.ssh.host = "bastion".into();
        e.ssh.user.clear();
        let all = validate_with(&e, &on_disk);
        let got: Vec<Field> = connect_errors(&all).iter().map(|x| x.field).collect();
        assert_eq!(got, [Field::Host, Field::Port, Field::SshUser]);
        // Browse… reveals them without touching the rest.
        let mut t = Touch::default();
        for f in &got {
            t.reveal(*f);
        }
        assert_eq!(
            msg(&all, &t, Field::Host),
            Some("type the host (localhost for this machine)")
        );
        assert_eq!(msg(&all, &t, Field::Name), None);
    }
}
