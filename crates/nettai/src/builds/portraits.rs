//! The Legacy Collection's art of the navis and their forms (the content's `portraits.toml` says which picture is whose), at the size
//! and in the shape a place shows it. Where the game wasn't loaded from the collection installed there is none, and the
//! game's own faces are shown.
//!
//! A picture is unpacked the first time it is asked for, on a thread of its own where it is known before
//! ([`Portraits::want`]), and what its places show of it is kept.

use crate::builds::pictures::DARK_MEGAMAN;
use nettai_content::portraits::{EyeColor, Head, Picture, Plate, PlateKind, Portrait, Shown, FACE};
use nettai_extract::gallery::Gallery;
use nettai_render::chip_pictures::ChipPictures;
use nettai_render::figures::{self, Drawn, Headed, Shape};
use nettai_render::pictures::Image;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// How far from its top a chip's picture is cut where its place is wider.
const CHIP_FOCUS: f32 = 0.12;

/// How far down a chip's picture the dimming band's part of it is, where the table doesn't say.
const DIMMING_FOCUS: f32 = 0.35;

/// Large, a picture is shown without this part of its width at each side, one in so many: some have a frame's round
/// corners.
const FRAME: u32 = 24;

/// How many times as tall as its head a whole figure's place is, but for a face's.
const FIGURE: f32 = 1.6;

/// How many times as wide as it is tall a figure's place is at most.
const WIDEST: u32 = 5;

