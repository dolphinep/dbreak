//! The pager under a result and the rule that keeps a page with staged
//! edits from moving.

use super::body::Cx;
use super::*;

/// The pager row: page, page size, count, go to row.
pub(super) fn pager(
    ui: &mut egui::Ui,
    t: &mut ResultTab,
    cx: &Cx,
    o: &mut ResultOut,
    shown: usize,
) {
    let pg = table::pager(ui, t, shown, cx.page_size, cx.estimate);
    if pg.nav.is_some() {
        o.nav = pg.nav;
    }
    o.count |= pg.count;
    o.page_size = pg.page_size;
    o.goto = pg.goto;
}

/// Paging away from staged edits would drop them: say so instead.
pub(super) fn hold_while_pending(t: &ResultTab, o: &mut ResultOut, has_pending: bool) {
    if (o.nav.is_some() || o.page_size.is_some() || o.goto.is_some()) && has_pending {
        let n = t.pending.count();
        o.blocked = Some(format!(
            "submit or revert {n} pending change{} first",
            if n == 1 { "" } else { "s" }
        ));
        o.nav = None;
        o.page_size = None;
        o.goto = None;
    }
}
