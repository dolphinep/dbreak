//! The connection editor window (New / Edit data source): one section per
//! function over the editor's draft; the password rows are `password`,
//! the SSH rows `ssh`, the Test connection report `test`. X12: fields with
//! a problem get a danger border and the message under them (`validate`).

use super::validate::{Inline, Severity, shown};
use super::*;

/// What the editor window reads from the app besides the draft.
pub(super) struct EditorCx<'a> {
    pub p: &'static Palette,
    /// A persistent secrets store is available (keychain or file).
    pub persistent: bool,
    /// The store is the encrypted master password file.
    pub file_backend: bool,
    pub secrets_note: &'a Option<String>,
}

/// What the window's buttons asked for this frame.
#[derive(Default)]
pub(super) struct EditorOut {
    pub open: bool,
    pub do_test: bool,
    pub do_cmd_test: bool,
    pub do_save: bool,
    pub do_connect: bool,
    /// X12 C: Browse… beside Database.
    pub do_browse: bool,
}

/// The label key of the row being drawn (set by [`label`], read by [`cell`]).
fn row_key_id() -> egui::Id {
    egui::Id::unique("source_editor_row_key")
}

/// The height of a single-line field, as [`field`] last drew one.
/// The multi-line field of the form (the password command), if drawn: Enter
/// there types a new line instead of confirming the dialog.
pub(super) fn multiline_id() -> egui::Id {
    egui::Id::unique("source_editor_multiline")
}

fn field_h_id() -> egui::Id {
    egui::Id::unique("source_editor_field_h")
}

/// The label of a grid row, at the top of the row: level with the row's
/// first line (a field) even when an error or a hint makes the row taller
/// (an egui grid centres every cell vertically). A row whose content can
/// grow draws it with [`cell`], which keeps its height for the label's
/// next frame.
pub(super) fn label(ui: &mut egui::Ui, p: &Palette, t: &str) {
    let key = egui::Id::unique(("source_editor_row_h", t));
    let row_h = ui.data(|d| d.get_temp::<f32>(key)).unwrap_or(0.0);
    let field_h = ui
        .data(|d| d.get_temp::<f32>(field_h_id()))
        .unwrap_or(ui.spacing().interact_size.y);
    let galley = egui::WidgetText::from(RichText::new(t).color(p.text_dim)).into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        f32::INFINITY,
        TextStyle::Body,
    );
    // The first line: a field, or the whole row when that is shorter.
    let line = if row_h > 0.0 {
        field_h.min(row_h)
    } else {
        field_h
    };
    let size = egui::vec2(galley.size().x, row_h.max(line));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let y = rect.top() + ((line - galley.size().y) / 2.0).max(0.0);
    ui.painter()
        .galley(egui::pos2(rect.left(), y), galley, p.text_dim);
    ui.data_mut(|d| d.insert_temp(row_key_id(), Some(key)));
}

/// The content cell of a row a [`label`] started, top to bottom; its
/// height sizes the label next frame (drawn now when it changed).
/// X12 C: the height measured is the content's (`min_rect` of the
/// column); the first frame of the window wraps messages narrow, so a row
/// with a message from the start settles over a few frames.
pub(super) fn cell<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let (inner, h) = ui
        .vertical(|ui| {
            let v = add(ui);
            (v, ui.min_rect().height())
        })
        .inner;
    if let Some(key) = ui
        .data_mut(|d| d.remove_temp::<Option<egui::Id>>(row_key_id()))
        .flatten()
    {
        let old = ui.data(|d| d.get_temp::<f32>(key)).unwrap_or(0.0);
        if (h - old).abs() > 0.5 {
            ui.data_mut(|d| d.insert_temp(key, h));
            ui.ctx().request_repaint();
        }
    }
    inner
}

