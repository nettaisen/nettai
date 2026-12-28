//! The beats of the DS game's battle themes. It dropped the GBA games' busy
//! drums there for a plain one to each kind of battle.

use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Beat {
    /// A kick on every beat, no snare: the virus battles'.
    Floor,
    /// The snare off the beat: the boss's.
    Offbeat,
    /// The snare on the second and the fourth: the final's.
    Backbeat,
}

/// A hit: its 16th of the bar, and how hard.
type Hit = (u32, u8);

/// The snare's rush at a phrase's end, over its last half bar.
pub const RUSH: [Hit; 8] = [(8, 100), (9, 80), (10, 90), (11, 80), (12, 90), (13, 100), (14, 110), (15, 120)];

impl Beat {
    pub fn kick(self) -> &'static [Hit] {
        match self {
            Beat::Floor => &[(0, 127), (4, 127), (8, 127), (12, 127)],
            Beat::Offbeat => &[(0, 127), (4, 127), (8, 127), (11, 127), (13, 127)],
            Beat::Backbeat => &[(0, 127), (6, 127), (10, 100)],
        }
    }

    pub fn snare(self) -> &'static [Hit] {
        match self {
            Beat::Floor => &[],
            Beat::Offbeat => &[(2, 110), (6, 110), (10, 110), (14, 110)],
            Beat::Backbeat => &[(4, 110), (12, 110)],
        }
    }
}
