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
//! What plays what is a recipe a game (`games/*.toml`). Everything heard is
//! read from the player's own ROMs: this holds no sound and no notes.
#![forbid(unsafe_code)]

mod arrange;
pub mod beat;
pub mod recipe;
mod score;

pub use arrange::{arrange, arrange_named};
pub use recipe::Recipe;

use sdat::{Archive, Bank, Error, Sequence, ds_file};
use std::collections::HashMap;
use std::sync::Arc;

/// Where the DS game keeps its sound.
const ARCHIVE: &str = "data/rom/ds/sound_data.sdat";
/// Its game code, less the letter of its region.
const CODE: &[u8] = b"A5T";
/// Its virus battle theme: the sequence whose bank its battle music plays on.
const VIRUS_BATTLE: u16 = 21;

/// The sound archive of Rockman EXE 5 DS's ROM (Japan's or the US's): all of it
/// that [`Remixer::new`] reads.
pub fn sound_archive(rom: &[u8]) -> Result<&[u8], Error> {
    if rom.get(0xC..0xF) != Some(CODE) {
        return Err(Error("not a ROM of Rockman EXE 5 DS"));
    }
    ds_file(rom, ARCHIVE)
}

/// The DS game's battle music's instruments.
pub struct Remixer {
    bank: Arc<Bank>,
}

/// A game's songs as the DS plays them.
#[derive(Clone, Debug)]
pub struct Remixes {
    pub bank: Arc<Bank>,
    /// By their numbers in the game's song table.
    pub songs: HashMap<u16, Arc<Sequence>>,
}

impl Remixer {
    /// From the DS game's sound archive ([`sound_archive`]).
    pub fn new(archive: &[u8]) -> Result<Remixer, Error> {
        let archive = Archive::new(archive)?;
        let bank = archive.bank(archive.seq_info(VIRUS_BATTLE)?.bank)?;
        Ok(Remixer { bank: Arc::new(bank) })
    }

    /// The songs of `game` (its id: `exe6`) it has a recipe for, from its
    /// `sound`. None for a game without a recipe.
    pub fn remix(&self, game: &str, sound: &m4a::SoundBank) -> Remixes {
        Recipe::of(game).map_or_else(|| Remixes { bank: self.bank.clone(), songs: HashMap::new() }, |recipe| self.remix_by(&recipe, sound))
    }

    /// The songs of `recipe`, from its game's `sound`.
    pub fn remix_by(&self, recipe: &Recipe, sound: &m4a::SoundBank) -> Remixes {
        let song = |&id: &u16| Some((id, Arc::new(arrange(recipe, id, sound)?)));
        Remixes { bank: self.bank.clone(), songs: recipe.songs.keys().filter_map(song).collect() }
    }
}

#[cfg(test)]
mod tests;