/// X12: a text field of the editor. Typing and leaving it go to the
/// inline state, it takes the focus when Save / Test asked for it, and it
/// gets a danger border while its error shows.
pub(super) fn field(
    ui: &mut egui::Ui,
    p: &Palette,
    inline: &mut Inline,
    errs: &[FieldError],
    f: Field,
    te: egui::TextEdit<'_>,
) -> egui::Response {
    let r = ui.add(te);
    ui.data_mut(|d| d.insert_temp(field_h_id(), r.rect.height()));
    if r.changed() {
        inline.touch.changed(f);
    }
    if r.lost_focus() {
        inline.touch.left(f);
    }
    // The name has the keyboard when the editor opens (Tab walks on).
    if f == Field::Name {
        crate::ui::dialog::autofocus(ui, &r);
    }
    if inline.focus == Some(f) {
        r.request_focus();
        r.scroll_to_me(None);
        inline.focus = None;
    }
    if let Some(fe) = shown(errs, &inline.touch, f) {
        mark(ui, p, r.rect, fe.severity);
    }
    r
}

/// X12: the border of a field with a problem: `danger` for an error,
/// `yolk` for a warning.
pub(super) fn mark(ui: &egui::Ui, p: &Palette, rect: egui::Rect, sev: Severity) {
    let c = match sev {
        Severity::Error => p.danger,
        Severity::Warning => p.yolk,
    };
    ui.painter().rect_stroke(
        rect,
        ui.visuals().widgets.inactive.corner_radius,
        egui::Stroke::new(1.5, c),
        egui::StrokeKind::Inside,
    );
}

/// X12: a problem's message under its field, small: `danger` for an
/// error, `yolk_text` for a warning.
pub(super) fn message(ui: &mut egui::Ui, p: &Palette, sev: Severity, msg: &str) {
    let (ic, c) = match sev {
        Severity::Error => (icon::WARNING_CIRCLE, p.danger),
        Severity::Warning => (icon::WARNING, p.yolk_text),
    };
    ui.add(
        egui::Label::new(
            RichText::new(format!("{ic}  {msg}"))
                .size(FS_SMALL)
                .color(c),
        )
        .wrap(),
    );
}

/// X12: the messages of `fields` that show, small, under the field(s).
pub(super) fn errors_under(
    ui: &mut egui::Ui,
    p: &Palette,
    inline: &Inline,
    errs: &[FieldError],
    fields: &[Field],
) {
    for f in fields {
        if let Some(fe) = shown(errs, &inline.touch, *f) {
            message(ui, p, fe.severity, &fe.msg);
        }
    }
}

