//! DBreak's built-in terminal engine (W2a), UI-free: a shell in a PTY (`portable-pty`)
//! whose output feeds a `vt100` state machine on a reader thread.
//!
//! - [`state`]: the parser hooks, [`state::TermState`] snapshots and text of
//!   a selection — pure, tested by feeding byte sequences.
//! - [`input`]: keys → the bytes a terminal sends — pure, tested.
//! - [`pty`]: [`pty::Terminal`], the live session (spawn, write, resize,
//!   snapshot, kill on drop).

pub mod input;
pub mod pty;
pub mod state;

pub use pty::{SpawnError, SpawnOptions, Terminal};
pub use state::{Color, TermCell, TermState};
