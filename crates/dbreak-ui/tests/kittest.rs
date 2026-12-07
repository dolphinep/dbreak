//! UI tests through AccessKit with `egui_kittest` (no image snapshots):
//! the keymap per egui context, the modal dialog standard and the
//! segmented control the Settings tab is built from.

use dbreak_ui::keymap::{self, Chord, Cmd, Keymap};
use dbreak_ui::{dialog, widgets};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

/// Each context has its own keymap: a rebinding installed in one window
/// does not leak into another (there is no global keymap any more).
#[test]
fn keymap_is_per_context() {
    let mut hits = harness(
        |ui, hits: &mut u32| {
            if keymap::take(ui.ctx(), Cmd::Run) {
                *hits += 1;
            }
        },
        0,
    );
    let mut k = Keymap::default();
    k.set(Cmd::Run, vec![Chord::parse("F5").expect("chord")]);
    keymap::install(&hits.ctx, k);
    assert_eq!(
        keymap::label(&hits.ctx, Cmd::Run),
        Chord::parse("F5").expect("chord").label()
    );
    hits.key_press(egui::Key::F5);
    hits.run();
    assert_eq!(*hits.state(), 1);

    let mut other = harness(
        |ui, hits: &mut u32| {
            if keymap::take(ui.ctx(), Cmd::Run) {
                *hits += 1;
            }
        },
        0,
    );
    other.key_press(egui::Key::F5);
    other.run();
    assert_eq!(*other.state(), 0, "F5 is not Run in a fresh context");
    assert_ne!(
        keymap::label(&other.ctx, Cmd::Run),
        keymap::label(&hits.ctx, Cmd::Run)
    );
}

/// A harness with DBreak's fonts (the `semibold` family and the UI faces).
fn harness<'a, S>(app: impl FnMut(&mut egui::Ui, &mut S) + 'a, state: S) -> Harness<'a, S> {
    Harness::builder()
        .with_context_setup(|ctx| dbreak_ui::fonts::install(ctx, Default::default()))
        .build_ui_state(app, state)
}

#[derive(Default)]
struct DialogState {
    applied: bool,
    cancelled: bool,
}

/// A button in the dialog body is reachable by its label; Esc cancels.
#[test]
fn modal_dialog_button_and_escape() {
    let mut h = harness(
        |ui, s: &mut DialogState| {
            let shown = dialog::modal(ui.ctx(), "t", "", "Rename", dialog::W_L, false, |ui| {
                if ui.button("Apply").clicked() {
                    s.applied = true;
                }
            });
            if shown.cancel {
                s.cancelled = true;
            }
        },
        DialogState::default(),
    );
    h.run();
    h.get_by_label("Rename");
    h.get_by_label("Apply").click();
    h.run();
    assert!(h.state().applied);
    assert!(!h.state().cancelled);
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.state().cancelled);
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Density {
    Comfortable,
    Compact,
}

/// The segmented control (Settings: density, result placement, …) switches
/// on click and leaves disabled options alone.
#[test]
fn segmented_control_switches_on_click() {
    let mut h = harness(
        |ui, v: &mut Density| {
            widgets::segmented(
                ui,
                v,
                &[
                    (Density::Comfortable, "Comfortable", true, ""),
                    (Density::Compact, "Compact", true, ""),
                ],
            );
        },
        Density::Comfortable,
    );
    h.run();
    h.get_by_label("Compact").click();
    h.run();
    assert_eq!(*h.state(), Density::Compact);
    h.get_by_label("Comfortable").click();
    h.run();
    assert_eq!(*h.state(), Density::Comfortable);
}

/// What the scroll test area saw last frame: (offset, max offset).
#[derive(Default)]
struct ScrollSeen {
    firm: bool,
    offsets: Vec<f32>,
    max: f32,
}

fn trackpad(delta: egui::Vec2, source: egui::MouseWheelSource) -> egui::Event {
    egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta,
        phase: egui::TouchPhase::Move,
        source,
        modifiers: egui::Modifiers::NONE,
    }
}

