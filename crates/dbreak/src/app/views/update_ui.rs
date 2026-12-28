//! Software update window: About → Check for updates…, or the palette.
//! Checks only when asked (`update.rs` does the network and file work on a
//! thread); on macOS from `DBreak.app` it downloads, checks and swaps the
//! app, then offers a restart. Demo and screenshot runs never reach the
//! network: the `update` demo fills in an offer.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;

use egui::RichText;

use super::update::{self as upd, Offer, Progress};
use super::*;

#[derive(Default)]
pub(super) struct UpdateUi {
    pub(super) open: bool,
    state: State,
    /// Why this copy cannot replace itself, looked up once per opening (the
    /// check writes a test folder next to the app).
    blocker: Option<Option<String>>,
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Checking(Receiver<Result<Option<Offer>, String>>),
    UpToDate,
    Available(Offer),
    Installing {
        offer: Offer,
        rx: Receiver<Result<PathBuf, String>>,
        prog: Arc<Progress>,
    },
    Ready {
        offer: Offer,
        app: PathBuf,
    },
    Failed(String),
}

impl DBreakApp {
    /// Open the window and check (unless a check or install is under way).
    pub(super) fn open_updates(&mut self) {
        self.dialogs.update.open = true;
        self.dialogs.update.blocker = None;
        if matches!(
            self.dialogs.update.state,
            State::Idle | State::UpToDate | State::Failed(_)
        ) {
            self.update_check();
        }
    }

    fn update_check(&mut self) {
        if self.demo.is_some() || self.screenshot_path.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.ctx.clone();
        crate::logging::spawn("update-check", move || {
            tx.send(upd::check()).ok();
            ctx.request_repaint();
        });
        self.log(
            format!("update: checking {} (asked from About)", upd::feed_url()),
            false,
        );
        self.dialogs.update.state = State::Checking(rx);
    }

