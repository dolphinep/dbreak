//! X9 (4): "Suggest indexes" in the plan tab. The assistant answers in
//! strict JSON; the deterministic pre-check (`ai::index_advice::precheck`)
//! drops duplicates of existing indexes before anything is shown. "Add to
//! Pending DDL" queues the CREATE INDEX as a proposal: it runs only from
//! the Proposed changes window, after a click and the confirm dialog.

use egui::{Margin, RichText};

use super::*;
use crate::ai::index_advice::{self as advice, Dropped, Suggestion};
use crate::ai::{self as ai_mod, AiEvent, Role, Turn};

/// Kept suggestions and the ones the pre-check dropped, or why none.
pub(super) type Advice = Result<(Vec<Suggestion>, Vec<Dropped>), String>;

pub(super) struct IndexAdvice {
    /// The plan's result tab.
    pub tab_uid: u64,
    pub source_id: String,
    pub job: Option<ai_mod::AiJob>,
    pub reply: String,
    pub result: Option<Advice>,
    /// Queued as a proposal (per kept suggestion).
    pub added: Vec<bool>,
}

pub(super) enum AdviceAct {
    Add(usize),
    Copy(usize),
    Close,
}

/// The cards under the plan toolbar.
pub(super) fn cards(ui: &mut egui::Ui, adv: &IndexAdvice) -> Option<AdviceAct> {
    let p = pal(ui);
    let mut act = None;
    egui::Frame::new()
        .fill(p.surface)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(4)
        .inner_margin(Margin::same(S2 as i8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{}  Index advice", icon::SPARKLE)).strong());
                if adv.job.is_some() {
                    ui.spinner();
                    ui.label(RichText::new("asking…").size(FS_SMALL).color(p.text_faint));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(icon::X).on_hover_text("close").clicked() {
                        act = Some(AdviceAct::Close);
                    }
                });
            });
            match &adv.result {
                None => {}
                Some(Err(e)) => {
                    ui.add(
                        egui::Label::new(RichText::new(e).size(FS_SMALL).color(p.danger)).wrap(),
                    );
                }
                Some(Ok((kept, dropped))) => {
                    if kept.is_empty() {
                        ui.label(
                            RichText::new("No new index suggested for this plan.")
                                .color(p.text_dim),
                        );
                    }
                    for (i, s) in kept.iter().enumerate() {
                        ui.add_space(S1);
                        egui::Frame::new()
                            .fill(p.surface2)
                            .corner_radius(4)
                            .inner_margin(Margin::same(S2 as i8))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "{} ({})",
                                            s.table,
                                            s.columns.join(", ")
                                        ))
                                        .monospace()
                                        .strong(),
                                    );
                                    if !s.kind.is_empty() {
                                        ui.label(
                                            RichText::new(&s.kind)
                                                .size(FS_SMALL)
                                                .color(p.text_faint),
                                        );
                                    }
                                });
                                if !s.why.is_empty() {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&s.why).color(p.text_dim),
                                        )
                                        .wrap(),
                                    );
                                }
                                ui.label(
                                    RichText::new(&s.create_sql)
                                        .monospace()
                                        .size(12.0)
                                        .color(p.text),
                                );
                                ui.horizontal(|ui| {
                                    let added = adv.added.get(i).copied().unwrap_or(false);
                                    let label = if added {
                                        format!("{}  In Pending DDL", icon::CHECK)
                                    } else {
                                        format!("{}  Add to Pending DDL", icon::PLUS)
                                    };
                                    if ui
                                        .add_enabled(!added, egui::Button::new(label))
                                        .on_hover_text(
                                            "queue it in Proposed changes: nothing runs until you apply it there",
                                        )
                                        .clicked()
                                    {
                                        act = Some(AdviceAct::Add(i));
                                    }
                                    if ui.button(format!("{}  Copy", icon::COPY)).clicked() {
                                        act = Some(AdviceAct::Copy(i));
                                    }
                                });
                            });
                    }
                    if !dropped.is_empty() {
                        ui.add_space(S1);
                        ui.label(
                            RichText::new("Dropped by the pre-check:")
                                .size(FS_SMALL)
                                .color(p.text_faint),
                        );
                        for d in dropped {
                            ui.label(
                                RichText::new(format!(
                                    "· {} ({}): {}",
                                    d.suggestion.table,
                                    d.suggestion.columns.join(", "),
                                    d.reason
                                ))
                                .size(FS_SMALL)
                                .color(p.text_faint),
                            );
                        }
                    }
                }
            }
        });
    act
}

