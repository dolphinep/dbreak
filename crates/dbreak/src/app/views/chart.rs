//! W4b: a result as a chart (bar / line / scatter, X and Y columns,
//! aggregation, legend, PNG export), and "Ask about this result" — the
//! Assistant reads the columns, types, the console SQL and (when the
//! privacy toggle allows) sample rows, and may propose a chart.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

use egui_plot::{Bar, BarChart, Legend, Line, Plot, Points};

use super::*;
use crate::chartspec::{self as cs, Agg, ChartKind, ChartSpec};

/// Sample rows "Ask about this result" sends when sharing is on.
pub(super) const ASK_SAMPLE_ROWS: usize = 20;

/// The chart view of one result tab.
#[derive(Default)]
pub(super) struct ChartView {
    pub kind: ChartKind,
    pub x: usize,
    pub ys: Vec<usize>,
    pub agg: Agg,
    /// Export PNG clicked (the app picks the file and grabs the pixels).
    pub want_export: bool,
    /// Where the plot was drawn last frame (the export crops to it).
    pub plot_rect: Option<egui::Rect>,
    pub export_rx: Option<Receiver<Result<PathBuf, String>>>,
    pub note: Option<String>,
}

impl ChartView {
    /// A first guess from the loaded page.
    pub fn guess(page: &Page) -> Self {
        let cols: Vec<String> = page.columns.iter().map(|c| c.name.clone()).collect();
        let (x, ys, kind) = cs::default_pick(&cols, &page.rows);
        Self {
            kind,
            x,
            ys,
            ..Default::default()
        }
    }

    /// The view of an Assistant spec; None when its X column is not here.
    pub fn from_spec(spec: &ChartSpec, page: &Page) -> Option<Self> {
        let cols: Vec<String> = page.columns.iter().map(|c| c.name.clone()).collect();
        let (x, ys) = cs::resolve(spec, &cols)?;
        Some(Self {
            kind: spec.kind,
            x,
            ys,
            agg: spec.agg,
            ..Default::default()
        })
    }
}

fn palette_color(p: &Palette, i: usize) -> Color32 {
    // Series colours from the theme (X2: chart_1..6).
    let base = [
        p.chart_1, p.chart_2, p.chart_3, p.chart_4, p.chart_5, p.chart_6,
    ];
    base[i % base.len()]
}

