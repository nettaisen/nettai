//! Hybrid Simulator + Neural Network AI inference (`nettai-nn`) for nettai.
//!
//! Architecture:
//! - The battle engine handles exact physics/hitboxes (cloned-`Battle` rollouts),
//!   exact input-protocol discovery (`dimmed_key_reads` & held-A commands), and
//!   exact direct `ScreenChoice` legality.
//! - A stateless multi-head neural network ([`net::HybridNet`]) replaces all
//!   hand-tuned scoring/tactical heuristics:
//!   - `value`: win expectation in `[-1, 1]` used to evaluate rollout leaves;
//!   - `hp_delta`: auxiliary strategic leaf value head;
//!   - `v_hand`: complete-hand evaluator;
//!   - `fight`: 20-action fight policy prior;
//!   - `opp`: 20-action opponent move predictor;
//!   - `screen`: 17-action direct custom-screen choice policy (12 slot pointers + 5 form entries).
//!
//! With the `live` feature (the app's), [`ai`] is the player for live play
//! (`HybridWaitingAi`, `HybridAi`); without it nothing pulls in the frontend,
//! the renderer, or sound, so `nettai-training` and the Python bridge build
//! headlessly on a server.

/// The AI weights compatibility version (`nettai-nn`'s `Cargo.toml`): published weights in `nettaisen/nettai-ai` are keyed by its line (`major.minor`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod act;
#[cfg(feature = "live")]
pub mod ai;
pub mod names;
pub mod net;
pub mod observe;
pub mod safetensors;
pub mod search;
pub mod spec;
pub mod viz;
