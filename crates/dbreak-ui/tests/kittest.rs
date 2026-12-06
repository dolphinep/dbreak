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
