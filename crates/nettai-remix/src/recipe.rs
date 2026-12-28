//! What plays what: a game's recipe (`games/<game>.toml`).

use crate::beat::Beat;
use serde::Deserialize;
use std::collections::BTreeMap;

/// What a part does in its song.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// The melody: it has a delayed copy and the lead's vibrato.
    Lead,
    /// The game's own echo of another part: it plays as one, quiet and to its side.
    Echo,
    Bass,
    /// Chords, figures and hits.
    #[default]
    Backing,
}

/// The DS instrument that plays a part.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Instrument {
    pub program: u16,
    /// Keys from the part's to the instrument's.
    #[serde(default)]
    pub shift: i8,
    #[serde(default)]
    pub role: Role,
    /// Whether a 16th struck again at once becomes one note.
    #[serde(default)]
    pub join: bool,
}

/// What a kit's key becomes.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Drum {
    /// A closed hi-hat, on its beat's side.
    Hat,
    OpenHat,
    Kick,
    Snare,
    /// A key of the DS's kit.
    #[serde(untagged)]
    Key(u8),
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Song {
    /// Ticks (the game's) before the first bar.
    #[serde(default = "lead_in")]
    pub lead_in: u32,
    /// The DS game's beat for its kind of battle, in place of its own kicks
    /// and snares (none: it keeps them).
    #[serde(default)]
    pub beat: Option<Beat>,
    /// A held pad where no other chord sounds.
    #[serde(default)]
    pub pad: bool,
    /// Instruments for this song's parts, by track (`t1`) or by track and
    /// program (`t1v7`), before the game's own.
    #[serde(default)]
    pub parts: BTreeMap<String, Instrument>,
    /// Each part's volume (0 to 127), by track and program; `drums`, `pad`.
    #[serde(default)]
    pub levels: BTreeMap<String, u8>,
}

/// The GBA games' songs start an 8th late.
fn lead_in() -> u32 {
    12
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    /// What plays each of the game's voices: `sample_68`, `square_2` (its
    /// duty), `wave_5`.
    pub voices: BTreeMap<String, Instrument>,
    /// The drum kits' keys.
    #[serde(deserialize_with = "by_number")]
    pub kit: BTreeMap<u8, Drum>,
    #[serde(deserialize_with = "by_number")]
    pub songs: BTreeMap<u16, Song>,
}

/// A table by number (TOML's keys are strings).
fn by_number<'de, D, K, V>(d: D) -> Result<BTreeMap<K, V>, D::Error>
where
    D: serde::Deserializer<'de>,
    K: std::str::FromStr + Ord,
    V: Deserialize<'de>,
{
    let named = BTreeMap::<String, V>::deserialize(d)?;
    let number = |(k, v): (String, V)| match k.parse() {
        Ok(n) => Ok((n, v)),
        Err(_) => Err(serde::de::Error::custom(format!("{k} isn't a number"))),
    };
    named.into_iter().map(number).collect()
}

const GAMES: [(&str, &str); 3] =
    [("exe4", include_str!("../games/exe4.toml")), ("exe5", include_str!("../games/exe5.toml")), ("exe6", include_str!("../games/exe6.toml"))];

impl Recipe {
    /// `game`'s, if it has one.
    pub fn of(game: &str) -> Option<Recipe> {
        let (_, text) = GAMES.iter().find(|(g, _)| *g == game)?;
        Some(toml::from_str(text).unwrap_or_else(|e| panic!("{game}'s remix recipe: {e}")))
    }
}