impl DBreakApp {
    pub(in crate::app) fn source_editor_window(&mut self, ctx: &egui::Context) {
        if self.dialogs.source_editor.is_none() {
            return;
        }
        // Collect a finished test.
        if let Some(e) = self.dialogs.source_editor.as_mut()
            && let TestState::Running(rx) = &e.test
            && let Ok(r) = rx.try_recv()
        {
            e.test = TestState::Done(r);
        }
        if let Some(e) = self.dialogs.source_editor.as_mut()
            && let CmdTest::Running(rx) = &e.cmd_test
            && let Ok(r) = rx.try_recv()
        {
            e.cmd_test = CmdTest::Done(r);
        }
        if let Some(e) = self.dialogs.source_editor.as_mut() {
            e.poll_browse();
        }
        let p = crate::ui::tokens::pal_ctx(ctx);
        let secrets_note = self.secrets.note.clone();
        let cx = EditorCx {
            p,
            persistent: self.secrets.persistent(),
            file_backend: self.secrets.backend() == crate::secrets::Backend::File,
            secrets_note: &secrets_note,
        };
        let mut out = EditorOut {
            open: true,
            ..EditorOut::default()
        };
        let Some(e) = self.dialogs.source_editor.as_mut() else {
            return;
        };
        // X12: checked every frame; `Inline` decides what shows.
        let errs = e.problems();
        let title = if e.editing.is_some() {
            "Edit data source"
        } else {
            "New data source"
        };
        let shown = crate::ui::dialog::modal(
            ctx,
            "source_editor",
            icon::DATABASE,
            title,
            crate::ui::dialog::W_M,
            false,
            |ui| {
                url_row(ui, e, p);
                ui.add_space(S2);
                // X12 C: the form scrolls when the window is too short for
                // it (errors and hints make it taller); URL line and footer
                // stay put.
                let max_h = (ctx.content_rect().height() - 230.0).max(240.0);
                egui::ScrollArea::vertical()
                    .id_salt("source_editor_body")
                    .max_height(max_h)
                    // Not just what is left below the window's top: the
                    // window is centred on its own size.
                    .min_scrolled_height(max_h)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        egui::Grid::new("source_grid")
                            .num_columns(2)
                            .spacing([S3, S2])
                            .show(ui, |ui| {
                                general_rows(ui, e, p, &errs);
                                if e.draft.kind.networked() {
                                    network_rows(ui, e, p, &errs);
                                    password::password_rows(ui, e, &cx, &errs, &mut out);
                                    database_rows(ui, e, p, &errs, &mut out);
                                } else {
                                    file_rows(ui, e, p, &errs);
                                }
                                access_rows(ui, e, p);
                                privacy_rows(ui, e, p);
                                agent_rows(ui, e, p);
                                ssh::ssh_rows(ui, e, p, &errs);
                            });
                        ui.add_space(S2);
                        test::test_report(ui, e, p);
                    });
                footer(ui, e, &mut out);
            },
        );
        if shown.cancel {
            out.open = false;
        }
        // X12: Save with errors saves nothing: every field shows its error
        // and the first failing one gets the focus (Test does the same in
        // `start_test`).
        if out.do_save
            && let Some(e) = self.dialogs.source_editor.as_mut()
            && !e.check_all()
        {
            out.do_save = false;
            out.do_connect = false;
        }
        if out.do_test {
            self.start_test();
        }
        if out.do_browse {
            self.start_browse();
        }
        if out.do_cmd_test {
            self.start_cmd_test();
        }
        if out.do_save {
            match self.save_editor() {
                Ok(si) => {
                    self.dialogs.source_editor = None;
                    if out.do_connect {
                        self.connect_source(si);
                        let id = self.sources[si].ds.id.clone();
                        let ci = self.active;
                        if self.consoles[ci].source.is_empty()
                            || self.src_index(&self.consoles[ci].source).is_none()
                        {
                            self.bind_console(ci, &id);
                        }
                    }
                    return;
                }
                Err(err) => {
                    if let Some(e) = self.dialogs.source_editor.as_mut() {
                        e.note = Some((false, err));
                    }
                }
            }
        }
        if !out.open {
            self.dialogs.source_editor = None;
        }
    }
}

/// The URL line at the top: paste a connection URL to fill the form.
/// X12 C: a URL that does not parse is said under it, like a field error.
fn url_row(ui: &mut egui::Ui, e: &mut SourceEditor, p: &Palette) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon::LINK_SIMPLE).color(p.text_faint));
        let r = ui.add(
            egui::TextEdit::singleline(&mut e.url)
                .hint_text(w::hint(
                    "paste postgres://user:pw@host:5432/db?sslmode=require",
                ))
                .desired_width(f32::INFINITY),
        );
        if r.changed() {
            e.url_error = None;
            if e.url.trim_end().len() > "postgres://".len() {
                // Fill as soon as it parses; a half-typed URL just waits.
                if wsp::parse_url(&e.url).is_ok() {
                    e.apply_url();
                }
            }
        }
        if r.lost_focus() && !e.url.trim().is_empty() {
            e.apply_url();
        }
        if e.url_error.is_some() {
            mark(ui, p, r.rect, Severity::Error);
        }
    });
    if let Some(err) = &e.url_error {
        message(
            ui,
            p,
            Severity::Error,
            &format!("not a connection URL: {err}"),
        );
    }
    if let Some((ok, n)) = &e.note {
        ui.label(
            RichText::new(n)
                .size(FS_SMALL)
                .color(if *ok { p.text_faint } else { p.danger }),
        );
    }
}