/// Controls + plot for result `t` (its chart view must be set).
pub(super) fn chart_view(ui: &mut egui::Ui, t: &mut ResultTab) {
    let p = pal(ui);
    let (Some(page), Some(cv)) = (t.page.as_ref(), t.chart.as_mut()) else {
        return;
    };
    if let Some(rx) = &cv.export_rx
        && let Ok(r) = rx.try_recv()
    {
        cv.note = Some(match r {
            Ok(path) => format!("saved {}", path.display()),
            Err(e) => format!("export failed: {e}"),
        });
        cv.export_rx = None;
    }
    let cols: Vec<String> = page.columns.iter().map(|c| c.name.clone()).collect();
    if cols.is_empty() {
        ui.label(RichText::new("no columns").color(p.text_faint));
        return;
    }
    cv.x = cv.x.min(cols.len() - 1);
    cv.ys.retain(|&y| y < cols.len());

    // Controls.
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for k in ChartKind::ALL {
            if ui
                .add(egui::Button::selectable(cv.kind == k, k.label()))
                .clicked()
            {
                cv.kind = k;
            }
        }
        w::vsep(ui);
        ui.label(RichText::new("X").color(p.text_dim));
        egui::ComboBox::from_id_salt(("chart_x", t.uid))
            .selected_text(&cols[cv.x])
            .show_ui(ui, |ui| {
                t.egui.combo_popup(ui);
                for (i, c) in cols.iter().enumerate() {
                    ui.selectable_value(&mut cv.x, i, c);
                }
            });
        ui.label(RichText::new("Y").color(p.text_dim));
        let y_text = if cv.ys.is_empty() {
            "(none)".to_owned()
        } else {
            cv.ys
                .iter()
                .map(|&y| cols[y].as_str())
                .collect::<Vec<_>>()
                .join(", ")
        };
        ui.menu_button(format!("{y_text}  {}", icon::CARET_DOWN), |ui| {
            for (i, c) in cols.iter().enumerate() {
                if i == cv.x {
                    continue;
                }
                let mut on = cv.ys.contains(&i);
                if ui.checkbox(&mut on, c).changed() {
                    if on {
                        cv.ys.push(i);
                        cv.ys.sort_unstable();
                    } else {
                        cv.ys.retain(|&y| y != i);
                    }
                }
            }
        });
        ui.label(RichText::new("aggregate").color(p.text_dim));
        egui::ComboBox::from_id_salt(("chart_agg", t.uid))
            .selected_text(cv.agg.label())
            .show_ui(ui, |ui| {
                t.egui.combo_popup(ui);
                for a in Agg::ALL {
                    ui.selectable_value(&mut cv.agg, a, a.label());
                }
            });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add_enabled(
                    cv.export_rx.is_none(),
                    egui::Button::new(format!("{}  PNG", icon::FILE_PNG)),
                )
                .on_hover_text("export the chart as a PNG")
                .clicked()
            {
                cv.want_export = true;
            }
        });
    });
    let ys: Vec<usize> = cv.ys.iter().copied().filter(|&y| y != cv.x).collect();
    let data = cs::build(&cols, &page.rows, cv.x, &ys, cv.agg, cv.kind);
    let mut foot = vec![format!(
        "this page · {} row{}",
        with_commas(data.rows),
        if data.rows == 1 { "" } else { "s" }
    )];
    if data.skipped > 0 {
        foot.push(format!(
            "{} left out (NULL / not a number / over the limit)",
            with_commas(data.skipped)
        ));
    }
    if let Some(n) = &cv.note {
        foot.push(n.clone());
    }
    ui.label(
        RichText::new(foot.join(" · "))
            .size(FS_SMALL)
            .color(p.text_faint),
    );
    if data.series.is_empty() {
        ui.add_space(S3);
        ui.label(RichText::new("pick a Y column (or aggregate = count)").color(p.text_faint));
        return;
    }

    let labels = data.labels.clone();
    let n_series = data.series.len();
    let mut plot = Plot::new(("result_chart", t.uid))
        .legend(Legend::default())
        .allow_scroll(false)
        .y_axis_min_width(40.0)
        .height(ui.available_height().max(120.0));
    if let Some(l) = labels.clone() {
        plot = plot.x_axis_formatter(move |mark, _| {
            let i = mark.value.round();
            if (mark.value - i).abs() > 1e-6 || i < 0.0 {
                return String::new();
            }
            l.get(i as usize).cloned().unwrap_or_default()
        });
    }
    let kind = cv.kind;
    let colors: Vec<Color32> = (0..n_series).map(|i| palette_color(p, i)).collect();
    let res = plot.show(ui, move |pui| {
        for (si, s) in data.series.into_iter().enumerate() {
            let color = colors[si];
            match kind {
                ChartKind::Bar => {
                    // Grouped bars: series side by side around each slot.
                    let w = 0.8 / n_series as f64;
                    let off = -0.4 + w * (si as f64 + 0.5);
                    let bars = s
                        .points
                        .iter()
                        .map(|pt| {
                            Bar::new(pt[0] + if labels.is_some() { off } else { 0.0 }, pt[1])
                                .width(w * 0.92)
                        })
                        .collect();
                    pui.bar_chart(BarChart::new(s.name, bars).color(color));
                }
                ChartKind::Line => {
                    pui.line(Line::new(s.name, s.points).color(color).width(2.0));
                }
                ChartKind::Scatter => {
                    pui.points(
                        Points::new(s.name, s.points)
                            .color(color)
                            .radius(3.5)
                            .filled(true),
                    );
                }
            }
        }
    });
    cv.plot_rect = Some(res.response.rect);
}

impl DBreakApp {
    /// Export PNG asked for on result `tab`'s chart: pick a file, grab the
    /// next frame's pixels, crop to the plot.
    pub(super) fn chart_export(&mut self, tab: usize) {
        let ci = self.active;
        let Some(t) = self.consoles[ci].tabs.get_mut(tab) else {
            return;
        };
        let Some(cv) = t.chart.as_mut().filter(|c| c.want_export) else {
            return;
        };
        cv.want_export = false;
        let Some(rect) = cv.plot_rect else {
            return;
        };
        let name = format!("{}-chart", t.title);
        // Screenshot runs grab the window themselves; never both.
        if self.screenshot_path.is_some() {
            return;
        }
        let Some(path) = self.pick_save_path(&name, "png") else {
            return;
        };
        let (tx, rx) = channel();
        if let Some(cv) = self.consoles[ci].tabs[tab].chart.as_mut() {
            cv.export_rx = Some(rx);
            cv.note = None;
        }
        let ppp = self.ctx.pixels_per_point();
        let ctx = self.ctx.clone();
        self.ctx.request_screenshot(move |image| {
            let img = image.region(&rect, Some(ppp));
            let [w, h] = img.resolution();
            let r = image::save_buffer(
                &path,
                img.as_raw(),
                w as u32,
                h as u32,
                image::ColorType::Rgba8,
            )
            .map(|()| path.clone())
            .map_err(|e| e.to_string());
            // The chart may be closed meanwhile (receiver gone): nothing to tell.
            let _ = tx.send(r);
            ctx.request_repaint();
        });
    }

