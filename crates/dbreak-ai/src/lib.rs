//! DBreak's Assistant back end (X7): the `AiProvider` trait and its job
//! thread, the Claude Messages API (SSE) and Ollama providers, the offline
//! `FakeProvider` for demos, and the schema summary sent as context.
//! Tests never call a real API (fixtures only).

mod ai;
pub use ai::*;

// The modules name these as `crate::…`.
use dbreak_core::{model, sql};