/// Name, Group, Colour, Type.
fn general_rows(ui: &mut egui::Ui, e: &mut SourceEditor, p: &Palette, errs: &[FieldError]) {
    label(ui, p, "Name");
    cell(ui, |ui| {
        field(
            ui,
            p,
            &mut e.inline,
            errs,
            Field::Name,
            egui::TextEdit::singleline(&mut e.draft.name)
                .hint_text(w::hint("shop-dev"))
                .desired_width(300.0),
        );
        errors_under(ui, p, &e.inline, errs, &[Field::Name]);
    });
    ui.end_row();
    label(ui, p, "Group");
    let group_before = e.draft.group;
    ui.horizontal(|ui| {
        for g in Group::ALL {
            ui.selectable_value(&mut e.draft.group, g, g.label());
        }
    });
    // X9: a source moved to prod starts read-only.
    if e.draft.group != group_before && e.draft.group == Group::Prod {
        e.draft.set_access(wsp::AccessMode::ReadOnly);
    }
    ui.end_row();
    label(ui, p, "Colour");
    ui.horizontal(|ui| {
        for hex in std::iter::once("").chain(wsp::SWATCHES) {
            let c = wsp::parse_hex(hex).map(|[r, g, b]| Color32::from_rgb(r, g, b));
            let on = e.draft.color.eq_ignore_ascii_case(hex);
            let (rect, r) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), Sense::click());
            let fill = c.unwrap_or(src_color(&DataSource {
                color: String::new(),
                ..e.draft.clone()
            }));
            ui.painter().circle_filled(rect.center(), 7.0, fill);
            if on {
                ui.painter()
                    .circle_stroke(rect.center(), 8.5, egui::Stroke::new(1.5, p.text));
            }
            let r = r.on_hover_text(if hex.is_empty() { "group colour" } else { hex });
            if r.clicked() {
                e.draft.color = hex.to_owned();
            }
        }
        if e.draft.group == Group::Prod {
            ui.label(
                RichText::new("prod is always red")
                    .size(FS_SMALL)
                    .color(p.text_faint),
            );
        }
    });
    ui.end_row();
    label(ui, p, "Type");
    ui.horizontal(|ui| {
        for k in wsp::Kind::ALL {
            let text = format!("{}  {}", engine_icon(k), k.label());
            if ui.selectable_label(e.draft.kind == k, text).clicked() && e.draft.kind != k {
                // Keep a typed port; swap the engine default.
                if e.port.trim() == e.draft.kind.default_port().to_string() {
                    e.port = k.default_port().to_string();
                }
                e.draft.kind = k;
                e.test = TestState::Idle;
            }
        }
    });
    ui.end_row();
}

/// Host + port, User (networked engines).
fn network_rows(ui: &mut egui::Ui, e: &mut SourceEditor, p: &Palette, errs: &[FieldError]) {
    label(ui, p, "Host");
    cell(ui, |ui| {
        ui.horizontal(|ui| {
            field(
                ui,
                p,
                &mut e.inline,
                errs,
                Field::Host,
                egui::TextEdit::singleline(&mut e.draft.host).desired_width(220.0),
            );
            ui.label(RichText::new("port").color(p.text_dim));
            field(
                ui,
                p,
                &mut e.inline,
                errs,
                Field::Port,
                egui::TextEdit::singleline(&mut e.port).desired_width(56.0),
            );
        });
        errors_under(ui, p, &e.inline, errs, &[Field::Host, Field::Port]);
    });
    ui.end_row();
    label(ui, p, "User");
    cell(ui, |ui| {
        field(
            ui,
            p,
            &mut e.inline,
            errs,
            Field::User,
            egui::TextEdit::singleline(&mut e.draft.user).desired_width(300.0),
        );
        errors_under(ui, p, &e.inline, errs, &[Field::User]);
    });
    ui.end_row();
}

