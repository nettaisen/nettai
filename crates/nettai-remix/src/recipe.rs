//! What plays what: a game's recipe (its content's `remix.toml`).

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

/// How the DS game's leads play a note's echo, its quieter repeats at once after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Echoes {
    /// The note is held through them, clipped: off the beat, an 8th or a
    /// quarter is half as long, and a long note rests before the next. One
    /// longer than a bar fades out.
    Held,
    /// They're struck, much quieter than the game's.
    Quiet,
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
    /// What becomes of a note's echo, its quieter repeats (none: they stay as the game has them).
    #[serde(default)]
    pub echoes: Option<Echoes>,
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

/// The instrument a part changes to.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Later {
    /// The tick (the game's) it plays from.
    pub from: u32,
    pub instrument: Instrument,
    /// Its volume (0 to 127).
    pub level: u8,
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
    /// Parts another instrument takes over partway, by track and program.
    #[serde(default)]
    pub later: BTreeMap<String, Later>,
    /// The notes a part slides up into, by the ticks (the game's) they start at, by track and program.
    #[serde(default)]
    pub slides: BTreeMap<String, Vec<u32>>,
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

impl Recipe {
    /// Parse a game's recipe (`file` names it in messages).
    pub fn parse(text: &str, file: &str) -> Result<Recipe, String> {
        let recipe: Recipe = toml::from_str(text).map_err(|e| format!("{file}: {}", e.message()))?;
        recipe.check().map_err(|e| format!("{file}: {e}"))?;
        Ok(recipe)
    }

    /// Its songs name volumes and parts as the arranger looks them up.
    fn check(&self) -> Result<(), String> {
        let part = |name: &str| {
            let (track, program) = name.strip_prefix('t').map(|rest| rest.split_once('v').unwrap_or((rest, "0")))?;
            Some((track.parse::<u8>().ok()?, program.parse::<u8>().ok()?))
        };
        for (id, song) in &self.songs {
            if let Some(name) = song.parts.keys().find(|name| part(name).is_none()) {
                return Err(format!("song {id}: {name} is no part (t1, t1v7)"));
            }
            if let Some(name) = song.slides.keys().find(|name| !name.contains('v') || part(name).is_none()) {
                return Err(format!("song {id}: {name} is no part of a program (t1v7)"));
            }
            for (name, later) in &song.later {
                if !name.contains('v') || part(name).is_none() {
                    return Err(format!("song {id}: {name} is no part of a program (t1v7)"));
                }
                if later.level > 127 {
                    return Err(format!("song {id}: {name}'s later level {} is over 127", later.level));
                }
            }
            for (name, &level) in &song.levels {
                if name != "drums" && name != "pad" && part(name).is_none() {
                    return Err(format!("song {id}: {name} is no part, drums or pad"));
                }
                if level > 127 {
                    return Err(format!("song {id}: {name}'s level {level} is over 127"));
                }
            }
        }
        Ok(())
    }
}
