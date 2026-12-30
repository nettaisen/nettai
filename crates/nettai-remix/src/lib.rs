//! The games' music as Rockman EXE 5 DS (Twin Leaders; Battle Network 5:
//! Double Team DS) would play it.
//!
//! That game rescored EXE5's whole soundtrack for the DS, and the virus
//! battle themes of the games before it. Here every song of a game is arranged
//! from its own notes by what that rescoring does (measured, note by note,
//! against the originals):
//!
//! - the song stays whole: its key, tempo, form and parts, note for note;
//! - each part moves to the DS instrument that plays its like there: the
//!   melody's square to the lead, the wave bass to the synth bass an octave
//!   up, a sample to the instrument whose partials are its own (a sampled
//!   chord to the same chord);
//! - the melody has a copy behind it, 30 ticks late, 10 dB down and to a side;
//! - the drums are its kit's, the hi-hats its groove of 16ths, a beat on the
//!   left and a beat on the right; a battle it has too
//!   gets its plain beat there (`beat`);
//! - the bass and the drums are in front, the melody and chords behind them;
//! - a soft pad holds the harmony where the song leaves room.
//!
//! What plays what is a recipe a game, its content's (`remix.toml`). The notes are read from the player's own ROMs; the
//! instruments are nettai's own, made to sound like the DS game's (`instruments`).
#![forbid(unsafe_code)]

mod arrange;
pub mod bank;
pub mod beat;
mod instruments;
pub mod player;
pub mod recipe;
mod score;
pub mod seq;

pub use arrange::{arrange, arrange_named};
pub use bank::Bank;
pub use player::Player;
pub use recipe::Recipe;
pub use score::TICKS;
pub use seq::Sequence;

use std::collections::HashMap;
use std::sync::Arc;

/// A game's songs as the DS plays them.
#[derive(Clone, Debug)]
pub struct Remixes {
    pub bank: Arc<Bank>,
    /// By their numbers in the game's song table.
    pub songs: HashMap<u16, Arc<Sequence>>,
}

/// The songs of `recipe`, from its game's `sound`.
pub fn remix(recipe: &Recipe, sound: &m4a::SoundBank) -> Remixes {
    let song = |&id: &u16| Some((id, Arc::new(arrange(recipe, id, sound)?)));
    Remixes { bank: instruments::bank(), songs: recipe.songs.keys().filter_map(song).collect() }
}

#[cfg(test)]
mod tests;
