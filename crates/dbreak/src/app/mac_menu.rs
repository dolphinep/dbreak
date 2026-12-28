//! The macOS app menu (the bold "DBreak" menu in the menu bar).
//!
//! winit builds a default one whose About item opens the system's About
//! panel (no version detail, no update button) and names the app after the
//! executable ("dbreak"). Here, once per process, About DBreak is pointed at
//! our own About window, "Check for Updates…" is added under it, and the
//! titles say "DBreak". Clicks only set a flag and wake egui; `poll` hands
//! them to the frame. Nothing is read or sent: it is a menu.
//!
//! Other platforms have no app menu: `poll` is always `None` there.

/// A click in the app menu, handled by the frame that polls it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(
    not(target_os = "macos"),
    expect(dead_code, reason = "only the macOS app menu makes picks")
)]
pub(crate) enum MenuPick {
    About,
    CheckUpdates,
    /// Quit chosen while the last frame said work is at risk.
    Quit,
}

#[cfg(target_os = "macos")]
pub(crate) use mac::{poll, set_at_risk};

#[cfg(not(target_os = "macos"))]
pub(crate) fn poll(_ctx: &egui::Context) -> Option<MenuPick> {
    None
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn set_at_risk(_yes: bool) {}

#[cfg(target_os = "macos")]
#[expect(
    unsafe_code,
    reason = "Objective-C calls into AppKit; each block says why it holds"
)]
mod mac {
    use super::MenuPick;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject, Sel};
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem};
    use objc2_foundation::{NSObjectProtocol, NSString};
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

    const NONE: u8 = 0;
    const ABOUT: u8 = 1;
    const UPDATES: u8 = 2;
    const QUIT: u8 = 3;

    static PICK: AtomicU8 = AtomicU8::new(NONE);
    static INSTALLED: AtomicBool = AtomicBool::new(false);
    /// Quit would lose work (review H16): AppKit's `terminate:` ends the
    /// process without asking the window, so Quit is ours and only calls it
    /// when nothing is at risk.
    static AT_RISK: AtomicBool = AtomicBool::new(false);

    pub(crate) fn set_at_risk(yes: bool) {
        AT_RISK.store(yes, Ordering::SeqCst);
    }

    /// Wakes an idle egui so the click is handled at once.
    static CTX: OnceLock<egui::Context> = OnceLock::new();

    fn picked(what: u8) {
        PICK.store(what, Ordering::SeqCst);
        if let Some(ctx) = CTX.get() {
            ctx.request_repaint();
        }
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements; the class has no
        // ivars and no Drop, and is only made on the main thread.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "DBreakAppMenuTarget"]
        struct Target;

        unsafe impl NSObjectProtocol for Target {}

        impl Target {
            // SAFETY: the signature matches an NSMenuItem action
            // (`- (void)x:(id)sender`).
            #[unsafe(method(dbreakAbout:))]
            fn about(&self, _sender: Option<&AnyObject>) {
                picked(ABOUT);
            }

            // SAFETY: as above.
            #[unsafe(method(dbreakCheckUpdates:))]
            fn check_updates(&self, _sender: Option<&AnyObject>) {
                picked(UPDATES);
            }

            // SAFETY: as above.
            #[unsafe(method(dbreakQuit:))]
            fn quit(&self, sender: Option<&AnyObject>) {
                let app = NSApplication::sharedApplication(self.mtm());
                if !AT_RISK.load(Ordering::SeqCst) {
                    app.terminate(sender);
                    return;
                }
                // The question needs a window that is drawn.
                for w in app.windows() {
                    if w.isMiniaturized() {
                        w.deminiaturize(None);
                    }
                }
                picked(QUIT);
            }
        }
    );

    /// Installs the menu items on the first frame that has a menu bar, then
    /// returns the click (if any) since the last frame.
    pub(crate) fn poll(ctx: &egui::Context) -> Option<MenuPick> {
        if !INSTALLED.load(Ordering::SeqCst) {
            // eframe calls `ui` on the main thread; elsewhere, skip quietly.
            let mtm = MainThreadMarker::new()?;
            if install(mtm) {
                let _ = CTX.set(ctx.clone());
                INSTALLED.store(true, Ordering::SeqCst);
            }
        }
        match PICK.swap(NONE, Ordering::SeqCst) {
            ABOUT => Some(MenuPick::About),
            UPDATES => Some(MenuPick::CheckUpdates),
            QUIT => Some(MenuPick::Quit),
            _ => None,
        }
    }

    /// `false` while winit has not built its menu yet (tried again next frame).
    fn install(mtm: MainThreadMarker) -> bool {
        let app = NSApplication::sharedApplication(mtm);
        let Some(app_menu) = app
            .mainMenu()
            // An empty menu would raise on index 0.
            .and_then(|m| (m.numberOfItems() > 0).then(|| m.itemAtIndex(0))?)
            .and_then(|i| i.submenu())
        else {
            return false;
        };
        // SAFETY: plain `[[Target alloc] init]`; NSObject's init takes nothing.
        let target: Retained<Target> = unsafe { msg_send![Target::alloc(mtm), init] };

        let about_at = find(&app_menu, sel!(orderFrontStandardAboutPanel:));
        let about_at = match about_at {
            Some(i) => {
                if let Some(item) = app_menu.itemAtIndex(i) {
                    item.setTitle(&NSString::from_str("About DBreak"));
                    // SAFETY: Target answers `dbreakAbout:`; it is kept alive
                    // for the whole process below (a menu holds targets weakly).
                    unsafe {
                        item.setTarget(Some(&target));
                        item.setAction(Some(sel!(dbreakAbout:)));
                    }
                }
                i
            }
            None => {
                let item = new_item(mtm, "About DBreak", sel!(dbreakAbout:), &target);
                app_menu.insertItem_atIndex(&item, 0);
                0
            }
        };
        let updates = new_item(
            mtm,
            "Check for Updates…",
            sel!(dbreakCheckUpdates:),
            &target,
        );
        app_menu.insertItem_atIndex(&updates, about_at + 1);

        if let Some(item) = find(&app_menu, sel!(terminate:)).and_then(|i| app_menu.itemAtIndex(i))
        {
            // SAFETY: Target answers `dbreakQuit:` and lives as long as the
            // process (below). ⌘Q stays on the item.
            unsafe {
                item.setTarget(Some(&target));
                item.setAction(Some(sel!(dbreakQuit:)));
            }
        }

        // "Hide dbreak" / "Quit dbreak": winit uses the executable's name.
        for i in 0..app_menu.numberOfItems() {
            if let Some(item) = app_menu.itemAtIndex(i) {
                let title = item.title().to_string();
                if title.contains("dbreak") {
                    item.setTitle(&NSString::from_str(&title.replace("dbreak", "DBreak")));
                }
            }
        }
        // One target per process, alive until exit.
        std::mem::forget(target);
        true
    }

    fn find(menu: &NSMenu, action: Sel) -> Option<isize> {
        (0..menu.numberOfItems())
            .find(|&i| menu.itemAtIndex(i).and_then(|it| it.action()) == Some(action))
    }

    fn new_item(
        mtm: MainThreadMarker,
        title: &str,
        action: Sel,
        target: &Target,
    ) -> Retained<NSMenuItem> {
        // SAFETY: `action` is one Target answers; no key equivalent, so the
        // menu never takes a shortcut away from egui.
        unsafe {
            let item = NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str(title),
                Some(action),
                &NSString::from_str(""),
            );
            item.setTarget(Some(target));
            item
        }
    }
}
