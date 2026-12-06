//! What the console and result views ask for. A view records actions while
//! it draws and the app applies them right after, at the same point in the
//! frame as before (X7): the widgets read state, the `apply_*` functions in
//! `commands.rs` change it.
//!
//! The result view's record is [`ResultOut`](super::ResultOut) (a set of
//! flags: several can fire in one frame and are applied in a fixed order).

/// Console header and editor actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ConsoleAction {
    /// "+" in the console header: a new console with its own connection.
    NewConsole,
    /// The source picker: bind the active console to data source `id`.
    BindSource(String),
    /// ⌘↩ in the editor: run the statement at the caret (or the selection).
    RunAtCaret,
}

/// The buttons of the statement-chain error panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChainAction {
    /// Skip the rest of the chain (Esc).
    Stop,
    /// Run the failed statement again.
    Retry,
    /// Go on with the next statement.
    Ignore,
    /// Go on and ignore further errors.
    IgnoreAll,
}
