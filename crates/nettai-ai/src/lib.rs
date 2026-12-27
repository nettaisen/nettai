//! Neural network and battle simulation (`nettai-ai`) for nettai.
//!
//! Architecture:
//! - The battle engine handles exact physics/hitboxes (cloned-`Battle` rollouts
//!   in [`sim`]), exact input-protocol discovery ([`protocol`]: `dimmed_key_reads`
//!   & held-A commands), and exact direct `CustomScreenChoice` legality.
//! - A stateless multi-head Transformer ([`net::Network`]) replaces all
//!   hand-tuned scoring/tactical heuristics:
//!   - `value`: win expectation in `[-1, 1]` used to evaluate rollout leaves;
//!   - `hp_delta`: auxiliary strategic leaf value head;
//!   - `v_hand`: complete-hand evaluator;
//!   - `fight`: 20-action fight policy prior;
//!   - `opp`: 20-action opponent move predictor;
//!   - `screen`: 17-action direct custom-screen choice policy (12 slot pointers + 5 form entries).
//!
//! With the `live` feature (the app's), [`ai`] is the player for live play
//! (`WaitingController`, `AiController`); without it nothing pulls in the frontend,
//! the renderer, or sound, so `nettai-training` and the Python bridge build
//! headlessly on a server.

/// The AI weights compatibility version (`nettai-ai`'s `Cargo.toml`): published weights in `nettaisen/nettai-ai` are keyed by its line (`major.minor`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod act;
#[cfg(feature = "live")]
pub mod ai;
pub mod dag;
pub mod names;
pub mod net;
pub mod observe;
pub mod probe;
pub mod protocol;
pub mod safetensors;
pub mod search;
pub mod sim;
pub mod spec;
pub mod viz;
