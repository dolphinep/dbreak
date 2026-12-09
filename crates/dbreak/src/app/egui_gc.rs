//! egui widget state that outlives its owner. egui keeps state per widget
//! `Id` in `ctx.data` (scroll offsets, collapsing headers, panel sizes)
//! until something removes it, so every result, console, ERD tab, compare
//! tab or Assistant tool card that closes would leave its share behind.
//! An owner keeps an [`Ids`], notes the ids its widgets used while drawing
//! (the id a scroll area gets depends on where it is drawn, so it is taken
//! from the widget, never recomputed) and calls [`Ids::forget`] when it
//! goes.
//!
//! Not removable through egui 0.38's public API, so left behind: the
//! `Area` state of a popup that was opened (a combo box's list, one per
//! combo; `Memory::areas` has no remove) and `Grid` state (its type is
//! private; it is temporary state, dropped at exit).

use egui::{AsIdSalt, Context, Id, IdSalt, Ui, UiKind};

#[derive(Clone, Debug, Default)]
pub(super) struct Ids {
    scroll: Vec<Id>,
    collapsing: Vec<Id>,
    panel: Vec<Id>,
}

fn push(v: &mut Vec<Id>, id: Id) {
    if !v.contains(&id) {
        v.push(id);
    }
}

impl Ids {
    /// A scroll area's id (`ScrollAreaOutput::id`).
    pub(super) fn scroll(&mut self, id: Id) {
        push(&mut self.scroll, id);
    }

    /// A collapsing header's id (its header response's id).
    pub(super) fn collapsing(&mut self, id: Id) {
        push(&mut self.collapsing, id);
    }

    /// A panel shown in `ui` as `Panel::left(salt)` (any side): egui keys
    /// its state by `ui`'s scope and the salt (checked by the test below).
    pub(super) fn panel(&mut self, ui: &Ui, salt: impl AsIdSalt) {
        push(&mut self.panel, ui.scope_id().with_salt(IdSalt::new(salt)));
    }

    /// Call from inside a combo box's menu: notes the scroll area egui
    /// puts the list in. Its id is the default `scroll_area` salt of the
    /// `Ui` the scroll area was shown in, the parent of the nearest
    /// scroll-area `Ui` up the stack (checked by the test below).
    pub(super) fn combo_popup(&mut self, ui: &Ui) {
        let stack = ui.stack();
        if let Some(parent) = stack
            .iter()
            .find(|s| s.kind() == Some(UiKind::ScrollArea))
            .and_then(|s| s.parent.as_ref())
        {
            self.scroll(parent.scope_id.with(IdSalt::new("scroll_area")));
        }
    }

    /// Move `other`'s ids into this list (a dropped part of an owner).
    pub(super) fn take_from(&mut self, other: &mut Ids) {
        for id in std::mem::take(&mut other.scroll) {
            self.scroll(id);
        }
        for id in std::mem::take(&mut other.collapsing) {
            self.collapsing(id);
        }
        for id in std::mem::take(&mut other.panel) {
            push(&mut self.panel, id);
        }
    }

    /// Drop the noted ids' state from `ctx` (the owner is going).
    pub(super) fn drop_state(&self, ctx: &Context) {
        if self.is_empty() {
            return;
        }
        ctx.data_mut(|d| {
            for &id in &self.scroll {
                d.remove::<egui::containers::scroll_area::State>(id);
            }
            for &id in &self.panel {
                d.remove::<egui::containers::panel::PanelState>(id);
            }
        });
        for &id in &self.collapsing {
            if let Some(s) = egui::collapsing_header::CollapsingState::load(ctx, id) {
                s.remove(ctx);
            }
        }
    }

    /// [`Self::drop_state`], then forget the ids.
    pub(super) fn forget(&mut self, ctx: &Context) {
        self.drop_state(ctx);
        *self = Self::default();
    }

    pub(super) fn is_empty(&self) -> bool {
        self.scroll.is_empty() && self.collapsing.is_empty() && self.panel.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::collapsing_header::CollapsingState;
    use egui::containers::panel::PanelState;
    use egui::containers::scroll_area::State as ScrollState;

    /// Every kind of state `Ids` notes is stored where it noted it, and
    /// `forget` removes it.
    #[test]
    fn noted_state_is_found_and_forgotten() {
        let ctx = Context::default();
        let mut ids = Ids::default();
        let mut combo = None;
        for frame in 0..3 {
            let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
                let salt = ui.scope_id().with(("gc_panel", 1));
                egui::Panel::left(salt).show(ui, |ui| ui.label("side"));
                ids.panel(ui, salt);
                let out = egui::ScrollArea::vertical()
                    .id_salt(("gc_scroll", 1))
                    .show(ui, |ui| ui.label("x"));
                ids.scroll(out.id);
                let r = egui::CollapsingHeader::new("card")
                    .id_salt(("gc_card", 1))
                    .show(ui, |ui| ui.label("body"));
                ids.collapsing(r.header_response.id);
                let resp = egui::ComboBox::from_id_salt(("gc_combo", 1))
                    .selected_text("a")
                    .show_ui(ui, |ui| {
                        ids.combo_popup(ui);
                        ui.label("a");
                    })
                    .response;
                combo = Some(resp.id);
                if frame == 0 {
                    // Open the list for the next frames.
                    egui::Popup::open_id(ui.ctx(), resp.id.with("popup"));
                }
            });
            full.textures_delta.clear();
        }
        assert!(combo.is_some());
        assert_eq!(ids.scroll.len(), 2, "scroll area + the combo's list");
        for &id in &ids.scroll {
            assert!(ScrollState::load(&ctx, id).is_some(), "{id:?}");
        }
        assert!(CollapsingState::load(&ctx, ids.collapsing[0]).is_some());
        assert_eq!(ids.panel.len(), 1);
        assert!(PanelState::load(&ctx, ids.panel[0]).is_some());
        let noted = ids.clone();
        ids.forget(&ctx);
        assert!(ids.is_empty());
        for &id in &noted.scroll {
            assert!(ScrollState::load(&ctx, id).is_none(), "{id:?}");
        }
        assert!(CollapsingState::load(&ctx, noted.collapsing[0]).is_none());
        assert!(PanelState::load(&ctx, noted.panel[0]).is_none());

        let mut a = Ids::default();
        let mut b = noted;
        a.take_from(&mut b);
        assert!(b.is_empty());
        assert_eq!(a.scroll.len(), 2);
    }
}
