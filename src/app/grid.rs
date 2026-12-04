//! Result grid, execution-plan tree and column statistics.

use super::*;
use crate::ui::tokens::semibold;

#[derive(Default)]
pub(super) struct GridAction {
    pub(super) sort: Option<usize>,
}

/// Key role of a result column, for the header icon.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum KeyMark {
    None,
    Pk,
    Fk,
    PkFk,
}

/// Columns that are part of a foreign key, read from the constraint
/// definitions (`FOREIGN KEY (a, b) REFERENCES …`).
pub(super) fn fk_columns(t: &TableInfo) -> Vec<String> {
    t.constraints
        .iter()
        .filter(|k| k.kind == "f")
        .filter_map(|k| {
            let rest = k.definition.strip_prefix("FOREIGN KEY")?.trim_start();
            let inner = rest.strip_prefix('(')?.split(')').next()?;
            Some(
                inner
                    .split(',')
                    .map(|c| c.trim().trim_matches('"').to_owned()),
            )
        })
        .flatten()
        .collect()
}

/// Draw a parsed execution plan as an indented tree with cost / rows bars.
pub(super) fn plan_view(ui: &mut egui::Ui, t: &ResultTab, compact: bool) {
    let Some(p) = &t.plan else {
        return;
    };
    let c = pal(ui);
    let total = p.root.total_cost.max(1e-9);
    let analyzed = p.root.actual_rows.is_some();
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("{}  Execution plan", icon::TREE_STRUCTURE))
                .family(semibold())
                .color(c.text),
        );
        let mut meta = format!("total cost {:.2}", p.root.total_cost);
        if let Some(ms) = p.planning_ms {
            meta.push_str(&format!(" · planning {ms:.2} ms"));
        }
        if let Some(ms) = p.execution_ms {
            meta.push_str(&format!(" · execution {ms:.2} ms"));
        }
        if !analyzed {
            meta.push_str(" · estimates only (Explain analyze for actual rows)");
        }
        ui.label(RichText::new(meta).size(FS_SMALL).color(c.text_dim));
        let json = t
            .page
            .as_ref()
            .and_then(|pg| pg.rows.first())
            .and_then(|r| r.first())
            .cloned()
            .flatten();
        if let Some(json) = json
            && w::icon_label_button(ui, true, icon::COPY, "Copy JSON", "copy the raw plan")
                .clicked()
        {
            ui.ctx().copy_text(json);
        }
    });
    let rows = p.root.flatten();
    let text_h = ui.text_style_height(&TextStyle::Monospace) + 10.0;
    let bar_w = 120.0;
    let body = |ui: &mut egui::Ui| {
        let mut table = TableBuilder::new(ui)
            .striped(true)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(TCol::remainder().at_least(260.0))
            .column(TCol::exact(bar_w + 70.0))
            .column(TCol::exact(90.0))
            .column(TCol::exact(90.0));
        if analyzed {
            table = table.column(TCol::exact(90.0));
        }
        let head = |h: &mut egui_extras::TableRow, s: &str| {
            h.col(|ui| {
                ui.label(RichText::new(s).family(semibold()).color(c.text_dim));
            });
        };
        table
            .header(text_h, |mut h| {
                head(&mut h, "node");
                head(&mut h, "cost (own)");
                head(&mut h, "est. rows");
                head(&mut h, "width");
                if analyzed {
                    head(&mut h, "actual rows");
                }
            })
            .body(|body| {
                body.rows(text_h, rows.len(), |mut row| {
                    let (depth, n) = rows[row.index()];
                    row.col(|ui| {
                        ui.horizontal(|ui| {
                            ui.add_space(depth as f32 * 18.0);
                            if depth > 0 {
                                ui.label(
                                    RichText::new(icon::ARROW_ELBOW_DOWN_RIGHT).color(c.text_faint),
                                );
                            }
                            let label = RichText::new(n.label()).monospace();
                            let label = if n.node_type.contains("Seq Scan") {
                                label.color(c.yolk_text)
                            } else {
                                label.color(c.text)
                            };
                            let mut r = ui.label(label);
                            if !n.extras.is_empty() {
                                let tip = n
                                    .extras
                                    .iter()
                                    .map(|(k, v)| format!("{k}: {v}"))
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                r = r.on_hover_text(tip);
                            }
                            if !compact && let Some((k, v)) = n.extras.first() {
                                ui.label(
                                    RichText::new(format!("{k}: {v}"))
                                        .size(FS_SMALL)
                                        .color(c.text_faint),
                                );
                            }
                            let _ = r;
                        });
                    });
                    row.col(|ui| {
                        let own = n.own_cost();
                        let frac = (own / total) as f32;
                        ui.horizontal(|ui| {
                            let (rect, _) =
                                ui.allocate_exact_size(egui::vec2(bar_w, 8.0), Sense::hover());
                            ui.painter().rect_filled(rect, 4.0, c.surface2);
                            let fill = egui::Rect::from_min_size(
                                rect.min,
                                egui::vec2(bar_w * frac.clamp(0.0, 1.0), rect.height()),
                            );
                            let col = if frac > 0.5 {
                                c.danger
                            } else if frac > 0.2 {
                                c.yolk
                            } else {
                                c.accent
                            };
                            ui.painter().rect_filled(fill, 4.0, col);
                            ui.monospace(format!("{own:.1}"));
                        });
                    });
                    row.col(|ui| {
                        ui.monospace(with_commas(n.plan_rows as usize));
                    });
                    row.col(|ui| {
                        ui.monospace(format!("{}", n.plan_width as usize));
                    });
                    if analyzed {
                        row.col(|ui| {
                            let a = n.actual_rows.unwrap_or(0.0) * n.loops.unwrap_or(1.0);
                            let mut txt = RichText::new(with_commas(a as usize)).monospace();
                            let est = n.plan_rows.max(1.0);
                            if a / est > 10.0 || est / a.max(1.0) > 10.0 {
                                txt = txt.color(c.danger);
                            }
                            ui.label(txt).on_hover_text(format!(
                                "{:.3} ms × {} loops",
                                n.actual_ms.unwrap_or(0.0),
                                n.loops.unwrap_or(1.0)
                            ));
                        });
                    }
                });
            });
    };
    if compact {
        egui::ScrollArea::both()
            .id_salt(("plan", t.title.clone()))
            .max_height(text_h * 9.0)
            .show(ui, body);
    } else {
        egui::ScrollArea::both().show(ui, body);
    }
}