/// Database (+ X12 C Browse…), SSL (networked engines).
fn database_rows(
    ui: &mut egui::Ui,
    e: &mut SourceEditor,
    p: &Palette,
    errs: &[FieldError],
    out: &mut EditorOut,
) {
    label(ui, p, "Database");
    cell(ui, |ui| {
        let r = ui
            .horizontal(|ui| {
                let r = field(
                    ui,
                    p,
                    &mut e.inline,
                    errs,
                    Field::Database,
                    egui::TextEdit::singleline(&mut e.draft.database)
                        .hint_text(w::hint("all databases"))
                        .desired_width(300.0),
                );
                if browse::button(ui, e) {
                    out.do_browse = true;
                }
                r
            })
            .inner;
        if r.changed() && matches!(e.browse, browse::Browse::Failed(_)) {
            e.browse = browse::Browse::Idle;
        }
        browse::below(ui, p, e, r.rect);
        errors_under(ui, p, &e.inline, errs, &[Field::Database]);
        // X12: an empty database = a server source.
        ui.label(
            RichText::new("leave empty to browse every database on the server")
                .size(FS_SMALL)
                .color(p.text_faint),
        );
    });
    ui.end_row();
    label(ui, p, "SSL");
    ui.horizontal(|ui| {
                                for m in SslMode::ALL {
                                    ui.selectable_value(&mut e.draft.ssl, m, m.label())
                                        .on_hover_text(match m {
                                            SslMode::Disable => "plain TCP",
                                            SslMode::Prefer => "TLS when the server offers it, certificate not checked",
                                            SslMode::Require => "TLS or fail, certificate not checked (libpq semantics)",
                                            SslMode::VerifyFull => "TLS, certificate chain and host name checked against the system trust store",
                                        });
                                }
                            });
    ui.end_row();
}

/// File path, Choose… / Create new… / In-memory (file engines), and the
/// data files of an "Open data file" source.
fn file_rows(ui: &mut egui::Ui, e: &mut SourceEditor, p: &Palette, errs: &[FieldError]) {
    label(ui, p, "File");
    cell(ui, |ui| {
        let hint = if e.draft.kind == wsp::Kind::Duckdb {
            "~/data/shop.duckdb  or  :memory:"
        } else {
            "~/data/shop.sqlite  or  :memory:"
        };
        let r = field(
            ui,
            p,
            &mut e.inline,
            errs,
            Field::Path,
            egui::TextEdit::singleline(&mut e.draft.path)
                .hint_text(w::hint(hint))
                .desired_width(300.0),
        );
        if r.changed() {
            // A typed path is an existing file again.
            e.path_new = false;
        }
        errors_under(ui, p, &e.inline, errs, &[Field::Path]);
    });
    ui.end_row();
    if !e.draft.data_files.is_empty() {
        label(ui, p, "Data files");
        cell(ui, |ui| {
            for f in &e.draft.data_files {
                ui.label(
                    RichText::new(dbreak_core::text::clip(f, 60))
                        .size(FS_SMALL)
                        .color(p.text_dim),
                )
                .on_hover_text(f);
            }
            errors_under(ui, p, &e.inline, errs, &[Field::DataFiles]);
        });
        ui.end_row();
    }
    ui.label("");
    ui.horizontal(|ui| {
        if ui
            .button(format!("{}  Choose…", icon::FOLDER_OPEN))
            .on_hover_text("pick an existing database file")
            .clicked()
            && let Some(f) = match e.draft.kind {
                wsp::Kind::Duckdb => {
                    rfd::FileDialog::new().add_filter("DuckDB", &["duckdb", "ddb", "db"])
                }
                _ => {
                    rfd::FileDialog::new().add_filter("SQLite", &["sqlite", "sqlite3", "db", "db3"])
                }
            }
            .add_filter("All files", &["*"])
            .pick_file()
        {
            e.draft.path = f.to_string_lossy().into_owned();
            e.path_new = false;
            if e.draft.name.trim().is_empty() {
                e.draft.name = wsp::file_label(&e.draft.path);
            }
        }
        if ui
            .button(format!("{}  Create new…", icon::FILE_PLUS))
            .on_hover_text("create an empty database file")
            .clicked()
            && let Some(f) = rfd::FileDialog::new()
                .set_file_name(if e.draft.kind == wsp::Kind::Duckdb {
                    "new.duckdb"
                } else {
                    "new.sqlite"
                })
                .save_file()
        {
            let path = f.to_string_lossy().into_owned();
            e.note = Some(if e.draft.kind == wsp::Kind::Duckdb {
                // DuckDB creates the file when it first opens it.
                (true, format!("{path} is created on Connect"))
            } else {
                match db::sqlite::create_file(&path) {
                    Ok(()) => (true, format!("created {path}")),
                    Err(err) => (false, err.to_string()),
                }
            });
            e.draft.path = path;
            e.path_new = true;
            if e.draft.name.trim().is_empty() {
                e.draft.name = wsp::file_label(&e.draft.path);
            }
        }
        if ui
            .selectable_label(e.draft.path == ":memory:", "In-memory")
            .on_hover_text("a database that lives while the app runs (shared by its consoles)")
            .clicked()
        {
            e.draft.path = ":memory:".into();
        }
    });
    ui.end_row();
}

