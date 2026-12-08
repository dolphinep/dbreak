//! X11: toolbar rows that fit their dock leaf (priority collapse).
//!
//! A toolbar row is drawn at one of a few *levels*: level 0 shows
//! everything in full, and each further level gives up a little more
//! (labels become icons, key hints go, low-priority items move into the
//! row's ⋯ menu). The caller decides what each level drops; this module
//! decides which level to draw.
//!
//! The row has a left group and a right group (pushed to the right edge,
//! or following the left group). Both are measured when drawn and kept per
//! level in the egui context — one small `Copy` record per kind of row and
//! content signature, shared by every tab showing the same content, no
//! allocation per frame — and the next pass picks the first level whose
//! measured width fits ([`pick`]). A level never drawn yet counts as "try
//! it": it is drawn, measured, and when it does not fit the pass is
//! discarded and run again ([`egui::Context::request_discard`], see
//! [`install`]), so the user does not see the rows that did not fit. When
//! even the last level does not fit, the right group wraps onto a second
//! row. The row owns a fixed rect of the width it was given and draws into
//! child uis clipped to it, so an overflowing item can neither widen the
//! leaf's layout nor paint over a neighbouring panel.

use egui::{Align, Id, Layout, Rect, Sense, Ui, UiBuilder, pos2, vec2};

use super::tokens::S2;

/// Most levels a row can have.
pub const MAX_LEVELS: usize = 8;

/// Passes egui may run per frame while a row tries its levels (egui's
/// default is 2): enough to try every level of a row in one frame. Extra
/// passes only happen when a row asks for one — the first time a kind of
/// row with some content is shown at a width that needs a deeper level
/// than any measured so far; after that its widths are known.
pub const PASSES: usize = MAX_LEVELS + 1;

/// Let rows settle within one frame: at least [`PASSES`] passes.
pub fn install(ctx: &egui::Context) {
    ctx.options_mut(|o| {
        if o.max_passes.get() < PASSES {
            o.max_passes = std::num::NonZeroUsize::new(PASSES).unwrap_or(o.max_passes);
        }
    });
}

/// The level a row is drawn at, and whether its right group wraps onto a
/// second row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fit {
    pub level: usize,
    pub wrap: bool,
}

/// Which group of the row a draw call is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    /// Only for rows with [`Place::Follow`], when not wrapped: what is left
    /// of the first row after the right group (not measured; for extras
    /// such as key hints that are drawn only when they fit there).
    Rest,
}

/// Where a row's right group goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Pushed to the right edge (wrapped: the right edge of row 2).
    Edge,
    /// Right after the left group (wrapped: the start of row 2), followed
    /// by the [`Side::Rest`] space.
    Follow,
}

/// The first level (of `levels`) whose left + `gap` + right width fits
/// `avail`. Widths below zero are unknown: such a level is tried (drawn and
/// measured) before any deeper one. When nothing fits, the last level with
/// the right group wrapped. Pure, so the order is tested.
pub fn pick(avail: f32, gap: f32, levels: usize, left: &[f32], right: &[f32]) -> Fit {
    let levels = levels.clamp(1, left.len().min(right.len()).max(1));
    for l in 0..levels {
        let (a, b) = (left[l], right[l]);
        if a < 0.0 || b < 0.0 || a + gap + b <= avail {
            return Fit {
                level: l,
                wrap: false,
            };
        }
    }
    Fit {
        level: levels - 1,
        wrap: true,
    }
}

/// The number of decimal digits of `n`: row signatures keep numbers as
/// their width class, not their value.
pub fn digits(n: usize) -> u32 {
    n.checked_ilog10().map_or(1, |d| d + 1)
}

/// Measured widths of one row, per level (`-1` = not measured yet), for
/// the content described by `sig`.
#[derive(Clone, Copy, Debug)]
struct Memo {
    sig: u64,
    left: [f32; MAX_LEVELS],
    right: [f32; MAX_LEVELS],
}

impl Memo {
    fn new(sig: u64) -> Self {
        Self {
            sig,
            left: [-1.0; MAX_LEVELS],
            right: [-1.0; MAX_LEVELS],
        }
    }
}