/// Count / nulls / distinct / min / max (/ avg) of the selected column over
/// the loaded page — client-side, no query.
pub(super) fn stats_panel(ui: &mut egui::Ui, t: &ResultTab) {
    let Some(page) = &t.page else {
        return;
    };
    let p = pal(ui);
    let Some((_, col)) = t.selected else {
        ui.label(
            RichText::new(format!(
                "{}  select a cell to see its column's statistics",
                icon::CHART_BAR
            ))
            .color(p.text_faint),
        );
        return;
    };
    let Some(c) = page.columns.get(col) else {
        return;
    };
    let values: Vec<Option<&str>> = page
        .rows
        .iter()
        .map(|r| r.get(col).and_then(|v| v.as_deref()))
        .collect();
    let n = values.len();
    let nulls = values.iter().filter(|v| v.is_none()).count();
    let present: Vec<&str> = values.iter().flatten().copied().collect();
    let distinct = present.iter().collect::<BTreeSet<_>>().len();
    // R5 checked the type *name* with the value test, so numeric columns were
    // compared as text; V1 checks the Postgres type.
    let numeric = is_numeric_type(&c.type_name);
    let (min, max, avg) = if numeric {
        let nums: Vec<f64> = present
            .iter()
            .filter_map(|v| v.parse::<f64>().ok())
            .collect();
        let min = nums.iter().cloned().fold(f64::INFINITY, f64::min);
        let max = nums.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
        let avg = if nums.is_empty() {
            None
        } else {
            Some(nums.iter().sum::<f64>() / nums.len() as f64)
        };
        let fmt = |v: f64| {
            if nums.is_empty() {
                "-".to_owned()
            } else {
                trim_float(v)
            }
        };
        (fmt(min), fmt(max), avg.map(trim_float))
    } else {
        (
            present
                .iter()
                .min()
                .map(|v| (*v).to_owned())
                .unwrap_or_else(|| "-".into()),
            present
                .iter()
                .max()
                .map(|v| (*v).to_owned())
                .unwrap_or_else(|| "-".into()),
            None,
        )
    };
    egui::Frame::new()
        .fill(p.surface)
        .stroke(egui::Stroke::new(1.0, p.border))
        .inner_margin(Margin::symmetric(S2 as i8, S1 as i8))
        .corner_radius(CornerRadius::same(crate::ui::tokens::RADIUS))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(icon::CHART_BAR).color(p.accent_text));
                ui.label(RichText::new(&c.name).family(semibold()).color(p.text));
                ui.label(
                    RichText::new(&c.type_name)
                        .monospace()
                        .size(FS_SMALL)
                        .color(p.text_faint),
                );
                w::vsep(ui);
                let stat = |ui: &mut egui::Ui, k: &str, v: String| {
                    ui.label(RichText::new(k).size(FS_SMALL).color(p.text_faint));
                    ui.label(RichText::new(v).monospace().color(p.text));
                    ui.add_space(S1);
                };
                stat(ui, "rows", n.to_string());
                stat(ui, "nulls", nulls.to_string());
                stat(ui, "distinct", distinct.to_string());
                stat(ui, "min", min.chars().take(40).collect());
                stat(ui, "max", max.chars().take(40).collect());
                if let Some(a) = avg {
                    stat(ui, "avg", a);
                }
                ui.label(
                    RichText::new("this page only")
                        .size(FS_SMALL)
                        .color(p.text_faint),
                );
            });
        });
}

