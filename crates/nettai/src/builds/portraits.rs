//! The Legacy Collection's art of the navis and their forms (the content's `portraits.toml` says which picture is whose), at the size
//! and in the shape a place shows it. Where the game wasn't loaded from the collection installed there is none, and the
//! game's own faces are shown.
//!
//! A picture is unpacked the first time it is asked for, on a thread of its own where it is known before
//! ([`Portraits::want`]), and what its places show of it is kept.

use nettai_content::portraits::{Cutout, Head, Numbered, Portrait, Shown, FACE};
use nettai_extract::gallery::Gallery;
use nettai_render::chip_pictures::ChipPictures;
use nettai_render::figures::{self, Drawn, Headed, Shape};
use nettai_render::pictures::Image;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// How far from its top a chip's picture is cut where its place is wider.
const CHIP_FOCUS: f32 = 0.12;

/// How far down a chip's picture the dimming band's part of it is, where the table doesn't say.
const DIMMING_FOCUS: f32 = 0.35;

/// Large, a picture is shown without this part of its width at each side, one in so many: some have a frame's round
/// corners.
const FRAME: u32 = 24;

/// How many times as wide as it is tall a figure's place is at most.
const WIDEST: u32 = 5;

/// Whose picture: a navi's or a form's, by its key in its game; a form's alternate (EXE5's Chaos Unison); or a button's of the custom screen, by its name and then
/// the form or the version it is drawn for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Whose<'a> {
    Navi(&'a str),
    Form(&'a str),
    /// The form's head, for a small place.
    Face(&'a str),
    Alternate(&'a str),
    /// Its head.
    AlternateFace(&'a str),
    Button(&'a str, &'a str),
    /// The whole navi, as the battle's banners and a match's result have it.
    Member(&'a str),
    /// The whole form.
    MemberForm(&'a str),
}

/// A picture's part that is shown, before it is cut to a place.
enum Source {
    Scene { image: Arc<Image>, focus: f32 },
    /// As tall as its place, and its middle its place's; in a place taller than it is wide, which has no room for all of
    /// it, its face is, `face` pixels right of the middle.
    Figure { image: Image, ground: u32, face: i32 },
    Whole(Headed),
}

type Slot = Arc<OnceLock<Option<Source>>>;

/// A game's portraits.
pub struct Portraits {
    /// Which picture is whose.
    table: nettai_content::portraits::Portraits,
    gallery: Option<Arc<Gallery>>,
    /// The groups of its illustrations, by the names the table calls them (the recipe's).
    illustrations: BTreeMap<String, u32>,
    chips: Option<Arc<ChipPictures>>,
    sources: Mutex<HashMap<String, Slot>>,
    /// [`Portraits::want`]'s thread is done.
    unpacked: AtomicBool,
}

impl Portraits {
    pub fn new(game: &nettai_frontend::game::Game) -> Portraits {
        let table = nettai_content::portraits::of(&game.dir, &game.name).unwrap_or_else(|why| {
            log::warn!("{}'s portraits: {why}", game.name);
            Default::default()
        });
        Portraits { table, gallery: game.gallery.clone(), illustrations: game.graphics.collection.illustrations.clone(), chips: game.chip_pictures.clone(), sources: Default::default(), unpacked: Default::default() }
    }

    fn entry(&self, whose: Whose) -> Option<&Portrait> {
        match whose {
            Whose::Navi(key) => self.table.navis.get(key),
            Whose::Form(key) | Whose::Face(key) | Whose::MemberForm(key) => self.table.forms.get(key),
            Whose::Alternate(key) | Whose::AlternateFace(key) => self.table.alternates.get(key),
            Whose::Button(name, version) => self.table.buttons.get(name)?.get(version),
            Whose::Member(_) => None,
        }
    }

    /// What a list of forms under its own heading (Crosses, Souls) calls form `key` in language `lang`; none: its name.
    pub fn listed_name(&self, key: &str, lang: &str) -> Option<&str> {
        self.entry(Whose::Form(key))?.name.get(lang).map(String::as_str)
    }

    /// The color form `key`'s figure is on.
    pub fn ground(&self, key: &str) -> Option<u32> {
        match self.entry(Whose::Form(key))?.shown {
            Shown::Figure { ground, .. } => Some(ground),
            Shown::Scene { .. } => None,
        }
    }

    /// How far down chip `key`'s picture the part the dimming band shows is, 0 to 1.
    pub fn dimming_focus(&self, key: &str) -> f32 {
        self.table.dimming.get(key).copied().unwrap_or(DIMMING_FOCUS)
    }

    /// Whether there is one.
    pub fn has(&self, whose: Whose) -> bool {
        self.with(whose, |_| ()).is_some()
    }

    /// The picture in a place of this shape.
    pub fn get(&self, whose: Whose, shape: Shape) -> Option<Image> {
        self.placed(whose, shape, None, 0)
    }

    /// The picture large, filling a side of the window.
    pub fn large(&self, whose: Whose, shape: Shape) -> Option<Image> {
        self.placed(whose, shape, None, FRAME)
    }

    /// The picture on a band across the window: a form's head, and of a navi's the part a dimming chip's band shows.
    pub fn band(&self, whose: Whose, shape: Shape) -> Option<Image> {
        match whose {
            Whose::Form(key) => self.get(Whose::Face(key), shape),
            Whose::Navi(key) => self.placed(whose, shape, Some(self.dimming_focus(key)), FRAME),
            _ => self.get(whose, shape),
        }
    }

    /// `focus`: how far down a scene the part shown is; none: as its entry says. `within`: how much of its width is left
    /// out at each side, one part in so many (0: none).
    fn placed(&self, whose: Whose, shape: Shape, focus: Option<f32>, within: u32) -> Option<Image> {
        let (w, h) = (shape.width.max(1), shape.height.max(1));
        self.with(whose, |source| Some(match source {
            Source::Whole(_) => return None,
            Source::Scene { image, focus: own } => {
                let edge = image.width.checked_div(within).unwrap_or(0);
                let (iw, ih) = (image.width - 2 * edge, image.height - (2 * edge).min(image.height - 1));
                // (As much of it as is the place's shape.)
                let wide = u64::from(iw) * u64::from(h) > u64::from(ih) * u64::from(w);
                let (pw, ph) = if wide { ((ih * w / h).max(1), ih) } else { (iw, (iw * h / w).clamp(1, ih)) };
                let top = edge as f32 + (ih - ph) as f32 * focus.unwrap_or(*own);
                figures::shaped(&figures::part(image, (image.width - pw) as i32 / 2, top as i32, pw, ph), shape)
            }
            Source::Figure { image, ground, face } => {
                let pw = (image.height * w / h).clamp(1, image.width);
                let aside = if h > w { *face } else { 0 };
                let shown = figures::part(image, (image.width - pw) as i32 / 2 + aside, 0, pw, image.height);
                figures::striped(&shown, *ground, shape)
            }
        }))?
    }

    /// A whole figure's head and shoulders on a band across the window, in the shade of `tint`; none: it has no whole
    /// picture.
    pub fn bust(&self, whose: Whose, tint: u32, width: u32, height: u32) -> Option<Image> {
        self.with(whose, |source| {
            let Source::Whole(headed) = source else { return None };
            Some(figures::bust(headed, 1.0 / FACE, tint, width.max(1), height.max(1)))
        })?
    }

    /// A whole figure alone (`figures::alone`), its head at `spot`; none: it has no whole picture.
    pub fn alone(&self, whose: Whose, spot: ([f32; 2], f32), tint: u32, width: u32, height: u32) -> Option<Image> {
        self.with(whose, |source| {
            let Source::Whole(headed) = source else { return None };
            Some(figures::alone(headed, spot, tint, width.max(1), height.max(1)))
        })?
    }

    /// `front` whole, before its party's others, `behind` (`figures::party`), in shades of `tint`; none: it has no whole
    /// picture. Those of `behind` that have none are left out.
    pub fn party(&self, front: Whose, behind: &[Whose], beside: bool, tint: u32, width: u32, height: u32) -> Option<Image> {
        self.with(front, |front| {
            fn whole(source: &Source) -> Option<&Headed> {
                if let Source::Whole(headed) = source { Some(headed) } else { None }
            }
            let slots: Vec<Slot> = behind.iter().map(|&whose| self.slot(whose)).collect::<Option<_>>()?;
            let behind: Vec<&Headed> = slots.iter().filter_map(|s| whole(s.get()?.as_ref()?)).collect();
            Some(figures::party(whole(front)?, &behind, beside, tint, width.max(1), height.max(1)))
        })?
    }

    /// Unpack a party's whole pictures on a thread of their own.
    pub fn want_party(self: &Arc<Self>, navis: Vec<String>) {
        if self.gallery.is_none() || !navis.iter().any(|n| self.table.party.contains_key(n)) {
            return;
        }
        let portraits = self.clone();
        let unpack = move || {
            for navi in &navis {
                portraits.has(Whose::Member(navi));
            }
        };
        if let Err(why) = nettai_threads::spawn("party", unpack) {
            // (Each is unpacked as it is asked for.)
            log::warn!("unpacking a party's pictures: {why}");
        }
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
            let table = &portraits.table;
            for form in table.forms.keys() {
                portraits.has(Whose::Form(form));
                portraits.has(Whose::Face(form));
            }
            for form in table.alternates.keys() {
                portraits.has(Whose::Alternate(form));
                portraits.has(Whose::AlternateFace(form));
            }
            for (button, versions) in &table.buttons {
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
        self.slot(whose)?.get()?.as_ref().map(then)
    }

    /// Where `whose` is kept, unpacked.
    fn slot(&self, whose: Whose) -> Option<Slot> {
        let gallery = self.gallery.as_ref()?;
        let slot = {
            let mut sources = nettai_threads::lock(&self.sources).unwrap_or_else(|e| e.into_inner());
            sources.entry(format!("{whose:?}")).or_default().clone()
        };
        slot.get_or_init(|| self.source(gallery, whose));
        Some(slot)
    }

    /// The collection's picture, whole.
    fn picture(&self, gallery: &Gallery, Numbered { set, number }: &Numbered) -> Option<Image> {
        let file = gallery.picture(*self.illustrations.get(set)?, *number)?;
        file.and_then(|f| nettai_extract::chip_art::whole(&f)).map_err(|why| log::warn!("picture {number} of {set}: {why}")).ok()
    }

    fn source(&self, gallery: &Gallery, whose: Whose) -> Option<Source> {
        if let Whose::Member(key) = whose {
            let Cutout { picture, head, solid, smoke, white } = self.table.party.get(key)?;
            return Some(Source::Whole(headed(&figures::figure(&self.picture(gallery, picture)?, Drawn { solid: *solid, smoke: *smoke, white, paper: &[] }), *head)));
        }
        let Some(entry) = self.entry(whose) else {
            let Whose::Navi(key) = whose else { return None };
            return Some(Source::Scene { image: self.chips.as_ref()?.get(key)?.image, focus: CHIP_FOCUS });
        };
        let image = self.picture(gallery, &entry.picture)?;
        if let Whose::MemberForm(_) = whose {
            // (A scene is no figure.)
            let Shown::Figure { solid, smoke, .. } = entry.shown else { return None };
            let Head { middle, tall } = entry.face?;
            return Some(Source::Whole(headed(&figures::figure(&image, Drawn { solid, smoke, white: &entry.white, paper: &entry.paper }), Head { middle, tall: (tall as f32 / FACE) as u32 })));
        }
        let head = entry.face.filter(|_| matches!(whose, Whose::Face(_) | Whose::AlternateFace(_)));
        Some(match entry.shown {
            Shown::Scene { .. } if let Some(Head { middle: [x, y], tall }) = head => {
                Source::Scene { image: Arc::new(figures::part(&image, x - tall as i32, y - tall as i32 / 2, 2 * tall, tall)), focus: 0.5 }
            }
            Shown::Scene { r#box: [l, t, r, b], focus } => Source::Scene { image: Arc::new(figures::part(&image, l as i32, t as i32, r - l, b - t)), focus },
            Shown::Figure { middle, tall, ground, solid, smoke } => {
                let face = entry.face.filter(|_| head.is_none()).map_or(0, |face| face.middle[0] - middle[0]);
                let Head { middle: [x, y], tall } = head.unwrap_or(Head { middle, tall });
                let wide = WIDEST * tall;
                Source::Figure { image: figures::part(&figures::figure(&image, Drawn { solid, smoke, white: &entry.white, paper: &entry.paper }), x - wide as i32 / 2, y - tall as i32 / 2, wide, tall), ground, face }
            }
        })
    }
}

/// A cut-out figure without the clear pixels about it, and its head.
fn headed(i: &Image, Head { middle: [x, y], tall }: Head) -> Headed {
    let (mut l, mut t, mut r, mut b) = (i.width, i.height, 0, 0);
    for (at, _) in i.rgba.chunks_exact(4).enumerate().filter(|(_, p)| p[3] > 0) {
        let (x, y) = (at as u32 % i.width, at as u32 / i.width);
        (l, t, r, b) = (l.min(x), t.min(y), r.max(x + 1), b.max(y + 1));
    }
    let image = figures::part(i, l as i32, t as i32, r.saturating_sub(l).max(1), b.saturating_sub(t).max(1));
    Headed { image, middle: [x as f32 - l as f32, y as f32 - t as f32], tall: tall.max(1) as f32 }
}