/// Draw a responsive toolbar row of `levels` levels and height `row_h` at
/// the full available width. `add(ui, side, fit)` is called once for the
/// left group and once for the right group (placed as `place` says), each
/// in its own left-to-right child ui, then for [`Side::Rest`] when there is
/// one. `id` names the kind of row and `sig` sums up what it shows (which
/// buttons, chips, labels; keep it to a few values — numbers as digit
/// counts): rows of the same kind and signature share their measurements.
/// Returns the fit it was drawn with.
pub fn row(
    ui: &mut Ui,
    id: Id,
    sig: u64,
    levels: usize,
    row_h: f32,
    place: Place,
    mut add: impl FnMut(&mut Ui, Side, Fit),
) -> Fit {
    let levels = levels.clamp(1, MAX_LEVELS);
    let avail = ui.available_width().max(0.0);
    let gap = S2;
    let ctx = ui.ctx().clone();
    let id = id.with(sig);
    let mut memo = ctx
        .data(|d| d.get_temp::<Memo>(id))
        .filter(|m| m.sig == sig)
        .unwrap_or_else(|| Memo::new(sig));
    let fit = pick(avail, gap, levels, &memo.left, &memo.right);
    let rows = if fit.wrap { 2.0 } else { 1.0 };
    let vgap = if fit.wrap {
        ui.spacing().item_spacing.y
    } else {
        0.0
    };
    let (rect, _) = ui.allocate_exact_size(vec2(avail, row_h * rows + vgap), Sense::hover());
    let clip = rect.intersect(ui.clip_rect());
    let child = |ui: &mut Ui, r: Rect| {
        let mut c = ui.new_child(
            UiBuilder::new()
                .max_rect(r)
                .layout(Layout::left_to_right(Align::Center)),
        );
        c.set_clip_rect(clip);
        c
    };

    let row1 = Rect::from_min_size(rect.min, vec2(avail, row_h));
    let mut left = child(ui, row1);
    add(&mut left, Side::Left, fit);
    let left_w = left.min_rect().width();

    // Edge: the right group starts where its width (measured when last
    // drawn at this level) ends at the right edge; unknown = right after
    // the left. Follow: right after the left group.
    let known = memo.right[fit.level];
    let band = if fit.wrap {
        Rect::from_min_size(rect.min + vec2(0.0, row_h + vgap), vec2(avail, row_h))
    } else {
        row1
    };
    let floor = if fit.wrap {
        band.left()
    } else {
        band.left() + left_w + gap
    };
    let x = if known >= 0.0 && place == Place::Edge {
        (band.right() - known).max(floor)
    } else {
        floor
    };
    let right_rect = Rect::from_min_max(
        pos2(x, band.top()),
        pos2(band.right().max(x), band.bottom()),
    );
    let mut right = child(ui, right_rect);
    add(&mut right, Side::Right, fit);
    let right_w = right.min_rect().width();
    if place == Place::Follow && !fit.wrap {
        let x = (x + right_w + gap).min(band.right());
        let rest = Rect::from_min_max(pos2(x, band.top()), band.max);
        let mut rest_ui = child(ui, rest);
        add(&mut rest_ui, Side::Rest, fit);
    }

    let moved = (memo.left[fit.level] - left_w).abs() > 0.5 || (known - right_w).abs() > 0.5;
    memo.left[fit.level] = left_w;
    memo.right[fit.level] = right_w;
    ctx.data_mut(|d| d.insert_temp(id, memo));
    let overflow = !fit.wrap && left_w + gap + right_w > avail;
    let misplaced = place == Place::Edge && known < 0.0 && right_w > 0.0;
    if (overflow && fit.level + 1 < levels) || misplaced {
        // Measured for the first time and it does not fit (or the right
        // group could not be placed yet): draw this pass again, unseen.
        ctx.request_discard("toolbar row: next collapse level");
        ctx.request_repaint();
    } else if moved {
        // The content changed width: place the right group again.
        ctx.request_repaint();
    }
    fit
}

#[cfg(test)]
mod tests {
    use super::{Fit, digits, pick};

    #[test]
    fn digits_count_decimal_places() {
        assert_eq!(digits(0), 1);
        assert_eq!(digits(9), 1);
        assert_eq!(digits(10), 2);
        assert_eq!(digits(2503), 4);
    }

    const L: [f32; 4] = [300.0, 260.0, 200.0, 150.0];
    const R: [f32; 4] = [400.0, 300.0, 180.0, 100.0];

    fn at(level: usize) -> Fit {
        Fit { level, wrap: false }
    }

    #[test]
    fn wide_rows_draw_everything() {
        assert_eq!(pick(2000.0, 8.0, 4, &L, &R), at(0));
        assert_eq!(pick(708.0, 8.0, 4, &L, &R), at(0));
    }

    #[test]
    fn levels_are_given_up_in_order() {
        assert_eq!(pick(707.0, 8.0, 4, &L, &R), at(1));
        assert_eq!(pick(568.0, 8.0, 4, &L, &R), at(1));
        assert_eq!(pick(567.0, 8.0, 4, &L, &R), at(2));
        assert_eq!(pick(388.0, 8.0, 4, &L, &R), at(2));
        assert_eq!(pick(360.0, 8.0, 4, &L, &R), at(3));
    }

    #[test]
    fn too_narrow_wraps_at_the_last_level() {
        assert_eq!(
            pick(257.0, 8.0, 4, &L, &R),
            Fit {
                level: 3,
                wrap: true
            }
        );
        assert_eq!(
            pick(0.0, 8.0, 4, &L, &R),
            Fit {
                level: 3,
                wrap: true
            }
        );
    }

    #[test]
    fn an_unmeasured_level_is_tried_first() {
        let left = [300.0, -1.0, 200.0, 150.0];
        assert_eq!(pick(500.0, 8.0, 4, &left, &R), at(1));
        // Nothing measured yet: start in full.
        assert_eq!(pick(100.0, 8.0, 4, &[-1.0; 4], &[-1.0; 4]), at(0));
    }

    #[test]
    fn levels_beyond_the_row_are_ignored() {
        assert_eq!(
            pick(300.0, 8.0, 2, &L, &R),
            Fit {
                level: 1,
                wrap: true
            }
        );
        assert_eq!(
            pick(300.0, 8.0, 1, &L, &R),
            Fit {
                level: 0,
                wrap: true
            }
        );
    }
}
