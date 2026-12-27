//! Nintendo DS sound: a ROM's sound archive (`SDAT`: sequences, instrument
//! banks, wave archives), read into plain data ([`archive`], [`bank`],
//! [`seq`]), and a [`Player`] that plays a [`Sequence`] on a [`Bank`] as the
//! DS's sound driver does: its 192 Hz update, tempo counter, envelopes,
//! volume and pan curves, vibrato, sweep and portamento.
//!
//! The player mixes in floating point with interpolated samples and as many
//! voices as a song asks for, where the DS has 16 channels and no
//! interpolation.
#![forbid(unsafe_code)]

pub mod archive;
pub mod bank;
pub mod player;
pub mod seq;

pub use archive::{Archive, Error, SeqInfo, ds_file};
pub use bank::{Bank, Envelope, Instrument, Region, Source, Wave};
pub use player::Player;
pub use seq::{Command, Sequence, Track};

#[cfg(test)]
mod tests;
