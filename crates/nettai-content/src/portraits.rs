//! A game's portraits (docs/design/battle-deck.md): `portraits.toml` in its pack's folder, which of the Legacy
//! Collection's pictures is each navi's, form's and button's, the part of it shown, and what the app's lists of forms
//! call each. The pictures are the collection's; the file only numbers them, and its comments say what its fields are.
//!
//! It is the app's alone: the battle reads none of it, and it is out of the content's hash.

use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;

/// The file in a game pack's folder.
pub const FILE: &str = "portraits.toml";

/// A game's portraits, each by the key of whose it is.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Portraits {
    /// The navis', and those of presets shown as navis.
    pub navis: HashMap<String, Portrait>,
    pub forms: HashMap<String, Portrait>,
    /// The forms' as Chaos Unison has them.
    pub alternates: HashMap<String, Portrait>,
    /// The custom screen's buttons', by name and then by the form chosen or worn, or the version, each is drawn for.
    pub buttons: HashMap<String, HashMap<String, Portrait>>,
    /// What the heads on the battle's HP plates have of their own, by the navi's or the form's key: one not here is its
    /// `navis`' or `forms`' head as it is.
    pub plates: HashMap<String, Plate>,
    /// How far down a chip's picture the part is that the dimming band shows of it, 0 to 1, by the chip's key.
    pub dimming: HashMap<String, f32>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Portrait {
    pub picture: Picture,
    #[serde(flatten)]
    pub shown: Shown,
    /// Of a figure, pixels in white parts of its own with lines about them, which would be taken for its paper.
    #[serde(default)]
    pub white: Vec<[u32; 2]>,
    /// Of a figure, pixels in the paper within it that has no lines about it.
    #[serde(default)]
    pub paper: Vec<[u32; 2]>,
    /// Of a scene, it is a figure drawn for black, which is too light without.
    #[serde(default)]
    pub black: bool,
    /// The closer part shown where a small face goes.
    #[serde(default)]
    pub face: Option<Head>,
    /// What a list of nothing but forms calls it, by language: without the word they all end in.
    #[serde(default)]
    pub name: HashMap<String, String>,
}

/// A head on an HP plate.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Plate {
    /// The picture it is in, where it isn't the entry's, and the head there as it is.
    pub picture: Option<Picture>,
    pub head: Option<Head>,
    /// What that picture is.
    pub kind: PlateKind,
    /// It looks left there: a plate's looks right.
    pub mirrored: bool,
    /// How many times as large as the others' it is.
    pub zoom: Option<f32>,
    /// Its eyes, which keep their colors in Full Synchro.
    pub eyes: Option<Eyes>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlateKind {
    /// A scene, with its ground.
    #[default]
    Scene,
    /// A figure on paper, which is cut out.
    Figure,
    /// A figure on black.
    Black,
}

/// Eyes on a plate's head: their ovals (the middle and half the width and the height) on a plate 384 by 204, and which of
/// the pixels in those are theirs.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Eyes {
    pub color: EyeColor,
    pub at: Vec<[f32; 4]>,
}

/// The colors that are an eye's, among what is about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EyeColor {
    Any,
    Green,
    /// Green, and no skin or yellow beside it.
    PlainGreen,
    Teal,
    Yellow,
    Red,
}

/// Where a picture is.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Picture {
    /// One of the collection's: its set and its number there (`nettai_extract::gallery`).
    Numbered { set: String, number: usize },
    /// A PNG file of the game's pack, by its path in the pack's folder: one the collection's second volume lacks.
    File { file: String },
}

/// The middle of a head in its picture, and how many pixels are as tall as its place (a whole figure's: as it is).
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Head {
    pub middle: [i32; 2],
    pub tall: u32,
}

/// How many times as tall as the head a form's `face` is.
pub const FACE: f32 = 1.45;

/// How much of a picture is shown, and on what.
#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum Shown {
    /// The part in `box` (left, top, right, bottom), cut to its place `focus` of the way down.
    Scene { r#box: [u32; 4], focus: f32 },
    /// A figure cut out of its paper, on stripes of the color `ground`.
    Figure {
        middle: [i32; 2],
        tall: u32,
        ground: u32,
        #[serde(default)]
        solid: bool,
        #[serde(default)]
        smoke: bool,
    },
    /// A whole figure cut out of its paper, of which each place shows its own part: as much about `head` as it has room
    /// for, on stripes of the color `ground` where the place has no color of its own.
    Whole {
        head: Head,
        ground: u32,
        #[serde(default)]
        solid: bool,
        #[serde(default)]
        smoke: bool,
    },
}

/// Parse a game's portraits (`file` names it in messages).
pub fn parse(text: &str, file: &str) -> Result<Portraits, String> {
    toml::from_str(text).map_err(|e| format!("{file}: {}", e.message()))
}

/// Game `game`'s portraits, from content folder `dir`; none where it states none.
pub fn of(dir: &Path, game: &str) -> Result<Portraits, String> {
    let path = dir.join(game).join(FILE);
    if !nettai_files::is_file(&path) {
        return Ok(Portraits::default());
    }
    let text = nettai_files::read_to_string(&path).map_err(|e| format!("reading {}: {e}", path.display()))?;
    parse(&text, &path.display().to_string())
}

