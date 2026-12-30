//! The player's breath: the button that stands in for a microphone (EXE5 DS's shout, `PlayerTick::mic`). Held, it is
//! breathed in, and the longer the louder the blow comes out as it is let go: a tap is the quietest of the
//! microphone's levels, and it takes [`STEP`] ticks for each louder one. So how loud is the player's to choose, a
//! louder one for the time it takes, and what they have so far can be shown.
//!
//! It is the player's side of the input alone: only the level blown reaches the battle, for [`BLOWS`] ticks, as the
//! DS's microphone has one from its sampler till the next (every 16 frames).

use nettai_battle::PlayerTick;

/// The ticks held for each level past the first.
pub const STEP: u16 = 24;

/// The ticks a blow is heard.
const BLOWS: u8 = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Breath {
    /// The ticks it has been held (none: it isn't).
    held: Option<u16>,
    /// The level blown, and the ticks it is heard yet.
    blown: (u8, u8),
}

impl Breath {
    /// The button as it is now: held, or let go, which blows what was breathed in.
    pub fn hold(&mut self, held: bool) {
        match (held, self.held) {
            (true, None) => self.held = Some(0),
            (false, Some(_)) => {
                self.blown = (self.shown(), BLOWS);
                self.held = None;
            }
            _ => {}
        }
    }

    /// Nothing is held or blown (the battle doesn't hear the player now).
    pub fn drop(&mut self) {
        *self = Breath::default();
    }

    /// The microphone's level for the next tick.
    pub fn level(&self) -> u8 {
        if self.blown.1 > 0 { self.blown.0 } else { 0 }
    }

    /// A tick ran with that level.
    pub fn ran(&mut self) {
        self.blown.1 = self.blown.1.saturating_sub(1);
        self.held = self.held.map(|t| t.saturating_add(1));
    }

    /// The level a host shows: what would be blown now, or what is being.
    pub fn shown(&self) -> u8 {
        self.held.map_or(self.level(), |t| (1 + (t / STEP) as u8).min(PlayerTick::LOUDEST))
    }

    /// It is being blown.
    pub fn blows(&self) -> bool {
        self.held.is_none() && self.level() > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The levels heard when the button is held `ticks` ticks and let go.
    fn blown(ticks: u16) -> Vec<u8> {
        let mut b = Breath::default();
        b.hold(true);
        for _ in 0..ticks {
            assert_eq!(b.level(), 0, "nothing is heard while it is held");
            b.ran();
        }
        b.hold(false);
        let mut heard = Vec::new();
        while b.level() > 0 {
            heard.push(b.level());
            b.ran();
        }
        heard
    }

    #[test]
    fn a_longer_hold_blows_louder() {
        for (ticks, level) in [(0, 1), (STEP - 1, 1), (STEP, 2), (2 * STEP - 1, 2), (2 * STEP, 3), (600, 3)] {
            assert_eq!(blown(ticks), [level; BLOWS as usize], "held {ticks} ticks");
        }
    }

    #[test]
    fn a_dropped_breath_is_not_heard() {
        let mut b = Breath::default();
        b.hold(true);
        b.ran();
        b.drop();
        b.hold(false);
        assert_eq!((b.level(), b.shown()), (0, 0));
    }
}
