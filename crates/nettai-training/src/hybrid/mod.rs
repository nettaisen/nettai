//! Hybrid Simulator + Neural Network AI (`nettai-hybrid-ai`).
//!
//! Architecture:
//! - The battle engine handles exact physics/hitboxes (cloned-`Battle` rollouts),
//!   exact input-protocol discovery (`dimmed_key_reads` & held-A commands), and
//!   exact direct `ScreenChoice` legality.
//! - A stateless multi-head neural network ([`net::HybridNet`]) replaces all
//!   hand-tuned scoring/tactical heuristics:
//!   - `value`: win expectation in `[-1, 1]` used to evaluate rollout leaves;
//!   - `hp_delta`: auxiliary short-horizon net HP trade (training signal);
//!   - `fight`: 20-action fight policy prior;
//!   - `opp`: 20-action opponent move predictor;
//!   - `screen`: 17-action direct custom-screen choice policy (12 slot pointers + 5 form entries).

pub mod collector;
pub mod net;
pub mod observe;
pub mod search;
pub mod spec;
pub mod viz;

#[cfg(feature = "live")]
pub mod ai;
