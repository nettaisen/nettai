//! The system's side of the transport, one module chosen here as `system`:
//! [`native`] (the desktop's and a phone's) or [`web`] (a browser's). Each has
//! `direct` (direct connect, which a browser hasn't) and the randomness. (The
//! connections themselves are deacy's on both.)

#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod native;
#[cfg(target_arch = "wasm32")]
pub(crate) mod web;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use native as system;
#[cfg(target_arch = "wasm32")]
pub(crate) use web as system;