    fn update_install(&mut self, offer: Offer) {
        let (tx, rx) = std::sync::mpsc::channel();
        let prog = Arc::new(Progress::default());
        let ctx = self.ctx.clone();
        let (o, p) = (offer.clone(), prog.clone());
        crate::logging::spawn("update-install", move || {
            // Repaint while the bytes come in.
            let tick = ctx.clone();
            let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let d = done.clone();
            crate::logging::spawn("update-progress", move || {
                while !d.load(Ordering::Relaxed) {
                    tick.request_repaint();
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
            });
            let r = upd::download_and_install(&o, &p);
            done.store(true, Ordering::Relaxed);
            tx.send(r).ok();
            ctx.request_repaint();
        });
        self.log(
            format!("update: installing DBreak {}", offer.version),
            false,
        );
        self.dialogs.update.state = State::Installing { offer, rx, prog };
    }

    fn update_poll(&mut self) {
        let next = match &self.dialogs.update.state {
            State::Checking(rx) => match rx.try_recv() {
                Ok(Ok(Some(o))) => Some(State::Available(o)),
                Ok(Ok(None)) => Some(State::UpToDate),
                Ok(Err(e)) => Some(State::Failed(e)),
                Err(_) => None,
            },
            State::Installing { offer, rx, .. } => match rx.try_recv() {
                Ok(Ok(app)) => Some(State::Ready {
                    offer: offer.clone(),
                    app,
                }),
                Ok(Err(e)) => Some(State::Failed(e)),
                Err(_) => None,
            },
            _ => None,
        };
        if let Some(n) = next {
            let line = match &n {
                State::Available(o) => format!("update: DBreak {} is available", o.version),
                State::UpToDate => "update: this is the latest version".into(),
                State::Ready { offer, .. } => {
                    format!(
                        "update: DBreak {} installed; restart to use it",
                        offer.version
                    )
                }
                State::Failed(e) => format!("update: {e}"),
                _ => String::new(),
            };
            self.log(line, matches!(n, State::Failed(_)));
            self.dialogs.update.state = n;
        }
    }

    pub(super) fn update_window(&mut self, ctx: &egui::Context) {
        self.update_poll();
        if !self.dialogs.update.open {
            return;
        }
        let p = crate::ui::tokens::pal_ctx(ctx);
        // The demo shot shows the install button (a dev build has no .app).
        let blocker = if self.demo.is_some() {
            None
        } else {
            self.dialogs
                .update
                .blocker
                .get_or_insert_with(upd::install_blocker)
                .clone()
        };
        #[derive(PartialEq)]
        enum Do {
            Nothing,
            Close,
            Check,
            Install,
            Cancel,
            Restart,
            Page(String),
        }
        let mut act = Do::Nothing;
        let shown = crate::ui::dialog::modal(
            ctx,
            "software_update",
            icon::ARROW_CIRCLE_UP,
            "Software update",
            crate::ui::dialog::W_M,
            false,
            |ui| {
                ui.label(
                    RichText::new(format!("This is DBreak {}", build_info::version_line()))
                        .color(p.text_dim),
                );
                ui.add_space(S2);
                match &self.dialogs.update.state {
                    State::Idle | State::Checking(_) => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Looking for a newer release…");
                        });
                    }
                    State::UpToDate => {
                        ui.label(
                            RichText::new(format!(
                                "{}  You have the latest version.",
                                icon::CHECK_CIRCLE
                            ))
                            .color(p.success),
                        );
                    }
                    State::Available(o) => {
                        ui.label(
                            RichText::new(format!("DBreak {} is available", o.version))
                                .family(crate::ui::tokens::semibold())
                                .size(crate::ui::tokens::FS_HEADING),
                        );
                        if o.title != format!("DBreak {}", o.version) {
                            ui.label(RichText::new(&o.title).color(p.text_dim));
                        }
                        if !o.notes.trim().is_empty() {
                            ui.add_space(S1);
                            egui::ScrollArea::vertical()
                                .max_height(220.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| notes(ui, &o.notes));
                        }
                        if let Some(why) = &blocker {
                            ui.add_space(S1);
                            ui.label(RichText::new(why).size(FS_SMALL).color(p.text_faint));
                        }
                    }
                    State::Installing { prog, offer, .. } => {
                        let got = prog.got.load(Ordering::Relaxed);
                        let total = offer.asset.as_ref().map_or(0, |a| a.2);
                        let frac = if total > 0 {
                            (got as f32 / total as f32).min(1.0)
                        } else {
                            0.0
                        };
                        ui.label(format!("Downloading DBreak {}…", offer.version));
                        let text = if total > 0 {
                            format!("{:.1} / {:.1} MB", got as f64 / 1e6, total as f64 / 1e6)
                        } else {
                            format!("{:.1} MB", got as f64 / 1e6)
                        };
                        let bar = egui::ProgressBar::new(frac).text(text);
                        // Size unknown (the release-page fallback): a moving bar.
                        ui.add(if total > 0 { bar } else { bar.animate(true) });
                        ui.label(
                            RichText::new(
                                "Then: checked against the release's SHA256SUMS, copied next to \
                                 this DBreak.app and swapped in. Nothing changes if any step fails.",
                            )
                            .size(FS_SMALL)
                            .color(p.text_faint),
                        );
                    }
                    State::Ready { offer, .. } => {
                        ui.label(
                            RichText::new(format!(
                                "{}  DBreak {} is installed. Restart to use it.",
                                icon::CHECK_CIRCLE,
                                offer.version
                            ))
                            .color(p.success),
                        );
                        ui.label(
                            RichText::new(
                                "Restart closes this window the usual way (layout and consoles are \
                                 saved) and opens the new DBreak.",
                            )
                            .size(FS_SMALL)
                            .color(p.text_faint),
                        );
                    }
                    State::Failed(e) => {
                        w::callout(ui, p.danger, p.danger_bg, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(e).color(p.text));
                        });
                    }
                }
                ui.add_space(S2);
                ui.label(
                    RichText::new(
                        "DBreak checks only when you ask: one request to GitHub for the latest \
                         release. Nothing about you or your databases is sent.",
                    )
                    .size(FS_SMALL)
                    .color(p.text_faint),
                );
                crate::ui::dialog::footer(ui, |ui| match &self.dialogs.update.state {
                    State::Available(o) => {
                        if blocker.is_none() && o.asset.is_some() {
                            let bytes = o.asset.as_ref().map_or(0, |a| a.2);
                            let label = if bytes > 0 {
                                format!("Download and install ({:.0} MB)", bytes as f64 / 1e6)
                            } else {
                                "Download and install".to_owned()
                            };
                            if crate::ui::dialog::primary_keyed(ui, &label, true, false) {
                                act = Do::Install;
                            }
                        }
                        if crate::ui::dialog::secondary(ui, "Release page").clicked() {
                            act = Do::Page(o.page.clone());
                        }
                        if crate::ui::dialog::secondary(ui, "Later").clicked() {
                            act = Do::Close;
                        }
                    }
                    State::Installing { .. } => {
                        if crate::ui::dialog::secondary(ui, "Cancel").clicked() {
                            act = Do::Cancel;
                        }
                    }
                    State::Ready { .. } => {
                        if crate::ui::dialog::primary_keyed(ui, "Restart now", true, false) {
                            act = Do::Restart;
                        }
                        if crate::ui::dialog::secondary(ui, "Later").clicked() {
                            act = Do::Close;
                        }
                    }
                    State::Failed(_) => {
                        if crate::ui::dialog::primary_keyed(ui, "Try again", true, false) {
                            act = Do::Check;
                        }
                        if crate::ui::dialog::secondary(ui, "Release page").clicked() {
                            act = Do::Page(upd::RELEASES_PAGE.into());
                        }
                        if crate::ui::dialog::secondary(ui, "Close").clicked() {
                            act = Do::Close;
                        }
                    }
                    _ => {
                        if crate::ui::dialog::primary_keyed(ui, "Done", true, false) {
                            act = Do::Close;
                        }
                    }
                });
            },
        );
        if shown.cancel && act == Do::Nothing {
            act = Do::Close;
        }
        let state = std::mem::take(&mut self.dialogs.update.state);
        self.dialogs.update.state = match (act, state) {
            (Do::Install, State::Available(o)) => {
                self.update_install(o);
                std::mem::take(&mut self.dialogs.update.state)
            }
            (Do::Cancel, s @ State::Installing { .. }) => {
                if let State::Installing { prog, .. } = &s {
                    prog.cancel.store(true, Ordering::Relaxed);
                }
                s
            }
            (Do::Check, _) => {
                self.update_check();
                std::mem::take(&mut self.dialogs.update.state)
            }
            // Review H16: the restart ends this window; ask nothing twice,
            // just say what holds it.
            (Do::Restart, s) if !self.leave_risks(&leave::Leave::Quit).is_empty() => {
                let risks = self.leave_risks(&leave::Leave::Quit);
                self.notify(
                    ToastKind::Error,
                    format!("not restarted, open work: {}", risks.join("; ")),
                );
                s
            }
            (Do::Restart, State::Ready { offer, app }) => match upd::relaunch_after_exit(&app) {
                Ok(()) => {
                    self.log(
                        format!("update: restarting into DBreak {}", offer.version),
                        false,
                    );
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    State::Ready { offer, app }
                }
                Err(e) => State::Failed(e),
            },
            (Do::Page(url), s) => {
                ctx.open_url(egui::OpenUrl::new_tab(url));
                s
            }
            (Do::Close, s) => {
                // An install keeps going in the background; reopening shows it.
                self.dialogs.update.open = false;
                match s {
                    State::Installing { .. } | State::Ready { .. } | State::Available(_) => s,
                    _ => State::Idle,
                }
            }
            (_, s) => s,
        };
    }

    /// `update` demo: an offer filled in by hand (no network).
    #[cfg(feature = "demo")]
    pub(super) fn update_demo(&mut self) {
        if self.demo_state != DemoStep::Start {
            return;
        }
        let mut v = upd::current();
        v.nums[2] += 1;
        v.pre = None;
        let size = 61_200_000;
        self.dialogs.update.state = State::Available(Offer {
            title: format!("DBreak {v}"),
            notes: "### Added\n- Assistant header: switch provider and model from the chip.\n\
                    - Dialogs take the keyboard when they open.\n\
                    - Software update from About.\n\n### Fixed\n\
                    - Toast icon sits on the first line of a long message."
                .into(),
            page: upd::RELEASES_PAGE.into(),
            asset: upd::asset_name().map(|n| (n.to_owned(), String::new(), size)),
            sums_url: Some(String::new()),
            version: v,
        });
        self.dialogs.update.open = true;
        self.demo_state = DemoStep::Ready;
    }
}

/// Release notes (GitHub markdown): `#` headings bold, `- ` items as
/// bullets, the rest as text. No links or images are followed.
fn notes(ui: &mut egui::Ui, text: &str) {
    for line in text.trim().lines() {
        let t = line.trim_end();
        if let Some(h) = t.trim_start().strip_prefix('#') {
            ui.add_space(S1);
            ui.label(
                RichText::new(h.trim_start_matches('#').trim())
                    .family(crate::ui::tokens::semibold()),
            );
        } else if let Some(item) = t
            .trim_start()
            .strip_prefix("- ")
            .or_else(|| t.trim_start().strip_prefix("* "))
        {
            ui.add(egui::Label::new(RichText::new(format!("•  {item}")).size(FS_SMALL)).wrap());
        } else if !t.trim().is_empty() {
            ui.add(egui::Label::new(RichText::new(t).size(FS_SMALL)).wrap());
        }
    }
}
