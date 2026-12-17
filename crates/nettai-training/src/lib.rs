//! Headless training and evaluation harness for `nettai-ai`: multi-threaded
//! self-play collection, duplicate-deal evaluation, procedural build
//! generation, scripted bots, and the legacy heuristic benchmark opponent.
//!
//! Pure inference and live-play integration live in [`nettai_ai`]; this crate
//! never pulls in the frontend, renderer, or sound, and is not a dependency of
//! the `nettai` app binary.

pub mod bots;
pub mod builds;
pub mod collector;
pub mod evolve_builds;
pub mod heuristic;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