fn trim_float(v: f64) -> String {
    let s = format!("{v:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

enum CellAction {
    Select(usize, usize),
    Edit(usize, usize),
    Commit(usize, usize, Option<String>),
    Cancel,
    SetNull(usize, usize),
    SetDefault(usize, usize),
    RevertCell(usize, usize),
    DeleteRow(usize),
    CloneRow(usize),
    RevertRow(usize),
}

pub(super) fn grid(
    ui: &mut egui::Ui,
    t: &mut ResultTab,
    editable: bool,
    hidden: Option<usize>,
    keys: &[KeyMark],
) -> GridAction {
    let mut out = GridAction::default();
    let Some(page) = t.page.as_ref() else {
        return out;
    };
    let p = pal(ui);
    let text_height = ui.text_style_height(&TextStyle::Monospace) + 9.0;
    let header_height = text_height + 14.0;
    let n_db = page.rows.len();
    let n_rows = n_db + t.pending.inserted.len();
    let sortable = matches!(
        t.source,
        Source::Table {
            from_console: false,
            ..
        }
    );
    let order = match &t.source {
        Source::Table { order, .. } => order.clone(),
        Source::Console => None,
    };
    let numeric_col: Vec<bool> = page
        .columns
        .iter()
        .map(|c| is_numeric_type(&c.type_name))
        .collect();
    let mut actions: Vec<CellAction> = Vec::new();

    let mut table = TableBuilder::new(ui)
        .striped(true)
        .resizable(true)
        .auto_shrink([false, true])
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(TCol::exact(52.0));
    for (i, _) in page.columns.iter().enumerate() {
        if Some(i) == hidden {
            table = table.column(TCol::exact(0.0));
        } else {
            table = table.column(TCol::initial(150.0).at_least(60.0).clip(true));
        }
    }
    let editing = &mut t.editing;
    let selected = t.selected;
    let pending = &t.pending;
    table
        .header(header_height, |mut header| {
            header.col(|ui| {
                ui.label(RichText::new("#").size(FS_SMALL).color(p.text_faint));
            });
            for (i, c) in page.columns.iter().enumerate() {
                header.col(|ui| {
                    if Some(i) == hidden {
                        return;
                    }
                    let r = ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = S1;
                            match keys.get(i).copied().unwrap_or(KeyMark::None) {
                                KeyMark::Pk => {
                                    ui.label(RichText::new(icon::KEY).color(p.yolk_text))
                                        .on_hover_text("primary key");
                                }
                                KeyMark::Fk => {
                                    ui.label(RichText::new(icon::LINK).color(p.accent_text))
                                        .on_hover_text("foreign key");
                                }
                                KeyMark::PkFk => {
                                    ui.label(RichText::new(icon::KEY).color(p.yolk_text));
                                    ui.label(RichText::new(icon::LINK).color(p.accent_text))
                                        .on_hover_text("primary and foreign key");
                                }
                                KeyMark::None => {}
                            }
                            ui.label(RichText::new(&c.name).family(semibold()).color(p.text));
                            match &order {
                                Some((name, true)) if *name == c.name => {
                                    ui.label(
                                        RichText::new(icon::SORT_ASCENDING).color(p.accent_text),
                                    );
                                }
                                Some((name, false)) if *name == c.name => {
                                    ui.label(
                                        RichText::new(icon::SORT_DESCENDING).color(p.accent_text),
                                    );
                                }
                                _ => {}
                            }
                        });
                        if !c.type_name.is_empty() {
                            ui.label(
                                RichText::new(&c.type_name)
                                    .monospace()
                                    .size(FS_SMALL - 0.5)
                                    .color(p.text_faint),
                            );
                        }
                    });
                    if sortable {
                        let r = ui.interact(
                            r.response.rect,
                            ui.scope_id().with(("hdr", i)),
                            Sense::click(),
                        );
                        if r.on_hover_text("click: sort").clicked() {
                            out.sort = Some(i);
                        }
                    }
                });
            }
        })
        .body(|body| {
            body.rows(text_height, n_rows, |mut row| {
                let r = row.index();
                let is_inserted = r >= n_db;
                let is_deleted = pending.deleted.contains(&r);
                let row_selected = selected.is_some_and(|(sr, _)| sr == r);
                let row_bg = if is_deleted {
                    Some(p.row_deleted)
                } else if is_inserted {
                    Some(p.row_inserted)
                } else if row_selected {
                    Some(p.row_selected)
                } else {
                    None
                };
                row.col(|ui| {
                    if let Some(bg) = row_bg {
                        ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(S1);
                        if is_inserted {
                            ui.label(RichText::new(icon::PLUS).color(p.success));
                        } else if is_deleted {
                            ui.label(RichText::new(icon::MINUS).color(p.danger));
                        } else {
                            ui.label(
                                RichText::new((page.offset + r + 1).to_string())
                                    .monospace()
                                    .size(FS_SMALL)
                                    .color(p.text_faint),
                            );
                        }
                    });
                });
                for (c, &numeric) in numeric_col.iter().enumerate() {
                    row.col(|ui| {
                        if Some(c) == hidden {
                            return;
                        }
                        let rect = ui.max_rect();
                        let modified = pending.cells.contains_key(&(r, c));
                        if let Some(bg) = row_bg {
                            ui.painter().rect_filled(rect, 0.0, bg);
                        }
                        if modified && !is_deleted && !is_inserted {
                            ui.painter().rect_filled(rect, 0.0, p.cell_modified);
                            ui.painter().rect_stroke(
                                rect.shrink(1.0),
                                2.0,
                                egui::Stroke::new(1.0, p.yolk),
                                egui::StrokeKind::Inside,
                            );
                        }
                        if selected == Some((r, c)) {
                            ui.painter().rect_stroke(
                                rect.shrink(0.5),
                                2.0,
                                egui::Stroke::new(1.5, p.accent_text),
                                egui::StrokeKind::Inside,
                            );
                        }
                        // Inline editor for the cell being edited.
                        if let Some(e) = editing.as_mut()
                            && e.row == r
                            && e.col == c
                        {
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut e.buf)
                                    .desired_width(f32::INFINITY)
                                    .font(TextStyle::Monospace)
                                    .background_color(p.bg),
                            );
                            if e.fresh {
                                resp.request_focus();
                                e.fresh = false;
                            }
                            if ui.input(|i| i.key_pressed(Key::Escape)) {
                                actions.push(CellAction::Cancel);
                            } else if resp.lost_focus() {
                                let v = if e.buf == NULL_TEXT {
                                    None
                                } else {
                                    Some(e.buf.clone())
                                };
                                actions.push(CellAction::Commit(r, c, v));
                            }
                            return;
                        }
                        let value: Option<&str> = if is_inserted {
                            pending.inserted[r - n_db][c].as_deref()
                        } else if let Some(v) = pending.cells.get(&(r, c)) {
                            v.as_deref()
                        } else {
                            page.rows[r][c].as_deref()
                        };
                        match value {
                            Some(v) if v == DEFAULT_TEXT => {
                                ui.label(RichText::new("default").italics().color(p.accent_text))
                                    .on_hover_text("the column default is used on insert");
                            }
                            Some(v) => {
                                let one_line = v.lines().next().unwrap_or("");
                                let right = numeric
                                    || (page.columns[c].type_name.is_empty() && is_numeric(v));
                                let mut text = RichText::new(one_line).color(if is_deleted {
                                    p.text_dim
                                } else {
                                    p.text
                                });
                                if right {
                                    text = text.monospace();
                                }
                                if is_deleted {
                                    text = text.strikethrough();
                                }
                                if right {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(text).on_hover_text(v);
                                        },
                                    );
                                } else {
                                    ui.label(text).on_hover_text(v);
                                }
                            }
                            None => {
                                ui.label(RichText::new("NULL").italics().color(p.text_faint));
                            }
                        }
                        let resp =
                            ui.interact(rect, ui.scope_id().with(("cell", r, c)), Sense::click());
                        if resp.double_clicked() && editable && !is_deleted {
                            actions.push(CellAction::Edit(r, c));
                        } else if resp.clicked() || resp.secondary_clicked() {
                            actions.push(CellAction::Select(r, c));
                        }
                        if editable {
                            resp.context_menu(|ui| {
                                if ui
                                    .button(format!("{}  Edit", icon::PENCIL_SIMPLE))
                                    .clicked()
                                {
                                    actions.push(CellAction::Edit(r, c));
                                    ui.close();
                                }
                                if ui.button(format!("{}  Set NULL", icon::PROHIBIT)).clicked() {
                                    actions.push(CellAction::SetNull(r, c));
                                    ui.close();
                                }
                                if ui
                                    .button(format!("{}  Set DEFAULT", icon::ASTERISK))
                                    .clicked()
                                {
                                    actions.push(CellAction::SetDefault(r, c));
                                    ui.close();
                                }
                                if ui
                                    .button(format!(
                                        "{}  Revert cell",
                                        icon::ARROW_COUNTER_CLOCKWISE
                                    ))
                                    .clicked()
                                {
                                    actions.push(CellAction::RevertCell(r, c));
                                    ui.close();
                                }
                                ui.separator();
                                if ui.button(format!("{}  Delete row", icon::MINUS)).clicked() {
                                    actions.push(CellAction::DeleteRow(r));
                                    ui.close();
                                }
                                if ui
                                    .button(format!("{}  Clone row", icon::COPY_SIMPLE))
                                    .clicked()
                                {
                                    actions.push(CellAction::CloneRow(r));
                                    ui.close();
                                }
                                if ui
                                    .button(format!(
                                        "{}  Revert row",
                                        icon::ARROW_COUNTER_CLOCKWISE
                                    ))
                                    .clicked()
                                {
                                    actions.push(CellAction::RevertRow(r));
                                    ui.close();
                                }
                            });
                        }
                    });
                }
            });
        });

    for a in actions {
        match a {
            CellAction::Select(r, c) => t.selected = Some((r, c)),
            CellAction::Edit(r, c) => {
                let page = t.page.as_ref().expect("page");
                let buf = cell_value(t, page, r, c)
                    .map(str::to_owned)
                    .unwrap_or_else(|| NULL_TEXT.to_owned());
                t.selected = Some((r, c));
                t.editing = Some(Editing {
                    row: r,
                    col: c,
                    buf,
                    fresh: true,
                });
            }
            CellAction::Commit(r, c, v) => {
                t.editing = None;
                set_cell(t, r, c, v);
            }
            CellAction::Cancel => t.editing = None,
            CellAction::SetNull(r, c) => set_cell(t, r, c, None),
            CellAction::SetDefault(r, c) => set_cell(t, r, c, Some(DEFAULT_TEXT.to_owned())),
            CellAction::RevertCell(r, c) => {
                t.pending.cells.remove(&(r, c));
            }
            CellAction::DeleteRow(r) => delete_row(t, r),
            CellAction::CloneRow(r) => clone_row(t, r),
            CellAction::RevertRow(r) => revert_row(t, r),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::ConstraintInfo;

    fn table_with(defs: &[(&str, &str)]) -> TableInfo {
        TableInfo {
            constraints: defs
                .iter()
                .map(|(kind, def)| ConstraintInfo {
                    name: "k".into(),
                    kind: (*kind).into(),
                    definition: (*def).into(),
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn fk_columns_reads_single_and_composite_keys() {
        let t = table_with(&[
            ("f", "FOREIGN KEY (menu_id) REFERENCES menu(id)"),
            ("f", "FOREIGN KEY (a, \"B c\") REFERENCES other(x, y)"),
            ("p", "PRIMARY KEY (id)"),
        ]);
        assert_eq!(fk_columns(&t), vec!["menu_id", "a", "B c"]);
    }

    #[test]
    fn numeric_types_are_recognised_by_name() {
        assert!(is_numeric_type("int4"));
        assert!(is_numeric_type("numeric"));
        assert!(!is_numeric_type("text"));
        assert!(!is_numeric_type("timestamptz"));
    }
}