    /// "Ask about this result": columns + types, the statement, and sample
    /// rows only when Settings → Assistant allows sharing them.
    pub(super) fn ask_about_result(&mut self, tab: usize) {
        if let Some(why) = self.ai_off_here() {
            self.notify(ToastKind::Info, why);
            return;
        }
        let c = &self.consoles[self.active];
        let Some(t) = c.tabs.get(tab) else {
            return;
        };
        // Review M7: the result's own source decides.
        let privacy = self.tab_privacy(t);
        if privacy == wsp::AiPrivacy::Nothing {
            self.notify(
                ToastKind::Info,
                "AI privacy of this result's data source is \"nothing\": nothing is sent",
            );
            return;
        }
        let Some(page) = &t.page else {
            self.notify(ToastKind::Info, "no rows to ask about yet");
            return;
        };
        let mut prompt = String::from(
            "Analyse this result: what stands out, anything that looks wrong, and one chart that would show it best. \
             If a chart fits, add a fenced json block like {\"chart\":\"bar\",\"x\":\"<column>\",\"y\":[\"<column>\"],\"agg\":\"none|sum|count|avg\"}.\n\n",
        );
        let cols: Vec<(&str, &str)> = page
            .columns
            .iter()
            .map(|c| (c.name.as_str(), c.type_name.as_str()))
            .collect();
        prompt.push_str(&columns_for_ai(
            privacy,
            &t.sql,
            page.rows.len(),
            page.precise,
            &cols,
        ));
        if !t.sql.trim().is_empty() {
            prompt.push_str(&format!("\nStatement:\n```sql\n{}\n```\n", t.sql.trim()));
        }
        // X9 (4): the source's AI privacy wins over the sample toggle.
        let shared = self.ai.share_sample_rows && privacy.rows();
        if shared {
            prompt.push_str(&format!(
                "\nFirst {} rows (tab separated, NULL as \\N):\n",
                page.rows.len().min(ASK_SAMPLE_ROWS)
            ));
            let head: Vec<&str> = page.columns.iter().map(|c| c.name.as_str()).collect();
            prompt.push_str(&head.join("\t"));
            prompt.push('\n');
            for r in page.rows.iter().take(ASK_SAMPLE_ROWS) {
                let line: Vec<String> = r
                    .cells()
                    .map(|v| match v {
                        Some(s) => dbreak_core::text::clip_chars(&s, 80).replace(['\t', '\n'], " "),
                        None => "\\N".to_owned(),
                    })
                    .collect();
                prompt.push_str(&line.join("\t"));
                prompt.push('\n');
            }
        } else {
            prompt.push_str("\n(Sample rows are not shared: privacy setting. Reason from the columns and the statement.)\n");
        }
        let uid = t.uid;
        let shown = format!(
            "Ask about this result: {} ({} columns{})",
            t.title,
            page.columns.len(),
            if shared {
                format!(", {} sample rows", page.rows.len().min(ASK_SAMPLE_ROWS))
            } else {
                ", no rows shared".to_owned()
            }
        );
        self.ai_send_about(prompt, shown, uid);
    }

    /// "Apply chart" on an Assistant reply: open the chart view on the
    /// result the question was about (else the one in front).
    pub(super) fn apply_chart(&mut self, spec: &ChartSpec, about: Option<u64>) {
        let ci = self.active;
        let c = &self.consoles[ci];
        let ti = about
            .and_then(|u| c.tabs.iter().position(|t| t.uid == u))
            .or_else(|| c.tabs.get(c.active_tab).map(|_| c.active_tab));
        let Some(ti) = ti else {
            self.notify(ToastKind::Info, "no result to chart");
            return;
        };
        let t = &mut self.consoles[ci].tabs[ti];
        let Some(page) = &t.page else {
            return;
        };
        match ChartView::from_spec(spec, page) {
            Some(cv) => {
                t.chart = Some(cv);
                t.record_view = false;
                let uid = t.uid;
                self.focus_result = Some(uid);
                if t.in_editor_area() {
                    self.focus_table = Some(uid);
                } else {
                    self.consoles[ci].results_uid = Some(uid);
                }
            }
            None => self.notify(
                ToastKind::Error,
                format!("this result has no column `{}`", spec.x),
            ),
        }
    }

    // ------------------------------------------------------------ demos