/// Whose picture: a navi's or a form's, by its key in its game; a form's alternate (EXE5's Chaos Unison); or a button's of the custom screen, by its name and then
/// the form or the version it is drawn for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Whose<'a> {
    /// A navi has one picture, which every place shows its part of.
    Navi(&'a str),
    /// The navi's head, for a small place.
    NaviFace(&'a str),
    Form(&'a str),
    /// The form's head, for a small place.
    Face(&'a str),
    Alternate(&'a str),
    /// Its head.
    AlternateFace(&'a str),
    Button(&'a str, &'a str),
    /// The whole form, as a match's result has it.
    MemberForm(&'a str),
    /// The head of a form, or of a navi with a picture for it, on an HP plate.
    Plate(&'a str),
    /// That of a form's alternate.
    AlternatePlate(&'a str),
}

/// A picture's part that is shown, before it is cut to a place.
enum Source {
    Scene { image: Arc<Image>, focus: f32 },
    /// As tall as its place, and its middle its place's; in a place taller than it is wide, which has no room for all of
    /// it, its face is, `face` pixels right of the middle.
    Figure { image: Image, ground: u32, face: i32 },
    /// All there is of it, and the color it is on where its place has none.
    Whole { headed: Headed, ground: u32 },
}

type Slot = Arc<OnceLock<Option<Source>>>;

/// One of the pictures to unpack ahead ([`Portraits::want`]).
type Unpack = Box<dyn Fn(&Portraits) + Send + Sync>;

/// A game's portraits.
pub struct Portraits {
    /// The game's pack, whose files some of the pictures are.
    pack: PathBuf,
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
        Portraits { pack: game.dir.join(&game.name), table, gallery: game.gallery.clone(), illustrations: game.graphics.collection.illustrations.clone(), chips: game.chip_pictures.clone(), sources: Default::default(), unpacked: Default::default() }
    }

    fn entry(&self, whose: Whose) -> Option<&Portrait> {
        match whose {
            Whose::Navi(key) | Whose::NaviFace(key) => self.table.navis.get(key),
            Whose::Form(key) | Whose::Face(key) | Whose::MemberForm(key) => self.table.forms.get(key),
            Whose::Alternate(key) | Whose::AlternateFace(key) | Whose::AlternatePlate(key) => self.table.alternates.get(key),
            Whose::Button(name, version) => self.table.buttons.get(name)?.get(version),
            Whose::Plate(key) => self.table.forms.get(key).or_else(|| self.table.navis.get(key)),
        }
    }

    /// What a list of forms under its own heading (Crosses, Souls) calls the form `of` in language `lang`; none: its name.
    pub fn listed_name(&self, of: Whose, lang: &str) -> Option<&str> {
        self.entry(of)?.name.get(lang).map(String::as_str)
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
            Source::Whole { headed, ground } => {
                // (A figure's card has the name over its foot.)
                let (share, above) = if let Whose::NaviFace(_) = whose { (1.0 / FACE, 0.03) } else { (1.0 / FIGURE, 0.08) };
                figures::about(headed, share, above, *ground, shape)
            }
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
            let Source::Whole { headed, .. } = source else { return None };
            Some(figures::bust(headed, 1.0 / FACE, tint, width.max(1), height.max(1)))
        })?
    }

    /// `front` whole before its partners, `behind`, in its player's half of the window (`figures::half`), its head at
    /// `spot`; none: it has no whole picture.
    pub(super) fn half(&self, front: Whose, behind: &[Whose], spot: figures::Spot, tint: u32, width: u32, height: u32) -> Option<Image> {
        self.before(front, behind, |headed, behind, _| figures::half(headed, spot, behind, tint, width.max(1), height.max(1)))
    }

    /// `front` whole on its own color, before its build's partners, `behind`, as the build's overview has it
    /// (`figures::sheet`); none: it has no whole picture.
    pub(super) fn sheet(&self, front: Whose, behind: &[Whose], width: u32, height: u32) -> Option<Image> {
        self.before(front, behind, |headed, behind, ground| figures::sheet(headed, behind, ground, width.max(1), height.max(1)))
    }

    /// `front` whole, before its party's others, `behind` (`figures::party`), in shades of `tint` on a dark one
    /// (none: of its own color, on that);
    /// none: it has no whole picture.
    pub(super) fn party(&self, front: Whose, behind: &[Whose], beside: bool, tint: Option<u32>, width: u32, height: u32) -> Option<Image> {
        self.before(front, behind, |headed, behind, ground| {
            let colors = tint.map_or((ground, ground), |tint| (tint, figures::shade(tint)));
            figures::party(headed, behind, beside, colors, width.max(1), height.max(1))
        })
    }

    /// What `draw` makes of `front`'s figure, the figures of `behind` (those that have none are left out) and `front`'s own
    /// color.
    fn before(&self, front: Whose, behind: &[Whose], draw: impl FnOnce(&Headed, &[&Headed], u32) -> Image) -> Option<Image> {
        self.with(front, |front| {
            let Source::Whole { headed, ground } = front else { return None };
            let slots: Vec<Slot> = behind.iter().map(|&whose| self.slot(whose)).collect::<Option<_>>()?;
            let behind: Vec<&Headed> = slots.iter().filter_map(|s| if let Some(Some(Source::Whole { headed, .. })) = s.get() { Some(headed) } else { None }).collect();
            Some(draw(headed, &behind, *ground))
        })?
    }

    /// The head of navi or form `key` for an HP plate, `width` by `height` pixels, looking right and gone at its inner end;
    /// in the colors of the emotion `mood` (its name in the game's rules), as the game's emotion window has them. None: the
    /// collection has none that can be cut out. `alternate`: a form's, whose picture is the form's the other way round.
    pub fn plate(&self, key: &str, alternate: bool, mood: &str, width: u32, height: u32) -> Option<Image> {
        let none = Plate::default();
        let own = self.table.plates.get(key).unwrap_or(&none);
        let whose = if alternate { Whose::AlternatePlate(key) } else if own.picture.is_none() && self.table.navis.contains_key(key) { Whose::Navi(key) } else { Whose::Plate(key) };
        let smoke = self.table.navis.get(key).is_some_and(|n| matches!(n.shown, Shown::Whole { smoke: true, .. }));
        let zoom = own.zoom.unwrap_or(1.0);
        self.with(whose, |source| {
            let Source::Whole { headed, .. } = source else { return None };
            let mut head = figures::plate(headed, zoom);
            if own.kind == PlateKind::Black {
                head = figures::on_black(&head);
            }
            if smoke {
                head = figures::unsmoked(&head);
            }
            if own.mirrored != alternate {
                head = figures::mirrored(&head);
            }
            head = match mood {
                // (All but the eyes.)
                "full_synchro" => {
                    let (color, at) = own.eyes.as_ref().map_or((EyeColor::Any, &[][..]), |e| (e.color, &e.at[..]));
                    figures::ramped(&head, figures::BLUES, at, |rgb| is_eye(color, rgb))
                }
                "worn_out" => figures::ramped(&head, figures::ORANGES, &[], |_| false),
                "angry" => figures::shaded(&head, [255.0, 120.0, 84.0], 0.75),
                "worried" => figures::shaded(&head, [150.0, 170.0, 120.0], 0.7),
                "critical" => figures::ramped(&head, figures::PINKS, &[], |_| false),
                "tired" => figures::shaded(&head, [190.0, 140.0, 104.0], 0.75),
                // (A dark MegaMan has art of his own.)
                "evil" if Whose::Navi(key) != DARK_MEGAMAN => figures::evil(&head),
                _ => head,
            };
            Some(figures::faded(&nettai_render::chip_pictures::scaled(&head, width.max(1) as usize, height.max(1) as usize), true))
        })?
    }

    /// Whether all that [`Portraits::want`] unpacks is: what is asked for before then may take the asker a while.
    pub fn unpacked(&self) -> bool {
        self.gallery.is_none() || self.unpacked.load(Ordering::Acquire)
    }

    /// Unpack every form's and button's picture, those of `navis` and the elements' icons on threads of their own,
    /// before they are shown.
    pub fn want(self: &Arc<Self>, navis: Vec<String>) {
        if self.gallery.is_none() {
            return;
        }
        // (Each a picture's, whole and its head: opened once for both.)
        let table = &self.table;
        // (A preset's, or a dark MegaMan's, among them.)
        let navis: BTreeSet<String> = navis.into_iter().chain(table.navis.keys().cloned()).collect();
        let mut work: Vec<Unpack> = navis.into_iter().map(|navi| Box::new(move |p: &Portraits| _ = p.has(Whose::Navi(&navi))) as Unpack).collect();
        work.extend(table.forms.keys().cloned().map(|form| Box::new(move |p: &Portraits| p.has_all(&[Whose::Form(&form), Whose::Face(&form), Whose::Plate(&form)])) as Unpack));
        work.extend(table.alternates.keys().cloned().map(|form| Box::new(move |p: &Portraits| p.has_all(&[Whose::Alternate(&form), Whose::AlternateFace(&form), Whose::AlternatePlate(&form)])) as Unpack));
        work.extend(table.plates.iter().filter(|(_, plate)| plate.picture.is_some()).map(|(key, _)| {
            let key = key.clone();
            Box::new(move |p: &Portraits| _ = p.has(Whose::Plate(&key))) as Unpack
        }));
        for (button, versions) in &table.buttons {
            work.extend(versions.keys().cloned().map(|version| {
                let button = button.clone();
                Box::new(move |p: &Portraits| _ = p.has(Whose::Button(&button, &version))) as Unpack
            }));
        }
        work.push(Box::new(|p| if let Some(chips) = &p.chips { chips.unpack_elements() }));
        // (On most of the machine's cores: a loading screen waits for it.)
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get().saturating_sub(2)).clamp(1, 8);
        let (left, work) = (Arc::new(AtomicUsize::new(work.len())), Arc::new((AtomicUsize::new(0), work)));
        for _ in 0..threads {
            let (portraits, work, left) = (self.clone(), work.clone(), left.clone());
            let unpack = move || {
                while let Some(one) = work.1.get(work.0.fetch_add(1, Ordering::Relaxed)) {
                    one(&portraits);
                    if left.fetch_sub(1, Ordering::AcqRel) == 1 {
                        portraits.unpacked.store(true, Ordering::Release);
                    }
                }
            };
            if let Err(why) = nettai_threads::spawn("portraits", unpack) {
                log::warn!("unpacking the portraits: {why}");
                // (Each is unpacked as it is asked for.)
                self.unpacked.store(true, Ordering::Release);
            }
        }
    }

    /// Unpack what is shown of one form's picture, which is one file: opened, and its figure cut out, once.
    fn has_all(&self, of: &[Whose]) {
        let Some(gallery) = &self.gallery else { return };
        let Some((entry, image)) = of.first().and_then(|&form| self.entry(form)).and_then(|entry| Some((entry, self.picture(gallery, &entry.picture)?))) else { return };
        let figure = std::cell::OnceCell::new();
        for &whose in of {
            let own = matches!(whose, Whose::Plate(key) if self.table.plates.get(key).is_some_and(|p| p.picture.is_some()));
            if !own {
                self.empty_slot(whose).get_or_init(|| self.shown(whose, entry, &image, &figure));
            }
        }
    }

    fn with<T>(&self, whose: Whose, then: impl FnOnce(&Source) -> T) -> Option<T> {
        self.slot(whose)?.get()?.as_ref().map(then)
    }

    /// Where `whose` is kept, unpacked.
    fn slot(&self, whose: Whose) -> Option<Slot> {
        let gallery = self.gallery.as_ref()?;
        let slot = self.empty_slot(whose);
        slot.get_or_init(|| self.source(gallery, whose));
        Some(slot)
    }

    /// Where `whose` is kept, unpacked or not.
    fn empty_slot(&self, whose: Whose) -> Slot {
        let whose = if let Whose::NaviFace(key) = whose { Whose::Navi(key) } else { whose };
        let mut sources = nettai_threads::lock(&self.sources).unwrap_or_else(|e| e.into_inner());
        sources.entry(format!("{whose:?}")).or_default().clone()
    }

    /// The collection's picture, or the pack's, whole.
    fn picture(&self, gallery: &Gallery, picture: &Picture) -> Option<Image> {
        let file = match picture {
            Picture::Numbered { set, number } => gallery.picture(*self.illustrations.get(set)?, *number)?,
            Picture::File { file } => nettai_files::read(self.pack.join(file)).map_err(|e| e.to_string()),
        };
        file.and_then(|f| nettai_extract::chip_art::whole(&f)).map_err(|why| log::warn!("{picture:?}: {why}")).ok()
    }

    fn source(&self, gallery: &Gallery, whose: Whose) -> Option<Source> {
        if let Whose::Plate(key) = whose
            && let Some(Plate { picture: Some(picture), head: Some(head), kind, .. }) = self.table.plates.get(key)
        {
            let image = self.picture(gallery, picture)?;
            let image = if *kind == PlateKind::Figure { figures::figure(&image, Drawn::default()) } else { image };
            return Some(Source::Whole { headed: near(&image, *head), ground: 0 });
        }
        let Some(entry) = self.entry(whose) else {
            let (Whose::Navi(key) | Whose::NaviFace(key)) = whose else { return None };
            return Some(Source::Scene { image: self.chips.as_ref()?.get(key)?.image, focus: CHIP_FOCUS });
        };
        let image = self.picture(gallery, &entry.picture)?;
        self.shown(whose, entry, &image, &Default::default())
    }

    /// What is shown of an entry's picture, `image`: its head alone, or as the entry says; `figure`: its figure, cut out
    /// where it is asked for. None: a scene, of what only a figure has.
    fn shown(&self, whose: Whose, entry: &Portrait, image: &Image, figure: &std::cell::OnceCell<Image>) -> Option<Source> {
        let cut = |solid: bool, smoke: bool| figure.get_or_init(|| figures::figure(image, Drawn { solid, smoke, white: &entry.white, paper: &entry.paper }));
        if let Whose::MemberForm(_) | Whose::Plate(_) | Whose::AlternatePlate(_) = whose {
            let Shown::Figure { ground, solid, smoke, .. } = entry.shown else { return None };
            let Head { middle, tall } = entry.face?;
            let head = Head { middle, tall: (tall as f32 / FACE) as u32 };
            let figure = cut(solid, smoke);
            return Some(Source::Whole { headed: if let Whose::Plate(_) | Whose::AlternatePlate(_) = whose { near(figure, head) } else { headed(figure, head) }, ground });
        }
        let head = entry.face.filter(|_| matches!(whose, Whose::Face(_) | Whose::AlternateFace(_)));
        Some(match entry.shown {
            Shown::Scene { .. } if let Some(Head { middle: [x, y], tall }) = head => {
                Source::Scene { image: Arc::new(figures::part(image, x - tall as i32, y - tall as i32 / 2, 2 * tall, tall)), focus: 0.5 }
            }
            Shown::Scene { r#box: [l, t, r, b], focus } => {
                let part = figures::part(image, l as i32, t as i32, r - l, b - t);
                Source::Scene { image: Arc::new(if entry.black { figures::grounded(&figures::on_black(&part), INK) } else { part }), focus }
            }
            Shown::Figure { middle, tall, ground, solid, smoke } => {
                let face = entry.face.filter(|_| head.is_none()).map_or(0, |face| face.middle[0] - middle[0]);
                let Head { middle: [x, y], tall } = head.unwrap_or(Head { middle, tall });
                let wide = WIDEST * tall;
                Source::Figure { image: figures::part(cut(solid, smoke), x - wide as i32 / 2, y - tall as i32 / 2, wide, tall), ground, face }
            }
            Shown::Whole { head, ground, solid, smoke } => Source::Whole { headed: headed(cut(solid, smoke), head), ground },
        })
    }
}

/// The ground of a figure drawn for black: a plate's, the window's `Plates.ink`.
const INK: [u8; 3] = [0x07, 0x0d, 0x20];

/// Whether a pixel in an eye's oval is the eye's, not the skin's or the helmet's beside it.
fn is_eye(color: EyeColor, [r, g, b]: [i32; 3]) -> bool {
    match color {
        EyeColor::Any => true,
        EyeColor::Green => g > r + 14 && g > b - 12,
        EyeColor::PlainGreen => g > r + 25 && g > b + 4 && r < 135,
        EyeColor::Teal => g > r + 20 && b > r + 15,
        EyeColor::Yellow => r > 140 && g > 110 && b < 130,
        EyeColor::Red => r > g + 45,
    }
}

/// A head with no more of its picture than an HP plate has.
fn near(i: &Image, Head { middle: [x, y], tall }: Head) -> Headed {
    let (wide, high) = (3 * tall as i32, 2 * tall as i32);
    Headed { image: figures::part(i, x - wide / 2, y - high / 2, wide as u32, high as u32), middle: [(wide / 2) as f32, (high / 2) as f32], tall: tall.max(1) as f32 }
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