impl DBreakApp {
    /// "Suggest indexes" on the plan of result tab `active`.
    pub(super) fn suggest_indexes(&mut self, active: usize) {
        let ci = self.active;
        let Some(t) = self.consoles[ci].tabs.get(active) else {
            return;
        };
        let Some(plan) = &t.plan else {
            return;
        };
        // Review M7: the plan's own source, not the console's of today.
        let Some(si) = self
            .src_index(&t.source_id)
            .or_else(|| self.console_source(ci).filter(|_| t.source_id.is_empty()))
        else {
            self.notify(ToastKind::Info, "index advice needs a data source");
            return;
        };
        if let Some(why) = self.ai_off_for(si) {
            self.notify(ToastKind::Info, why);
            return;
        }
        let src = &self.sources[si];
        let Some(raw) = assistant::private_plan(self.tab_privacy(t), &plan.raw) else {
            self.notify(
                ToastKind::Info,
                "AI privacy of this data source is \"nothing\": nothing is sent",
            );
            return;
        };
        let user = advice::prompt(&t.sql, &raw, &src.tables);
        let tab_uid = t.uid;
        let source_id = src.ds.id.clone();
        if let Some(old) = self.index_advice.take()
            && let Some(j) = old.job
        {
            j.stop();
        }
        let (system, _) = self.ai_context();
        let mut adv = IndexAdvice {
            tab_uid,
            source_id,
            job: None,
            reply: String::new(),
            result: None,
            added: Vec::new(),
        };
        match self.ai_provider() {
            Ok(p) => {
                let ctx = self.ctx.clone();
                self.log(
                    format!("assistant: index advice asked {}", p.label()),
                    false,
                );
                adv.job = Some(ai_mod::spawn(
                    p,
                    ai_mod::ChatRequest {
                        system: format!("{system}\n\n{}", advice::SYSTEM),
                        turns: vec![Turn {
                            role: Role::User,
                            text: user,
                        }],
                    },
                    crate::driver::runtime().handle().clone(),
                    move || ctx.request_repaint(),
                ));
            }
            Err(e) => adv.result = Some(Err(e)),
        }
        self.index_advice = Some(adv);
    }

    /// Collect the reply; parse + pre-check when it is complete.
    pub(super) fn index_advice_poll(&mut self) {
        // X17 (P5, review): stop when the source turns AI off meanwhile.
        let off = self
            .index_advice
            .as_ref()
            .filter(|a| a.job.is_some())
            .and_then(|a| self.src_index(&a.source_id))
            .and_then(|si| self.ai_off_for(si));
        if let Some(why) = off
            && let Some(adv) = self.index_advice.as_mut()
        {
            if let Some(j) = adv.job.take() {
                j.stop();
            }
            adv.result = Some(Err(format!("stopped: {why}")));
            return;
        }
        let Some(adv) = self.index_advice.as_mut() else {
            return;
        };
        let Some(job) = &adv.job else {
            return;
        };
        let mut done = false;
        while let Ok(e) = job.rx.try_recv() {
            match e {
                AiEvent::Delta(t) => adv.reply.push_str(&t),
                AiEvent::Done { .. } => done = true,
                AiEvent::Error(e) => {
                    adv.result = Some(Err(e));
                    done = true;
                }
                _ => {}
            }
        }
        if !done {
            return;
        }
        adv.job = None;
        if adv.result.is_some() {
            return;
        }
        let source_id = adv.source_id.clone();
        let tables = self
            .src_index(&source_id)
            .map(|si| self.sources[si].tables.clone())
            .unwrap_or_default();
        let adv = self.index_advice.as_mut().expect("checked");
        adv.result = Some(
            advice::parse(&adv.reply)
                .map_err(|e| e.to_string())
                .map(|s| advice::precheck(s, &tables)),
        );
        if let Some(Ok((kept, dropped))) = &adv.result {
            adv.added = vec![false; kept.len()];
            let msg = format!(
                "index advice: {} suggested, {} dropped by the pre-check",
                kept.len(),
                dropped.len()
            );
            self.log(msg, false);
        }
    }

    pub(super) fn index_advice_act(&mut self, act: AdviceAct) {
        let Some(adv) = self.index_advice.as_ref() else {
            return;
        };
        let kept = match &adv.result {
            Some(Ok((kept, _))) => kept.clone(),
            _ => Vec::new(),
        };
        match act {
            AdviceAct::Close => {
                if let Some(a) = self.index_advice.take()
                    && let Some(j) = a.job
                {
                    j.stop();
                }
            }
            AdviceAct::Copy(i) => {
                if let Some(s) = kept.get(i) {
                    self.ctx
                        .copy_text(format!("{};", s.create_sql.trim_end_matches(';')));
                    self.notify(ToastKind::Info, "copied");
                }
            }
            AdviceAct::Add(i) => {
                let Some(s) = kept.get(i) else {
                    return;
                };
                let Some(si) = self.src_index(&adv.source_id) else {
                    return;
                };
                let ds = &self.sources[si].ds;
                let stmts = vec![s.create_sql.clone()];
                let r = crate::mcp::proposals::classify(db::dialect(ds.kind), ds.access(), &stmts)
                    .and_then(|st| {
                        self.proposals
                            .submit(&ds.name, st, &s.why, "assistant (index advice)")
                    });
                match r {
                    Ok(_) => {
                        if let Some(a) = self.index_advice.as_mut()
                            && let Some(f) = a.added.get_mut(i)
                        {
                            *f = true;
                        }
                        self.notify(
                            ToastKind::Info,
                            "added to Proposed changes: review and apply from the status bar",
                        );
                    }
                    Err(e) => self.notify(ToastKind::Error, e.to_string()),
                }
            }
        }
    }
}