    #[cfg(feature = "demo")]
    /// `chart`: a grouped console result as bars. `ask-result`: "Ask about
    /// this result" with the offline provider, its chart applied.
    pub(super) fn chart_demo(&mut self, mode: &str) {
        const Q: &str = "select kind, count(*) as dishes, count(*) filter (where active) as active\nfrom cafe.specials\ngroup by kind\norder by dishes desc, kind";
        let ready_conn = !self.tables().is_empty() && self.consoles[self.active].connected;
        match self.demo_state {
            DemoStep::Start if ready_conn => {
                self.consoles[self.active].editor = format!("{Q};\n");
                self.execute_at_caret();
                // chart: give the Results pane most of the height;
                // ask-result: keep room for the Assistant's reply above.
                self.tool_top_fraction = Some(if mode == "chart" { 0.26 } else { 0.6 });
                self.demo_state = DemoStep::Step(1);
            }
            DemoStep::Step(1) => {
                let Some(i) = self.consoles[self.active].tabs.iter().position(|t| {
                    t.sql.trim_end_matches(';') == Q && t.page.is_some() && !t.running
                }) else {
                    self.ctx.request_repaint();
                    return;
                };
                if mode == "chart" {
                    let t = &mut self.consoles[self.active].tabs[i];
                    let page = t.page.as_ref().expect("checked");
                    let mut cv = ChartView::guess(page);
                    let cols: Vec<String> = page.columns.iter().map(|c| c.name.clone()).collect();
                    cv.ys = ["dishes", "active"]
                        .iter()
                        .filter_map(|n| cols.iter().position(|c| c == n))
                        .collect();
                    cv.kind = ChartKind::Bar;
                    t.chart = Some(cv);
                    self.demo_t0 = self.ctx.input(|i| i.time);
                    self.demo_state = DemoStep::Step(4);
                } else {
                    // Sharing sample rows is a per-run choice here (demo runs
                    // never save settings).
                    self.ai.share_sample_rows = true;
                    self.ask_about_result(i);
                    self.demo_state = DemoStep::Step(2);
                }
            }
            DemoStep::Step(2) => {
                let done = self.assistant.job.is_none()
                    && self
                        .assistant
                        .messages
                        .last()
                        .is_some_and(|m| m.chart.is_some());
                if done {
                    let (spec, about) = {
                        let m = self.assistant.messages.last().expect("checked");
                        (m.chart.clone().expect("checked"), m.about)
                    };
                    self.apply_chart(&spec, about);
                    self.demo_t0 = self.ctx.input(|i| i.time);
                    self.demo_state = DemoStep::Step(4);
                }
            }
            DemoStep::Step(4) if self.ctx.input(|i| i.time) - self.demo_t0 > 0.5 => {
                self.demo_state = DemoStep::Ready
            }
            _ => {}
        }
        self.ctx.request_repaint();
    }
}

/// The "Columns" part of an Ask-about-this-result prompt. Review #46: under
/// `schema_only` no row count (a yes / no oracle) and, for a PIVOT, no
/// column names (they are row values), as MCP's `privacy_filter` does.
pub(super) fn columns_for_ai(
    privacy: wsp::AiPrivacy,
    sql_text: &str,
    rows: usize,
    precise: bool,
    cols: &[(&str, &str)],
) -> String {
    if !privacy.rows() {
        // Whatever the engine: too many names withheld is fine.
        let pivot = crate::format::Flavor::ALL.iter().any(|f| {
            sql::words(*f, sql_text)
                .iter()
                .any(|w| w == "pivot" || w == "pivot_wider")
        });
        if pivot {
            return format!(
                "Columns: {} (names withheld: AI privacy schema_only)\n",
                cols.len()
            );
        }
        let mut out = String::from("Columns:\n");
        for (name, ty) in cols {
            out.push_str(&format!("- {name} {ty}\n"));
        }
        return out;
    }
    let mut out = format!(
        "Columns ({rows} rows loaded{}):\n",
        if precise { "" } else { ", more on the server" }
    );
    for (name, ty) in cols {
        out.push_str(&format!("- {name} {ty}\n"));
    }
    out
}

#[cfg(test)]
mod ask_privacy_tests {
    use super::*;

    #[test]
    fn ask_about_result_hides_counts_and_pivot_names_under_schema_only() {
        let cols = [("alice", "int"), ("bob", "int")];
        let pivot = "select * from pay pivot (sum(amount) for who in ('alice', 'bob'))";
        let s = columns_for_ai(wsp::AiPrivacy::SchemaOnly, pivot, 1, true, &cols);
        assert!(!s.contains("alice") && s.contains('2'), "{s}");
        let s = columns_for_ai(
            wsp::AiPrivacy::SchemaOnly,
            "select alice from t where x = 'y'",
            0,
            true,
            &cols,
        );
        assert!(s.contains("alice") && !s.contains("rows loaded"), "{s}");
        let s = columns_for_ai(wsp::AiPrivacy::SchemaAndSamples, pivot, 1, false, &cols);
        assert!(
            s.contains("1 rows loaded, more on the server") && s.contains("alice"),
            "{s}"
        );
    }
}