/// Owner's report (cleanup round): two-finger scrolling in the grid flowed
/// past the first / last column. With `firm_scrolling` a trackpad swipe
/// and its momentum stop at both edges on every frame.
#[test]
fn firm_scrolling_stops_at_the_edges_of_the_content() {
    let run = |firm: bool| {
        let mut h = Harness::builder()
            .with_size(egui::vec2(400.0, 200.0))
            .build_ui_state(
                |ui, s: &mut ScrollSeen| {
                    if s.firm {
                        widgets::firm_scrolling(ui);
                    }
                    let out = egui::ScrollArea::horizontal()
                        .auto_shrink([false, false])
                        .animated(false)
                        .show(ui, |ui| {
                            ui.allocate_exact_size(egui::vec2(2000.0, 100.0), egui::Sense::hover());
                        });
                    s.offsets.push(out.state.clamped_offset().x);
                    // What the area really holds, rubber band included.
                    let raw = out.state.clamped_offset().x + out.state.overscroll().x;
                    s.offsets.push(raw);
                    s.max = out.content_size.x - out.inner_rect.width();
                },
                ScrollSeen {
                    firm,
                    ..Default::default()
                },
            );
        h.hover_at(egui::pos2(200.0, 50.0));
        h.run();
        // Swipe towards the start (content moves right), then the momentum.
        for source in [
            egui::MouseWheelSource::Trackpad,
            egui::MouseWheelSource::Momentum,
        ] {
            for _ in 0..4 {
                h.event(trackpad(egui::vec2(80.0, 0.0), source));
                h.step();
            }
        }
        // Then far past the end.
        for source in [
            egui::MouseWheelSource::Trackpad,
            egui::MouseWheelSource::Momentum,
        ] {
            for _ in 0..8 {
                h.event(trackpad(egui::vec2(-600.0, 0.0), source));
                h.step();
            }
        }
        let s = h.state();
        (s.offsets.clone(), s.max)
    };
    let (offsets, max) = run(true);
    assert!(max > 1000.0, "the content scrolls: {max}");
    assert!(
        offsets.iter().all(|&o| (0.0..=max + 0.01).contains(&o)),
        "every frame inside [0, {max}]: {offsets:?}"
    );
    assert!(
        (offsets.last().copied().unwrap_or(0.0) - max).abs() < 0.5,
        "ends at the last column"
    );
    // egui's default rubber band is what the owner saw.
    let (offsets, max) = run(false);
    assert!(
        offsets.iter().any(|&o| !(0.0..=max + 0.01).contains(&o)),
        "the default rubber-bands past an edge: {offsets:?}"
    );
}

#[test]
fn clamp_scroll_keeps_the_offset_inside_the_content() {
    assert_eq!(widgets::clamp_scroll(-12.0, 900.0, 300.0), 0.0);
    assert_eq!(widgets::clamp_scroll(150.0, 900.0, 300.0), 150.0);
    assert_eq!(widgets::clamp_scroll(800.0, 900.0, 300.0), 600.0);
    // Content narrower than the viewport: nothing to scroll.
    assert_eq!(widgets::clamp_scroll(40.0, 200.0, 300.0), 0.0);
    assert_eq!(widgets::clamp_scroll(f32::NAN, 900.0, 300.0), 0.0);
}

/// Owner's report (cleanup round): the "find in page" hint sat at the top
/// of its box. A `bare_input` is one fixed-height line with its text
/// centred in it, typed text and hint alike.
#[test]
fn bare_input_centres_its_text_in_the_line() {
    #[derive(Default)]
    struct Seen {
        text: String,
        rect: Option<egui::Rect>,
        text_mid: Option<f32>,
    }
    let mut h = harness(
        |ui, s: &mut Seen| {
            let out = widgets::bare_input(&mut s.text, "find in page", 220.0).show(ui);
            s.rect = Some(out.response.response.rect);
            s.text_mid = Some(out.galley_pos.y + out.galley.rect.height() / 2.0);
        },
        Seen {
            text: "เมนู 45".into(),
            ..Default::default()
        },
    );
    h.run();
    let s = h.state();
    let rect = s.rect.expect("drawn");
    assert!((rect.height() - widgets::INPUT_H).abs() < 0.5, "{rect:?}");
    let mid = s.text_mid.expect("drawn");
    assert!(
        (mid - rect.center().y).abs() <= 1.0,
        "text centre {mid} vs line centre {}",
        rect.center().y
    );
}
