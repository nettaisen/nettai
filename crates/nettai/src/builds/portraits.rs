//! The Legacy Collection's art of the navis and their forms (`portraits.toml` says which picture is whose), at the size
//! and in the shape a place shows it. Where the game wasn't loaded from the collection installed there is none, and the
//! game's own faces are shown.
//!
//! A picture is unpacked the first time it is asked for, on a thread of its own where it is known before
//! ([`Portraits::want`]), and what its places show of it is kept.

use nettai_extract::gallery::Gallery;
use nettai_render::chip_pictures::ChipPictures;
use nettai_render::figures::{self, Shape};
use nettai_render::pictures::Image;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

/// How far from its top a chip's picture is cut where its place is wider.
const CHIP_FOCUS: f32 = 0.12;

/// How many times as wide as it is tall a figure's place is at most.
const WIDEST: u32 = 4;

/// Whose picture: a navi's or a form's, by its key in its game; a form's alternate (EXE5's Chaos Unison); or a button's of the custom screen, by its name and then
/// the version it is drawn for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Whose<'a> {
    Navi(&'a str),
    Form(&'a str),
    /// The form's head, for a small place.
    Face(&'a str),
    Alternate(&'a str),
    Button(&'a str, &'a str),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entries {
    #[serde(default)]
    navis: HashMap<String, Entry>,
    #[serde(default)]
    forms: HashMap<String, Entry>,
    #[serde(default)]
    alternates: HashMap<String, Entry>,
    #[serde(default)]
    buttons: HashMap<String, HashMap<String, Entry>>,
}

#[derive(Deserialize)]
struct Entry {
    picture: Numbered,
    #[serde(flatten)]
    shown: Shown,
    /// The closer part shown where a small face goes.
    #[serde(default)]
    face: Option<Head>,
    /// What a list of nothing but forms calls it, by language: without the word they all end in.
    #[serde(default)]
    name: HashMap<String, String>,
}

/// The middle of a head in its picture, and how many pixels are as tall as its place.
#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct Head {
    middle: [i32; 2],
    tall: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Numbered {
    set: String,
    number: usize,
}

/// How much of a picture is shown, and on what.
#[derive(Clone, Copy, Deserialize)]
#[serde(untagged)]
enum Shown {
    Scene { r#box: [u32; 4], focus: f32 },
    Figure {
        middle: [i32; 2],
        tall: u32,
        ground: u32,
        #[serde(default)]
        solid: bool,
    },
}

static ENTRIES: LazyLock<HashMap<String, Entries>> = LazyLock::new(|| toml::from_str(include_str!("portraits.toml")).expect("the portraits' table"));

fn entry(game: &str, whose: Whose) -> Option<&'static Entry> {
    let of = ENTRIES.get(game)?;
    match whose {
        Whose::Navi(key) => of.navis.get(key),
        Whose::Form(key) | Whose::Face(key) => of.forms.get(key),
        Whose::Alternate(key) => of.alternates.get(key),
        Whose::Button(name, version) => of.buttons.get(name)?.get(version),
    }
}

/// What a list of forms under its own heading (Crosses, Souls) calls form `key` in language `lang`; none: its name.
pub fn listed_name(game: &str, key: &str, lang: &str) -> Option<&'static str> {
    entry(game, Whose::Form(key))?.name.get(lang).map(String::as_str)
}

/// The color form `key`'s figure is on.
pub fn ground(game: &str, key: &str) -> Option<u32> {
    match entry(game, Whose::Form(key))?.shown {
        Shown::Figure { ground, .. } => Some(ground),
        Shown::Scene { .. } => None,
    }
}

/// A picture's part that is shown, before it is cut to a place.
enum Source {
    Scene { image: Arc<Image>, focus: f32 },
    /// As tall as its place, and its middle its place's.
    Figure { image: Image, ground: u32 },
}

type Slot = Arc<OnceLock<Option<Source>>>;

/// A game's portraits.
pub struct Portraits {
    game: String,
    gallery: Option<Arc<Gallery>>,
    chips: Option<Arc<ChipPictures>>,
    sources: Mutex<HashMap<String, Slot>>,
    /// [`Portraits::want`]'s thread is done.
    unpacked: AtomicBool,
}

impl Portraits {
    pub fn new(game: &str, gallery: Option<Arc<Gallery>>, chips: Option<Arc<ChipPictures>>) -> Portraits {
        Portraits { game: game.to_string(), gallery, chips, sources: Default::default(), unpacked: Default::default() }
    }

    /// Whether there is one.
    pub fn has(&self, whose: Whose) -> bool {
        self.with(whose, |_| ()).is_some()
    }

    /// The picture in a place of this shape.
    pub fn get(&self, whose: Whose, shape: Shape) -> Option<Image> {
        let (w, h) = (shape.width.max(1), shape.height.max(1));
        self.with(whose, |source| match source {
            Source::Scene { image, focus } => {
                // (As much of it as is the place's shape.)
                let wide = u64::from(image.width) * u64::from(h) > u64::from(image.height) * u64::from(w);
                let (pw, ph) = if wide { ((image.height * w / h).max(1), image.height) } else { (image.width, (image.width * h / w).max(1)) };
                let top = (image.height - ph) as f32 * focus;
                figures::shaped(&figures::part(image, (image.width - pw) as i32 / 2, top as i32, pw, ph), shape)
            }
            Source::Figure { image, ground } => {
                let pw = (image.height * w / h).clamp(1, image.width);
                let shown = figures::part(image, (image.width - pw) as i32 / 2, 0, pw, image.height);
                figures::shaped(&figures::on_stripes(&shown, *ground), shape)
            }
        })
    }

    /// Whether all that [`Portraits::want`] unpacks is: what is asked for before then may take the asker a while.
    pub fn unpacked(&self) -> bool {
        self.gallery.is_none() || self.unpacked.load(Ordering::Acquire)
    }

    /// Unpack every form's and button's picture, those of `navis` and the elements' icons on a thread of their own,
    /// before they are shown.
    pub fn want(self: &Arc<Self>, navis: Vec<String>) {
        if self.gallery.is_none() {
            return;
        }
        let portraits = self.clone();
        let unpack = move || {
            for navi in &navis {
                portraits.has(Whose::Navi(navi));
            }
            if let Some(chips) = &portraits.chips {
                chips.unpack_elements();
            }
            let entries = ENTRIES.get(&portraits.game);
            for form in entries.iter().flat_map(|e| e.forms.keys()) {
                portraits.has(Whose::Form(form));
                portraits.has(Whose::Face(form));
            }
            for form in entries.iter().flat_map(|e| e.alternates.keys()) {
                portraits.has(Whose::Alternate(form));
            }
            for (button, versions) in entries.iter().flat_map(|e| &e.buttons) {
                for version in versions.keys() {
                    portraits.has(Whose::Button(button, version));
                }
            }
            portraits.unpacked.store(true, Ordering::Release);
        };
        if let Err(why) = nettai_threads::spawn("portraits", unpack) {
            log::warn!("unpacking the portraits: {why}");
            // (Each is unpacked as it is asked for.)
            self.unpacked.store(true, Ordering::Release);
        }
    }

    fn with<T>(&self, whose: Whose, then: impl FnOnce(&Source) -> T) -> Option<T> {
        let gallery = self.gallery.as_ref()?;
        let slot = {
            let mut sources = nettai_threads::lock(&self.sources).unwrap_or_else(|e| e.into_inner());
            sources.entry(format!("{whose:?}")).or_default().clone()
        };
        slot.get_or_init(|| self.source(gallery, whose)).as_ref().map(then)
    }

    fn source(&self, gallery: &Gallery, whose: Whose) -> Option<Source> {
        let Some(entry) = entry(&self.game, whose) else {
            let Whose::Navi(key) = whose else { return None };
            return Some(Source::Scene { image: self.chips.as_ref()?.get(key)?.image, focus: CHIP_FOCUS });
        };
        let Numbered { set, number } = &entry.picture;
        let file = gallery.picture(set, *number)?;
        let image = file.and_then(|f| figures::unpacked(&f)).map_err(|why| log::warn!("picture {number} of {set}: {why}")).ok()?;
        let head = entry.face.filter(|_| matches!(whose, Whose::Face(_)));
        Some(match entry.shown {
            Shown::Scene { .. } if let Some(Head { middle: [x, y], tall }) = head => {
                Source::Scene { image: Arc::new(figures::part(&image, x - tall as i32, y - tall as i32 / 2, 2 * tall, tall)), focus: 0.5 }
            }
            Shown::Scene { r#box: [l, t, r, b], focus } => Source::Scene { image: Arc::new(figures::part(&image, l as i32, t as i32, r - l, b - t)), focus },
            Shown::Figure { middle, tall, ground, solid } => {
                let Head { middle: [x, y], tall } = head.unwrap_or(Head { middle, tall });
                let wide = WIDEST * tall;
                Source::Figure { image: figures::part(&figures::figure(&image, solid), x - wide as i32 / 2, y - tall as i32 / 2, wide, tall), ground }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The table reads, and what it says of a picture can be cut out.
    #[test]
    fn every_entry_is_a_part_of_a_picture() {
        for (game, entries) in ENTRIES.iter() {
            for (key, e) in &entries.forms {
                assert!(e.face.is_some_and(|f| f.tall > 0 && f.middle.iter().all(|&m| m > 0)), "{game} {key}'s face");
            }
            for (key, e) in entries.navis.iter().chain(&entries.forms).chain(&entries.alternates).chain(entries.buttons.values().flatten()) {
                match e.shown {
                    Shown::Scene { r#box: [l, t, r, b], focus } => assert!(l < r && t < b && (0.0..=1.0).contains(&focus), "{game} {key}"),
                    Shown::Figure { middle, tall, ground, .. } => assert!(middle.iter().all(|&m| m > 0) && tall > 0 && ground <= 0xFF_FFFF, "{game} {key}"),
                }
            }
        }
    }

    /// A form is called by its list's name in a language that has one, and nothing where the table has none.
    #[test]
    fn a_listed_form_goes_by_its_short_name() {
        assert_eq!(listed_name("exe6", "tomahawk_cross", "en"), Some("Tomahawk"));
        assert_eq!(listed_name("exe5", "tomahawk_soul", "ja"), Some("トマホーク"));
        assert_eq!(listed_name("exe6", "gregar_beast", "en"), None);
    }
}