/// Pre-connect command and the X9 access mode with its confirmations.
fn access_rows(ui: &mut egui::Ui, e: &mut SourceEditor, p: &Palette) {
    label(ui, p, "Pre-connect");
    ui.add(
        egui::TextEdit::singleline(&mut e.draft.pre_connect)
            .hint_text(w::hint("cloud-sql-proxy my-project:region:db --port 5433"))
            .desired_width(300.0),
    )
    .on_hover_text(
        "a command \"Open terminal here\" starts first, in the background (a proxy or ssh -L)",
    );
    ui.end_row();
    label(ui, p, "Access");
    cell(ui, |ui| {
        // X9: read-only / read-write / full (docs/SAFETY.md).
        let mut mode = e.draft.access();
        let opts: Vec<(wsp::AccessMode, &str, bool, &str)> = wsp::AccessMode::ALL
            .iter()
            .map(|m| (*m, m.label(), true, m.help()))
            .collect();
        if w::segmented(ui, &mut mode, &opts) {
            e.draft.set_access(mode);
        }
        ui.label(RichText::new(mode.help()).size(FS_SMALL).color(
            if mode == wsp::AccessMode::ReadOnly {
                p.danger
            } else {
                p.text_dim
            },
        ));
        ui.horizontal(|ui| {
                                if e.draft.group != Group::Prod {
                                    let mut ask = !e.draft.no_confirm;
                                    if ui
                                        .checkbox(&mut ask, "confirm risky writes")
                                        .on_hover_text(
                                            "the dialog before deletes, multi-row updates, Truncate / Drop, \
                                             Commit and linter warnings (UPDATE / DELETE without WHERE always asks)",
                                        )
                                        .changed()
                                    {
                                        e.draft.no_confirm = !ask;
                                    }
                                }
                                if mode == wsp::AccessMode::Full && e.draft.group != Group::Prod {
                                    ui.checkbox(
                                        &mut e.draft.skip_commit_preview,
                                        "commit grid edits without the preview",
                                    )
                                    .on_hover_text(
                                        "full access only: Submit sends staged edits without listing \
                                         the statements first (never for prod)",
                                    );
                                }
                            });
    });
    ui.end_row();
}

/// X9 (4): what the AI assistant / MCP clients see.
fn privacy_rows(ui: &mut egui::Ui, e: &mut SourceEditor, p: &Palette) {
    label(ui, p, "AI privacy");
    cell(ui, |ui| {
        let mut pv = e.draft.ai_privacy();
        let opts: Vec<(wsp::AiPrivacy, &str, bool, &str)> = wsp::AiPrivacy::ALL
            .iter()
            .map(|m| (*m, m.label(), true, m.help()))
            .collect();
        if w::segmented(ui, &mut pv, &opts) {
            e.draft.ai.privacy = Some(pv);
        }
        let default = wsp::AiPrivacy::default_for(e.draft.group);
        ui.label(
            RichText::new(format!(
                "{}{}",
                pv.help(),
                if e.draft.ai.privacy.is_none() {
                    format!(" (default for {})", e.draft.group.label().to_lowercase())
                } else if pv == default {
                    String::new()
                } else {
                    format!(" (default: {})", default.label())
                }
            ))
            .size(FS_SMALL)
            .color(if pv == wsp::AiPrivacy::Nothing {
                p.danger
            } else {
                p.text_dim
            }),
        );
    });
    ui.end_row();
}