/// `nettai-content check`: each game's portraits read, are parts of pictures, and those of forms are of its forms. (A
/// navi's may be a preset's.)
pub fn check_games(dir: &Path, c: &nettai_battle::Content, r: &mut crate::report::Report) {
    for game in c.scripts.games() {
        let at = format!("{game}/{FILE}");
        let portraits = match of(dir, &game) {
            Ok(portraits) => portraits,
            Err(e) => {
                r.error(at, e);
                continue;
            }
        };
        for key in portraits.forms.keys().chain(portraits.alternates.keys()) {
            if !c.defs.forms.iter().any(|f| nettai_content_api::keys::local(&f.key) == key) {
                r.error(&at, format!("no form has the key {key}"));
            }
        }
        for (key, plate) in &portraits.plates {
            let known = portraits.navis.contains_key(key) || c.defs.forms.iter().any(|f| nettai_content_api::keys::local(&f.key) == key);
            if !known {
                r.error(&at, format!("no navi here and no form has the key {key}, whose plate it is"));
            }
            if plate.picture.is_some() != plate.head.is_some() || plate.head.is_some_and(|h| h.tall == 0) {
                r.error(&at, format!("{key}: a plate's picture has a head in it"));
            }
            if plate.zoom.is_some_and(|z| !(0.5..=3.0).contains(&z)) {
                r.error(&at, format!("{key}: its zoom is not from 0.5 to 3"));
            }
        }
        for (key, focus) in &portraits.dimming {
            if !c.defs.chips.iter().any(|chip| nettai_content_api::keys::local(&chip.key) == key) {
                r.error(&at, format!("no chip has the key {key}"));
            }
            if !(0.0..=1.0).contains(focus) {
                r.error(&at, format!("{key}: its focus {focus} is not from 0 to 1"));
            }
        }
        let pictures = portraits.plates.iter().filter_map(|(key, plate)| Some((key, plate.picture.as_ref()?)));
        let own = portraits.navis.iter().chain(&portraits.forms).chain(&portraits.alternates).chain(portraits.buttons.values().flatten());
        for (key, picture) in pictures.chain(own.map(|(key, portrait)| (key, &portrait.picture))) {
            if let Picture::File { file } = picture
                && !nettai_files::is_file(&dir.join(&game).join(file))
            {
                r.error(&at, format!("{key}: there is no {game}/{file}"));
            }
        }
        let all = portraits.navis.iter().chain(&portraits.forms).chain(&portraits.alternates).chain(portraits.buttons.values().flatten());
        for (key, portrait) in all {
            if let Err(e) = portrait.check() {
                r.error(&at, format!("{key}: {e}"));
            }
        }
    }
}

impl Portrait {
    fn check(&self) -> Result<(), String> {
        let head = |h: Head| h.tall > 0 && h.middle.iter().all(|&m| m > 0);
        match self.shown {
            Shown::Scene { r#box: [l, t, r, b], .. } if l >= r || t >= b => Err(format!("its box {:?} holds nothing", [l, t, r, b])),
            Shown::Scene { focus, .. } if !(0.0..=1.0).contains(&focus) => Err(format!("its focus {focus} is not from 0 to 1")),
            Shown::Figure { middle, tall, .. } if !head(Head { middle, tall }) => Err("its middle or its height is not in a picture".into()),
            Shown::Whole { head: h, .. } if !head(h) => Err("its head's middle or height is not in a picture".into()),
            Shown::Figure { ground, .. } | Shown::Whole { ground, .. } if ground > 0xFF_FFFF => Err(format!("{ground:#x} is no color (0xRRGGBB)")),
            _ if self.face.is_some_and(|f| !head(f)) => Err("its face's middle or height is not in a picture".into()),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_portrait_is_a_part_of_a_picture() {
        let of = |shown: &str| parse(&format!("[forms]\nx = {{ picture = {{ set = \"bn6\", number = 1 }}, {shown} }}"), FILE).map(|p| p.forms["x"].check());
        assert_eq!(of("box = [1, 2, 3, 4], focus = 0.5"), Ok(Ok(())));
        assert_eq!(of("middle = [5, 5], tall = 9, ground = 0x102030, face = { middle = [5, 4], tall = 2 }"), Ok(Ok(())));
        assert_eq!(of("head = { middle = [5, 4], tall = 2 }, ground = 0x102030"), Ok(Ok(())));
        assert!(of("head = { middle = [5, 4], tall = 0 }, ground = 0x102030").unwrap().is_err());
        for wrong in ["box = [3, 2, 3, 4], focus = 0.5", "box = [1, 2, 3, 4], focus = 2.0", "middle = [5, 5], tall = 0, ground = 0", "middle = [5, 5], tall = 9, ground = 0x1000000"] {
            assert!(of(wrong).unwrap().is_err(), "{wrong}");
        }
        assert!(of("tall = 3").is_err());
        let file = parse("[navis]\nx = { picture = { file = \"portraits/x.png\" }, head = { middle = [5, 4], tall = 2 }, ground = 0 }", FILE).unwrap();
        assert_eq!(file.navis["x"].picture, Picture::File { file: "portraits/x.png".into() });
    }
}
