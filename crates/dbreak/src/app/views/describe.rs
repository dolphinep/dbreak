//! X9 (4): "Describe for AI…" on an explorer table: edit the table's and
//! its columns' descriptions in the workspace's `semantics.toml` (plus the
//! workspace glossary). They override the database's comments in what the
//! assistant is told; the database itself is never changed.

use std::collections::BTreeMap;

use egui::RichText;

use super::*;
use crate::semantics::{SemanticsFile, TableSemantics};

pub(super) struct DescribeWin {
    pub key: String,
    pub table_comment: Option<String>,
    pub description: String,
    /// (column, type, DB comment, description)
    pub columns: Vec<(String, String, Option<String>, String)>,
    /// `term = meaning` lines.
    pub glossary: String,
}

fn glossary_text(f: &SemanticsFile) -> String {
    f.glossary
        .iter()
        .map(|(k, v)| format!("{k} = {v}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse_glossary(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .filter(|(k, v)| !k.is_empty() && !v.is_empty())
        .collect()
}

impl DBreakApp {
    /// The workspace's descriptions in the context builder's shape.
    pub(super) fn ai_descriptions(&self) -> crate::ai::context::Descriptions {
        let file = crate::ai::context::Descriptions {
            tables: self
                .semantics
                .table
                .iter()
                .map(|(k, t)| {
                    (
                        k.clone(),
                        crate::ai::context::TableDesc {
                            description: t.description.clone(),
                            columns: t.columns.clone(),
                        },
                    )
                })
                .collect(),
            glossary: self
                .semantics
                .glossary
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        };
        crate::ai::context::merge(self.tables(), &file)
    }

    pub(super) fn open_describe(&mut self, si: usize, schema: &str, name: &str) {
        let Some(t) = self.sources[si]
            .tables
            .iter()
            .find(|t| t.schema == schema && t.name == name)
        else {
            return;
        };
        let key = format!("{schema}.{name}");
        let file = self.semantics.table.get(&key).cloned().unwrap_or_default();
        self.dialogs.describe_win = Some(DescribeWin {
            table_comment: t.comment.clone().filter(|c| !c.trim().is_empty()),
            description: file.description.clone().unwrap_or_default(),
            columns: t
                .columns
                .iter()
                .map(|c| {
                    (
                        c.name.clone(),
                        c.data_type.clone(),
                        c.comment.clone().filter(|c| !c.trim().is_empty()),
                        file.columns.get(&c.name).cloned().unwrap_or_default(),
                    )
                })
                .collect(),
            glossary: glossary_text(&self.semantics),
            key,
        });
    }

    pub(super) fn describe_window(&mut self, ctx: &egui::Context) {
        let Some(w) = self.dialogs.describe_win.as_mut() else {
            return;
        };
        let p = crate::ui::tokens::pal_ctx(ctx);
        let mut save = false;
        let mut close = false;
        let saved_where = if self.ws_dir.is_some() {
            "semantics.toml in this workspace"
        } else {
            "memory only (demo run)"
        };
        let shown = crate::ui::dialog::modal(
            ctx,
            "describe_for_ai",
            icon::SPARKLE,
            &format!("Describe for AI: {}", w.key),
            crate::ui::dialog::W_L,
            false,
            |ui| {
                ui.label(
                    RichText::new(format!(
                        "Sent to the assistant with the schema (after the keys, cut to fit the budget). Saved in {saved_where}; overrides database comments; the database is not changed."
                    ))
                    .size(FS_SMALL)
                    .color(p.text_faint),
                );
                ui.add_space(S2);
                ui.label(RichText::new("Table").strong());
                let first = ui.add(
                    egui::TextEdit::multiline(&mut w.description)
                        .hint_text(w::hint(
                            w.table_comment
                                .as_deref()
                                .unwrap_or("what one row is, how it is used"),
                        ))
                        .desired_rows(2)
                        .desired_width(f32::INFINITY),
                );
                crate::ui::dialog::autofocus(ui, &first);
                ui.add_space(S2);
                ui.label(RichText::new("Columns").strong());
                egui::ScrollArea::vertical()
                    .id_salt("describe_cols")
                    .max_height(280.0)
                    .show(ui, |ui| {
                        egui::Grid::new("describe_grid")
                            .num_columns(2)
                            .spacing([S3, 4.0])
                            .show(ui, |ui| {
                                for (name, ty, comment, desc) in &mut w.columns {
                                    ui.label(RichText::new(name.as_str()).monospace())
                                        .on_hover_text(ty.as_str());
                                    ui.add(
                                        egui::TextEdit::singleline(desc)
                                            .hint_text(w::hint(comment.as_deref().map_or_else(
                                                || ty.clone(),
                                                |c| format!("DB comment: {c}"),
                                            )))
                                            .desired_width(460.0),
                                    );
                                    ui.end_row();
                                }
                            });
                    });
                ui.add_space(S2);
                ui.label(
                    RichText::new("Workspace glossary (term = meaning, one per line)").strong(),
                );
                ui.add(
                    egui::TextEdit::multiline(&mut w.glossary)
                        .hint_text(w::hint("AOV = average order value: revenue / paid orders"))
                        .font(TextStyle::Monospace)
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                );
                crate::ui::dialog::footer(ui, |ui| {
                    // The glossary is multi-line: ⌘↵ saves, ↵ is a new line.
                    if crate::ui::dialog::primary(ui, "Save", true, false)
                        .on_hover_text("⌘↵")
                        .clicked()
                        || crate::ui::dialog::command_enter(ui)
                    {
                        save = true;
                    }
                    if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
                        close = true;
                    }
                });
            },
        );
        if shown.cancel {
            close = true;
        }
        if save {
            let Some(w) = self.dialogs.describe_win.take() else {
                return;
            };
            if let Some(e) = &self.semantics_error {
                self.notify(
                    ToastKind::Error,
                    format!("not saved: fix the file first ({e})"),
                );
                return;
            }
            self.semantics.set_table(
                &w.key,
                TableSemantics {
                    description: Some(w.description),
                    columns: w.columns.into_iter().map(|(n, _, _, d)| (n, d)).collect(),
                },
            );
            self.semantics.glossary = parse_glossary(&w.glossary);
            match &self.ws_dir {
                Some(dir) => match self.semantics.save(dir) {
                    Ok(()) => self.log(
                        format!("descriptions of {} saved to semantics.toml", w.key),
                        false,
                    ),
                    Err(e) => self.log(format!("semantics.toml: {e}"), true),
                },
                None => self.log(
                    format!("descriptions of {} kept in memory (demo)", w.key),
                    false,
                ),
            }
        } else if close {
            self.dialogs.describe_win = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glossary_lines() {
        let g =
            parse_glossary("AOV = average order value\n\nbad line\n = x\nSKU= stock keeping unit ");
        assert_eq!(g.len(), 2);
        assert_eq!(g["SKU"], "stock keeping unit");
        let f = SemanticsFile {
            glossary: g,
            ..Default::default()
        };
        assert_eq!(parse_glossary(&glossary_text(&f)), f.glossary);
    }
}