/// X17 (P2): what MCP clients and the Assistant's agent see of the source
/// and the most they may do (only ever proposals; the access mode caps it).
fn agent_rows(ui: &mut egui::Ui, e: &mut SourceEditor, p: &Palette) {
    let group = e.draft.group;
    let note = |set: bool, default: &str| {
        if set {
            format!(" (default for {}: {default})", group.label().to_lowercase())
        } else {
            format!(" (default for {})", group.label().to_lowercase())
        }
    };
    label(ui, p, "Agents see");
    cell(ui, |ui| {
        let mut see = e.draft.agent_see();
        let opts: Vec<(wsp::AgentSee, &str, bool, &str)> = wsp::AgentSee::ALL
            .iter()
            .map(|m| (*m, m.label(), true, m.help()))
            .collect();
        let default = wsp::AgentSee::default_for(group);
        // The group default is stored as "missing", so a later group change
        // moves it along.
        if w::segmented(ui, &mut see, &opts) {
            e.draft.ai.see = (see != default).then_some(see);
        }
        let tail = if e.draft.ai.see.is_some() && see == default {
            String::new()
        } else {
            note(e.draft.ai.see.is_some(), default.label())
        };
        ui.label(
            RichText::new(format!("{}{tail}", see.help()))
                .size(FS_SMALL)
                .color(p.text_dim),
        );
    });
    ui.end_row();
    label(ui, p, "Agents may");
    cell(ui, |ui| {
        let mut act = e.draft.agent_act_setting();
        let opts: Vec<(wsp::AgentAct, &str, bool, &str)> = wsp::AgentAct::ALL
            .iter()
            .map(|m| (*m, m.label(), true, m.help()))
            .collect();
        let default = wsp::AgentAct::default_for(group);
        if w::segmented(ui, &mut act, &opts) {
            e.draft.ai.act = (act != default).then_some(act);
        }
        let tail = if e.draft.ai.act.is_some() && act == default {
            String::new()
        } else {
            note(e.draft.ai.act.is_some(), default.label())
        };
        let capped = e.draft.agent_act();
        let (text, color) = if capped < act {
            (
                format!(
                    "the {} access mode limits agents to: {}",
                    e.draft.access().label(),
                    capped.label()
                ),
                p.text_dim,
            )
        } else if act > default {
            (
                format!("{}{tail} · more than the group default", act.help()),
                p.yolk,
            )
        } else {
            (format!("{}{tail}", act.help()), p.text_dim)
        };
        ui.label(RichText::new(text).size(FS_SMALL).color(color));
    });
    ui.end_row();
}

/// Save & connect / Save / Cancel, Test connection.
fn footer(ui: &mut egui::Ui, e: &SourceEditor, out: &mut EditorOut) {
    crate::ui::dialog::footer(ui, |ui| {
        let testing = matches!(e.test, TestState::Running(_));
        let typing_lines = ui
            .ctx()
            .data(|d| d.get_temp::<egui::Id>(multiline_id()))
            .is_some_and(|id| ui.ctx().memory(|m| m.has_focus(id)));
        if crate::ui::dialog::primary(ui, "Save & connect", true, false).clicked()
            || (!typing_lines && crate::ui::dialog::confirm_key(ui, false))
        {
            out.do_save = true;
            out.do_connect = true;
        }
        if crate::ui::dialog::secondary(ui, "Save").clicked() {
            out.do_save = true;
        }
        if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
            out.open = false;
        }
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            if ui
                .add_enabled(
                    !testing,
                    egui::Button::new(format!("{}  Test connection", icon::PLUGS_CONNECTED)),
                )
                .clicked()
            {
                out.do_test = true;
            }
        });
    });
}
