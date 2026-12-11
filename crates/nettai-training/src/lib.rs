//! Headless training harness for `nettai-nn`: multi-threaded self-play
//! collection, duplicate-deal evaluation, procedural build generation, and
//! scripted bots.
//!
//! Pure inference and live-play integration live in [`nettai_nn`]; this crate
//! never pulls in the frontend, renderer, or sound, and is not a dependency of
//! the `nettai` app binary.

pub mod bots;
pub mod builds;
pub mod collector;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
