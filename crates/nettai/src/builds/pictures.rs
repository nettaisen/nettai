//! The pictures the builds' screens show of a game's definitions, from its graphics as a frame draws them
//! (`nettai_render::pictures`): a chip's icon and its picture in the chip window, a chip family's element
//! icon, a form's face (a Cross's, a soul's), a navi's, and the face a round starts a navi with. Each is made
//! the first time it is asked for, and kept.

use super::cast::{Artist, Cast, Place};
use super::portraits::{Portraits, Whose};
use crate::games::Ready;
use nettai_battle::Battle;
use nettai_battle::content::{ChipClass, ChipFamily, Recipe};
use nettai_content_api::{ChipHandle, FormHandle, NaviHandle};
use nettai_frontend::deck::Parts;
use nettai_match::build::Face;
use nettai_render::chip_pictures::{self, ChipPictures};
use nettai_render::figures::{self, Leans, Shape};
use nettai_render::graphics::GameGraphics;
use nettai_render::pictures::{self, Image};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// How many of the telops' pictures are kept: a battle's last few.
const DIMMING_KEPT: usize = 16;
/// How many redrawn pictures are kept, at the sizes they are shown.
const REDRAWN_KEPT: usize = 128;

/// How many sizes of them are made ahead at once: the folder's lines', the library's cards' and a match's builds'.
const AHEAD_KEPT: usize = 3;
/// How many are made at once, before it is waited whether the size lasts (a window being resized asks for one after
/// another), and how long.
const AHEAD_FIRST: usize = 40;
const AHEAD_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// The colors of the viewer's side and of the other's (the theme's `p1` and `p2`).
pub const MINE: u32 = 0xFF5D50;
pub const THEIRS: u32 = 0x4A93FF;
/// How much of its player's color a result's art has at its foot (`figures::poster`).
const RESULT_FOOT: f32 = 0.45;

/// The emotion a dark MegaMan starts with, and whose art is his, where the game has it.
pub(super) const DARK: &str = "evil";
pub const DARK_MEGAMAN: Whose = Whose::Navi("dark_megaman");

/// Chips' redrawn pictures at one size, being made on threads of their own. One asked for before it is made is made then,
/// or waited for where it is being made.
struct Ahead {
    width: u32,
    pictures: HashMap<ChipHandle, usize>,
    made: Arc<Vec<(String, OnceLock<Option<Image>>)>>,
    _making: Making,
}

/// The patch cards' at one size, as [`Ahead`].
struct CardsAhead {
    width: u32,
    made: Arc<Vec<(u8, OnceLock<Option<Image>>)>>,
    _making: Making,
}

/// Pictures being made on threads of their own until this is dropped.
struct Making(Arc<AtomicBool>);

impl Drop for Making {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Making {
    /// Call `make` with each of the first `count` numbers, in order.
    fn start(count: usize, make: impl Fn(usize) + Clone + Send + 'static) -> Making {
        let (dropped, next) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicUsize::new(0)));
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get().saturating_sub(2)).clamp(1, 6);
        for _ in 0..threads {
            let (make, dropped, next) = (make.clone(), dropped.clone(), next.clone());
            let work = move || {
                let mut waited = false;
                while let Some(at) = Some(next.fetch_add(1, Ordering::Relaxed)).filter(|&at| at < count) {
                    if at >= AHEAD_FIRST && !std::mem::replace(&mut waited, true) {
                        std::thread::sleep(AHEAD_WAIT);
                    }
                    if dropped.load(Ordering::Relaxed) {
                        return;
                    }
                    make(at);
                }
            };
            if let Err(why) = nettai_threads::spawn("pictures ahead", work) {
                // (Each is made as it is asked for.)
                log::warn!("making pictures ahead: {why}");
            }
        }
        Making(dropped)
    }
}

/// Patch card `number` `width` wide (its picture's own width at most); none: it has no picture.
fn printed_at(game: &nettai_frontend::game::Game, number: u8, width: u32) -> Option<Image> {
    // (The small one is 644 wide.)
    let printed = game.graphics.collection.patch_cards.get(&number.into())?;
    let printed = if width > 644 { printed.large.as_ref() } else { printed.small.as_ref() }?;
    let card = nettai_extract::chip_art::patch_card(game.gallery.as_ref()?, printed).map_err(|why| log::warn!("the picture of patch card {number}: {why}")).ok()?;
    let w = width.clamp(1, card.width);
    Some(chip_pictures::scaled(&card, w as usize, (w * card.height).div_ceil(card.width) as usize))
}

/// Whether a picture is all one color, as those of EXE6's arms are (PunchArm, NeedlArm): it shows nothing.
fn flat(i: &Image) -> bool {
    i.rgba.chunks_exact(4).all(|p| p == &i.rgba[..4])
}

/// A chip's icon twice as large in the middle of its flat picture.
fn on_flat(mut art: Image, icon: &Image) -> Image {
    let (w, h) = (icon.width * 2, icon.height * 2);
    if w > art.width || h > art.height {
        return art;
    }
    let (left, top) = ((art.width - w) / 2, (art.height - h) / 2);
    for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))) {
        let from = 4 * ((y / 2) * icon.width + x / 2) as usize;
        let to = 4 * ((top + y) * art.width + left + x) as usize;
        if icon.rgba[from + 3] != 0 {
            art.rgba[to..to + 4].copy_from_slice(&icon.rgba[from..from + 4]);
        }
    }
    art
}

/// How high a picture `width` wide is: as the game's.
fn height_of(width: u32) -> u32 {
    (width * 6 / 7).max(1)
}

/// The picture of the chip with this key `width` wide; none: it has none.
fn redrawn_at(chips: &ChipPictures, key: &str, width: u32) -> Option<Image> {
    chips.get(key).filter(|p| !flat(&p.image)).map(|p| chip_pictures::scaled(&p.image, width.max(1) as usize, height_of(width) as usize))
}

/// A game's pictures, made as they are asked for.
pub struct Pictures {
    ready: Rc<Ready>,
    graphics: Arc<GameGraphics>,
    /// What a player's large pictures are drawn with.
    artist: Artist,
    /// (None: a hidden chip's.)
    icons: RefCell<HashMap<Option<ChipHandle>, slint::Image>>,
    art: RefCell<HashMap<ChipHandle, slint::Image>>,
    pictured: RefCell<HashMap<ChipHandle, Option<ChipHandle>>>,
    /// The redrawn pictures by chip and width; the chips without one too.
    redrawn: RefCell<HashMap<(ChipHandle, u32), Option<slint::Image>>>,
    /// The latest last.
    ahead: RefCell<Vec<Ahead>>,
    /// The patch cards by number and width; those without a picture too.
    cards: RefCell<HashMap<(u8, u32), Option<slint::Image>>>,
    cards_ahead: RefCell<Vec<CardsAhead>>,
    /// The collection's art of the navis and their forms, and what was made of it, by place.
    portraits: Arc<Portraits>,
    /// The chips' on their telops, the dimming band's and the small ones', by whether redrawn, the place, and whose.
    dimming: RefCell<HashMap<(ChipHandle, bool, [u32; 3], bool), slint::Image>>,
    wanted: Cell<bool>,
    /// The Program Advances' of their parts', by the parts, whether redrawn, and the size.
    advances: RefCell<HashMap<(Parts, bool, [u32; 2]), slint::Image>>,
    placed: RefCell<HashMap<(String, Shape), Option<slint::Image>>>,
    elements: RefCell<HashMap<ChipFamily, slint::Image>>,
    /// The collection\'s, by how wide.
    redrawn_elements: RefCell<HashMap<(ChipFamily, u32), slint::Image>>,
    faces: RefCell<HashMap<FormHandle, slint::Image>>,
    navis: RefCell<HashMap<NaviHandle, slint::Image>>,
    shown: RefCell<HashMap<Face, slint::Image>>,
}

/// An RGBA picture as the window shows one (none: an empty image).
pub fn image(p: Option<Image>) -> slint::Image {
    let Some(p) = p else { return slint::Image::default() };
    let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&p.rgba, p.width, p.height);
    slint::Image::from_rgba8(buffer)
}

/// A player's cast for their half of the window, drawn wherever it is asked to be.
#[derive(Clone)]
pub struct Half {
    artist: Artist,
    cast: Cast,
    /// It is the collection's art; else the game's faces.
    redrawn: bool,
    mine: bool,
}

impl Half {
    /// The navi's head at `spot`; none: it has no art.
    pub fn drawn(&self, width: u32, height: u32, by: u32, leans: Leans, spot: figures::Spot) -> Option<Image> {
        let tint = if self.mine { MINE } else { THEIRS };
        let art = self.artist.draw(&self.cast, self.redrawn, Place::Half(spot, tint), width, height)?;
        let art = if self.mine { art } else { figures::mirrored(&art) };
        Some(figures::poster(&art, leans, by, (tint, RESULT_FOOT)))
    }

    /// A half with nobody's art.
    pub fn bare(width: u32, height: u32, by: u32, leans: Leans, mine: bool) -> Image {
        let tint = if mine { MINE } else { THEIRS };
        figures::poster(&figures::stripes(tint, width, height), leans, by, (tint, RESULT_FOOT))
    }
}

fn standing(artist: &Artist, cast: &Cast, [width, height, by]: [u32; 3], tint: u32) -> Option<Image> {
    let art = artist.draw(cast, true, Place::Overview, width, height)?;
    Some(figures::poster(&art, Leans::Right, by, (tint, 0.85)))
}

/// An art and the size it is of.
type OfSize<T> = Option<([u32; 3], T)>;

/// A build's cast ([`Pictures::standing_later`]): asked for at a size, it is what was last made (clear at first) until that
/// is made, which `arrived` then says: it is to be asked for again.
pub struct Later {
    artist: Artist,
    cast: Cast,
    tint: u32,
    arrived: Arc<AtomicBool>,
    /// One is being made. (One at a time, whatever sizes are asked for meanwhile.)
    busy: Cell<bool>,
    got: Arc<Mutex<OfSize<Option<Image>>>>,
    made: RefCell<OfSize<slint::Image>>,
}

impl Later {
    pub fn at(&self, at: [u32; 3]) -> slint::Image {
        if let Some((of, art)) = self.got.lock().unwrap().take() {
            self.busy.set(false);
            *self.made.borrow_mut() = Some((of, art.map(|art| image(Some(art))).unwrap_or_default()));
        }
        let made = self.made.borrow().clone();
        if made.as_ref().is_none_or(|(of, _)| *of != at) && !self.busy.replace(true) {
            let (artist, cast, tint, got, arrived) = (self.artist.clone(), self.cast.clone(), self.tint, self.got.clone(), self.arrived.clone());
            let work = move || {
                *got.lock().unwrap() = Some((at, standing(&artist, &cast, at, tint)));
                arrived.store(true, Ordering::Release);
            };
            if let Err(why) = nettai_threads::spawn("a build's art", work) {
                crate::errors::log("drawing a build's art", &why);
            }
        }
        // (Clear while the first is made, not empty: empty says there is no art, and a face shows in its place.)
        made.map(|(_, art)| art).unwrap_or_else(|| image(Some(Image { width: 1, height: 1, rgba: vec![0; 4] })))
    }
}

/// The game's own face of a navi: its own, else of the form it starts in; none: it has none.
pub fn game_face(graphics: &nettai_render::graphics::Graphics, content: &nettai_battle::Content, navi: NaviHandle) -> Option<Image> {
    let own = nettai_render::lookups::navi_face(graphics, content, navi, Default::default(), &mut Default::default());
    own.and_then(|(tiles, palettes, _)| pictures::image(tiles, 4, 2, palettes.first()?)).or_else(|| {
        let form = nettai_match::Side::fresh_stats(content, navi).starting_form;
        pictures::form_face(graphics, content, form)
    })
}

/// The game's face `front`, twice as large, and those of its partners, `behind`, one over the other beside it, in one
/// picture; none: it has no partners.
pub fn gathered(front: &Image, behind: &[Image]) -> Option<Image> {
    /// (Each pixel is this large: the picture is shown at any size.)
    const PIXEL: u32 = 8;
    let over = behind.len().min(2) as u32;
    if over == 0 {
        return None;
    }
    let (width, height) = (100 * PIXEL, 34 * PIXEL);
    let mut rgba = vec![0; (4 * width * height) as usize];
    let places = behind.iter().take(2).enumerate().map(|(n, i)| (i, 68, if over == 1 { 9 } else { 18 * n as u32 }, 1));
    for (i, left, top, scale) in places.chain([(front, 0, 1, 2)]) {
        for y in 0..i.height * scale * PIXEL {
            for x in 0..i.width * scale * PIXEL {
                let from = 4 * (y / (scale * PIXEL) * i.width + x / (scale * PIXEL)) as usize;
                let to = 4 * ((top * PIXEL + y) * width + left * PIXEL + x) as usize;
                rgba[to..to + 4].copy_from_slice(&i.rgba[from..from + 4]);
            }
        }
    }
    Some(Image { width, height, rgba })
}

/// What `make` makes of `key`, made once.
fn kept<K: std::hash::Hash + Eq>(map: &RefCell<HashMap<K, slint::Image>>, key: K, make: impl FnOnce() -> Option<Image>) -> slint::Image {
    if let Some(i) = map.borrow().get(&key) {
        return i.clone();
    }
    let i = image(make());
    map.borrow_mut().insert(key, i.clone());
    i
}

// (The form's own face is the tabs' to come: the NaviCust's and the cards' lists show none yet.)
impl Pictures {
    pub fn new(ready: Rc<Ready>) -> Pictures {
        let graphics = Arc::new(ready.loaded.graphics.game_graphics());
        let game = &ready.loaded.game;
        let portraits = Arc::new(Portraits::new(game));
        Pictures {
            artist: Artist { portraits: portraits.clone(), graphics: graphics.clone(), content: ready.content().clone() },
            portraits,
            dimming: Default::default(),
            wanted: Default::default(),
            advances: Default::default(),
            placed: Default::default(),
            ready,
            graphics,
            icons: Default::default(),
            art: Default::default(),
            pictured: Default::default(),
            redrawn: Default::default(),
            ahead: Default::default(),
            cards: Default::default(),
            cards_ahead: Default::default(),
            elements: Default::default(),
            redrawn_elements: Default::default(),
            faces: Default::default(),
            navis: Default::default(),
            shown: Default::default(),
        }
    }

    /// What a cast is drawn with (for one drawn on a thread of its own).
    pub fn artist(&self) -> &Artist {
        &self.artist
    }

    /// A chip's 16x16 icon.
    pub fn icon(&self, chip: ChipHandle) -> slint::Image {
        kept(&self.icons, Some(chip), || pictures::chip_icon(&self.graphics.view(), self.ready.content(), chip))
    }

    /// The game's icon of a chip it doesn't name.
    pub fn hidden_icon(&self) -> slint::Image {
        kept(&self.icons, None, || pictures::hidden_icon(&self.graphics.view()))
    }

    /// The chip whose picture is shown of `chip` (`pictures::chip_pictured`).
    fn pictured(&self, chip: ChipHandle) -> Option<ChipHandle> {
        *self.pictured.borrow_mut().entry(chip).or_insert_with(|| pictures::chip_pictured(&self.graphics.view(), self.ready.content(), chip))
    }

    /// A chip's 56x48 picture, its icon in it where it is all one color; an empty image where it has none (a Program
    /// Advance).
    pub fn art(&self, chip: ChipHandle) -> slint::Image {
        kept(&self.art, chip, || {
            let (view, content) = (self.graphics.view(), self.ready.content());
            let art = pictures::chip_art(&view, content, self.pictured(chip)?)?;
            let icon = if flat(&art) { pictures::chip_icon(&view, content, chip) } else { None };
            Some(match icon {
                Some(icon) => on_flat(art, &icon),
                None => art,
            })
        })
    }

    /// A chip's picture in the build editor's strip, 84 units wide: redrawn at `factor` display pixels a unit where it
    /// is given and the chip has one, else the game's.
    pub fn strip_art(&self, chip: ChipHandle, factor: Option<f32>) -> slint::Image {
        factor.and_then(|f| self.redrawn(chip, (84.0 * f).round() as u32)).unwrap_or_else(|| self.art(chip))
    }

    /// How far down a chip's picture the part a low place shows is, 0 to 1.
    pub fn dimming_focus(&self, chip: ChipHandle) -> f32 {
        self.portraits.dimming_focus(nettai_content_api::keys::local(&self.ready.content().defs.chip(self.pictured(chip).unwrap_or(chip)).key))
    }

    /// A chip's picture redrawn (`nettai_render::chip_pictures`), `width` display pixels wide and as high as the game's
    /// would be; none: it has none.
    pub fn redrawn(&self, chip: ChipHandle, width: u32) -> Option<slint::Image> {
        if let Some(kept) = self.redrawn.borrow().get(&(chip, width)) {
            return kept.clone();
        }
        let key = &self.ready.content().defs.chip(chip).key;
        let (w, h) = (width.max(1), height_of(width));
        // (The chip that changes the navi into a soul goes by the soul's name, and is its picture.)
        let of_its_form = || self.portrait(Whose::Form(nettai_content_api::keys::local(key)), Shape { width: w, height: h, ..Default::default() });
        let drawn = self.ahead(chip, width).unwrap_or_else(|| {
            let of = self.pictured(chip)?;
            redrawn_at(self.graphics.chip_pictures()?, nettai_content_api::keys::local(&self.ready.content().defs.chip(of).key), width)
        });
        let made = drawn.map(|p| image(Some(p))).or_else(of_its_form);
        let mut kept = self.redrawn.borrow_mut();
        if kept.len() >= REDRAWN_KEPT {
            kept.clear();
        }
        kept.insert((chip, width), made.clone());
        made
    }

    /// Make the redrawn pictures of `chips` `width` display pixels wide on threads of their own, in this order, before
    /// they are asked for.
    pub fn want_redrawn(&self, chips: &[ChipHandle], width: u32) {
        let mut ahead = self.ahead.borrow_mut();
        let Some(pictures) = self.graphics.chip_pictures().filter(|_| !ahead.iter().any(|a| a.width == width && chips.iter().all(|c| a.pictures.contains_key(c) || self.pictured(*c).is_none()))) else { return };
        let (mut of, mut made) = (HashMap::new(), Vec::<(String, OnceLock<Option<Image>>)>::new());
        for &chip in chips {
            let Some(shown) = self.pictured(chip) else { continue };
            let key = nettai_content_api::keys::local(&self.ready.content().defs.chip(shown).key);
            let at = made.iter().position(|(k, _)| k == key).unwrap_or_else(|| {
                made.push((key.to_string(), OnceLock::new()));
                made.len() - 1
            });
            of.insert(chip, at);
        }
        let made = Arc::new(made);
        let (pictures, work) = (pictures.clone(), made.clone());
        let making = Making::start(made.len(), move |at| {
            let (key, slot) = &work[at];
            slot.get_or_init(|| redrawn_at(&pictures, key, width));
        });
        if ahead.len() >= AHEAD_KEPT {
            ahead.remove(0);
        }
        ahead.push(Ahead { width, pictures: of, made, _making: making });
    }

    /// A chip's picture of those made ahead (`want_redrawn`); none: it isn't among them.
    fn ahead(&self, chip: ChipHandle, width: u32) -> Option<Option<Image>> {
        let ahead = self.ahead.borrow();
        let (key, slot) = ahead.iter().filter(|a| a.width == width).find_map(|a| Some(&a.made[*a.pictures.get(&chip)?]))?;
        let pictures = self.graphics.chip_pictures()?;
        Some(slot.get_or_init(|| redrawn_at(pictures, key, width)).clone())
    }

    /// A chip's picture on its telop, the dimming band or a small one, `width` by `height` pixels, gone into the ground at its
    /// inner end, and without `corner` of it at the bottom right; `mine`: the player's, at the left. `redrawn`: the
    /// redrawn one, where it has one. A Program Advance has those of the chips it is made of.
    pub fn telop(&self, chip: ChipHandle, redrawn: bool, [width, height, corner]: [u32; 3], mine: bool) -> slint::Image {
        let key = (chip, redrawn, [width, height, corner], mine);
        if self.dimming.borrow().len() >= DIMMING_KEPT {
            self.dimming.borrow_mut().clear();
        }
        kept(&self.dimming, key, || {
            let content = self.ready.content();
            let (w, h) = (width.max(1), height.max(1));
            let view = self.graphics.view();
            // (A Program Advance's is its card's: its chips' side by side.)
            if let Some(chips) = self.made_of(chip) {
                let whole = self.abreast(chips.into_iter(), redrawn, [w, h]);
                return Some(figures::faded(&figures::cornered(whole, corner), mine));
            }
            let of = self.pictured(chip);
            let key = nettai_content_api::keys::local(&content.defs.chip(of.unwrap_or(chip)).key);
            let drawn = of.filter(|_| redrawn).and_then(|c| view.chip_picture(&content.defs.chip(c).key));
            // (A soul's chip is its soul's art, cut to the place by its own entry.)
            let form = || self.portraits.get(Whose::Form(key), Shape { width: w, height: h, corner, ..Default::default() }).filter(|_| redrawn);
            let whole = match drawn {
                Some(p) => Some((*p.image).clone()),
                None => match form() {
                    Some(shaped) => return Some(figures::faded(&shaped, mine)),
                    None => pictures::chip_art(&view, content, of?),
                },
            }?;
            Some(figures::faded(&figures::cornered(figures::strip(&whole, w, h, self.portraits.dimming_focus(key)), corner), mine))
        })
    }

    /// A Program Advance's picture, which no game has: those of the chips it is made of, side by side in `width` by
    /// `height` pixels. `redrawn`: the redrawn ones, where they have them.
    pub fn advance(&self, parts: &Parts, redrawn: bool, [width, height]: [u32; 2]) -> slint::Image {
        if self.advances.borrow().len() >= DIMMING_KEPT {
            self.advances.borrow_mut().clear();
        }
        kept(&self.advances, (*parts, redrawn, [width, height]), || Some(self.abreast(parts.iter().flatten().copied(), redrawn, [width, height])))
    }

    /// Those chips' pictures side by side, in all of `width` by `height` pixels.
    fn abreast(&self, chips: impl Iterator<Item = ChipHandle>, redrawn: bool, [width, height]: [u32; 2]) -> Image {
        let (content, view) = (self.ready.content(), self.graphics.view());
        let whole = |chip: ChipHandle| {
            let of = self.pictured(chip)?;
            let key = &content.defs.chip(of).key;
            let drawn = view.chip_picture(key).filter(|_| redrawn).map(|p| (*p.image).clone());
            drawn.or_else(|| pictures::chip_art(&view, content, of))
        };
        let own: Vec<Image> = chips.filter_map(whole).collect();
        let of = |k: usize, w: u32, h: u32| figures::filling(&own[k], w, h);
        let (w, h) = (width.max(1), height.max(1));
        figures::abreast(own.len(), of, [w, h, h / 5, (h / 36).max(1)], 0x07_0D1C)
    }

    /// The chips a Program Advance is made of, by its recipe; none of any other chip.
    fn made_of(&self, chip: ChipHandle) -> Option<Vec<ChipHandle>> {
        let advance = self.ready.content().program_advances().iter().find(|a| a.result == chip && !a.operation_battle_only)?;
        Some(match &advance.recipe {
            Recipe::CodeRun { chip, count } => vec![*chip; *count as usize],
            Recipe::Sequence(chips) => chips.clone(),
        })
    }

    /// The game's emotion window of side `side`'s navi across its HP plate, `width` by `height` pixels: `navi` in `form`, or
    /// as that one's `alternate`, with the emotion `mood`; `mine`, at the left and looking right, else mirrored. None: the
    /// game's graphics have none.
    pub fn window(&self, b: &Battle, side: usize, (navi, form, alternate): (NaviHandle, FormHandle, bool), (width, height): (u32, u32), mine: bool, mood: &str) -> Option<slint::Image> {
        let variant = self.face_variant(b, side, form, alternate);
        let kept = (format!("{navi:?} in {form:?} in the emotion window, {variant}, {mine}, {mood}"), Shape { width, height, ..Default::default() });
        if let Some(kept) = self.placed.borrow().get(&kept) {
            return kept.clone();
        }
        let made = self.window_made((navi, form, variant), (width, height), mine, mood);
        self.keep(kept, made)
    }

    /// [`Pictures::window`] of a navi whose plate is on its way, a size it has for that frame alone: not kept.
    pub fn window_on_way(&self, b: &Battle, side: usize, (navi, form, alternate): (NaviHandle, FormHandle, bool), size: (u32, u32), mine: bool, mood: &str) -> Option<slint::Image> {
        self.window_made((navi, form, self.face_variant(b, side, form, alternate)), size, mine, mood)
    }

    /// Whether `form`'s face is of its second set: as its alternate, or the base form's (EXE5's Hub Style's).
    fn face_variant(&self, b: &Battle, side: usize, form: FormHandle, alternate: bool) -> bool {
        alternate || b.looks[side & 1].face_variant && self.ready.content().form(form).base
    }

    fn window_made(&self, (navi, form, variant): (NaviHandle, FormHandle, bool), (width, height): (u32, u32), mine: bool, mood: &str) -> Option<slint::Image> {
        let window = pictures::emotion_window(&self.graphics.view(), self.ready.content(), navi, form, mood, variant)?;
        let made = figures::windowed(&window, 32, width, height)?;
        Some(image(Some(if mine { made } else { figures::mirrored(&made) })))
    }

    fn keep(&self, key: (String, Shape), made: Option<slint::Image>) -> Option<slint::Image> {
        let mut placed = self.placed.borrow_mut();
        if placed.len() >= REDRAWN_KEPT {
            placed.clear();
        }
        placed.insert(key, made.clone());
        made
    }

    /// That art on the judge's or a result's band, `width` by `height` pixels, gone into the band's ground at its inner end; `mine`: at
    /// the left, else mirrored, as the other side's navi is on the field. None: it has none.
    pub fn on_band(&self, b: &Battle, side: usize, width: u32, height: u32, mine: bool) -> Option<slint::Image> {
        let whose = Cast::of_battle(b, side).worn_by(&self.artist);
        let shape = Shape { width, height, ..Default::default() };
        let key = (format!("{whose:?} on a band, {mine}"), shape);
        if let Some(kept) = self.placed.borrow().get(&key) {
            return kept.clone();
        }
        // (The same as the match's result has, which comes over it.)
        let whole = match whose {
            Whose::Navi(_) => self.portraits.bust(whose, if mine { MINE } else { THEIRS }, width, height),
            _ => None,
        };
        let made = whole.or_else(|| self.portraits.band(whose, shape)).map(|art| image(Some(figures::faded(&if mine { art } else { figures::mirrored(&art) }, mine))));
        let mut kept = self.placed.borrow_mut();
        if kept.len() >= REDRAWN_KEPT {
            kept.clear();
        }
        kept.insert(key, made.clone());
        made
    }

    /// Side `side`'s cast as a match's result has it (`figures::poster`), at whatever size it is asked for; `mine` as
    /// [`Pictures::on_band`]'s; `redrawn`: the collection's art, else the game's faces.
    pub fn poster(&self, b: &Battle, side: usize, mine: bool, redrawn: bool, tint: u32) -> impl Fn(u32, u32, u32, Leans) -> Option<slint::Image> + use<> + 'static {
        let (artist, cast) = (self.artist.clone(), Cast::of_battle(b, side));
        move |width, height, by, leans| {
            let art = artist.draw(&cast, redrawn, Place::Result { beside: leans != Leans::Foot, tint }, width, height)?;
            let art = if mine { art } else { figures::mirrored(&art) };
            Some(image(Some(figures::poster(&art, leans, by, (tint, RESULT_FOOT)))))
        }
    }

    /// A cast as its player's half of the window has it before a match (`battle::halves`); `mine` and `redrawn` as
    /// [`Pictures::poster`]'s.
    pub fn half(&self, cast: Cast, mine: bool, redrawn: bool) -> Half {
        Half { artist: self.artist.clone(), cast, redrawn, mine }
    }

    /// The game's faces of a cast in one picture; none: it has no partners.
    pub fn faces(&self, cast: &Cast) -> Option<slint::Image> {
        self.artist.own_together(cast).map(|i| image(Some(i)))
    }

    /// A build's cast as its overview has it, `width` by `height` pixels, its right edge in by `by` at the foot and its
    /// foot gone toward `tint`; none: it has no art.
    pub fn standing(&self, cast: &Cast, at: [u32; 3], tint: u32) -> Option<slint::Image> {
        Some(image(Some(standing(&self.artist, cast, at, tint)?)))
    }

    /// The same drawn on a thread of its own, for a match, which can't wait for it.
    pub fn standing_later(&self, cast: Cast, tint: u32, arrived: Arc<AtomicBool>) -> Later {
        Later { artist: self.artist.clone(), cast, tint, arrived, busy: false.into(), got: Default::default(), made: Default::default() }
    }

    /// Patch card `number` as it was printed, `width` display pixels wide (the picture's own width at most); none: the
    /// game wasn't loaded from the Legacy Collection installed, which has them.
    pub fn patch_card(&self, number: u8, width: u32) -> Option<slint::Image> {
        if let Some(kept) = self.cards.borrow().get(&(number, width)) {
            return kept.clone();
        }
        let ahead = self.cards_ahead.borrow();
        let ahead = ahead.iter().find(|a| a.width == width).and_then(|a| a.made.iter().find(|(n, _)| *n == number));
        let game = &self.ready.loaded.game;
        let drawn = match ahead {
            Some((_, slot)) => slot.get_or_init(|| printed_at(game, number, width)).clone(),
            None => printed_at(game, number, width),
        };
        let made = drawn.map(|p| image(Some(p)));
        let mut kept = self.cards.borrow_mut();
        if kept.len() >= REDRAWN_KEPT {
            kept.clear();
        }
        kept.insert((number, width), made.clone());
        made
    }

    /// The game's patch cards have pictures.
    pub fn has_patch_cards(&self) -> bool {
        let game = &self.ready.loaded.game;
        game.gallery.is_some() && !game.graphics.collection.patch_cards.is_empty()
    }

    /// Make the pictures of the patch cards of `numbers` `width` display pixels wide on threads of their own, in this
    /// order, before they are asked for.
    pub fn want_patch_cards(&self, numbers: &[u8], width: u32) {
        let mut ahead = self.cards_ahead.borrow_mut();
        if !self.has_patch_cards() || ahead.iter().any(|a| a.width == width) {
            return;
        }
        let made: Arc<Vec<_>> = Arc::new(numbers.iter().map(|&n| (n, OnceLock::new())).collect());
        let (game, work) = (self.ready.loaded.game.clone(), made.clone());
        let making = Making::start(made.len(), move |at| {
            let (number, slot) = &work[at];
            slot.get_or_init(|| printed_at(&game, *number, width));
        });
        if ahead.len() >= AHEAD_KEPT {
            ahead.remove(0);
        }
        ahead.push(CardsAhead { width, made, _making: making });
    }

    /// The collection's art of the game's navis and forms (`Pictures::portrait`), unpacked before it is shown.
    pub fn want_portraits(&self) {
        if self.wanted.replace(true) {
            return;
        }
        let content = self.ready.content();
        let navis = nettai_match::navis(content, &self.ready.loaded.game.name).into_iter();
        self.portraits.want(navis.map(|n| nettai_content_api::keys::local(&content.defs.navi(n).key).to_string()).collect());
    }

    /// Whether that art is unpacked ([`Portraits::unpacked`]).
    pub fn portraits_unpacked(&self) -> bool {
        self.portraits.unpacked()
    }

    /// Whether the collection has art of a navi or a form.
    pub fn has_portrait(&self, whose: Whose) -> bool {
        self.portraits.has(whose)
    }

    /// The collection's art of a navi or a form in a place of this shape; none: it has none.
    pub fn portrait(&self, whose: Whose, shape: Shape) -> Option<slint::Image> {
        let key = (format!("{whose:?}"), shape);
        if let Some(kept) = self.placed.borrow().get(&key) {
            return kept.clone();
        }
        self.place(key, self.portraits.get(whose, shape))
    }

    /// A navi on its own color before its partners, `behind`, placed as a won match's result has them, in a place of this shape; none: it has
    /// no whole picture.
    pub fn together(&self, front: Whose, behind: &[Whose], shape: Shape) -> Option<slint::Image> {
        let key = (format!("{front:?} before {behind:?}"), shape);
        if let Some(kept) = self.placed.borrow().get(&key) {
            return kept.clone();
        }
        let whole = if let Whose::Form(key) = front { Whose::MemberForm(key) } else { front };
        let made = self.portraits.party(whole, behind, true, None, shape.width, shape.height).map(|i| figures::shaped(&i, shape));
        self.place(key, made)
    }

    fn place(&self, key: (String, Shape), made: Option<Image>) -> Option<slint::Image> {
        let made = made.map(|i| image(Some(i)));
        let mut kept = self.placed.borrow_mut();
        if kept.len() >= REDRAWN_KEPT {
            kept.clear();
        }
        kept.insert(key, made.clone());
        made
    }

    /// Stripes of the color `ground` in a place of this shape.
    pub fn stripes(&self, ground: u32, shape: Shape) -> slint::Image {
        let key = (format!("stripes {ground:06x}"), shape);
        let mut kept = self.placed.borrow_mut();
        let empty = nettai_render::pictures::Image { width: 1, height: 1, rgba: vec![0; 4] };
        kept.entry(key).or_insert_with(|| Some(image(Some(nettai_render::figures::striped(&empty, ground, shape))))).clone().unwrap_or_default()
    }

    /// What a list of forms under its own heading calls the form `of` in language `lang`; none: its name.
    pub fn listed_name(&self, of: Whose, lang: &str) -> Option<&str> {
        self.portraits.listed_name(of, lang)
    }

    /// A chip's element icon: its family's, as the game's chip window shows it. A Program Advance has no element: an
    /// empty image. `width`: as [`Pictures::element`]'s.
    pub fn chip_element(&self, chip: ChipHandle, width: Option<u32>) -> slint::Image {
        let record = self.ready.content().chip(chip);
        if record.class == ChipClass::ProgramAdvance {
            return slint::Image::default();
        }
        self.element(record.family, width)
    }

    /// A chip family's element icon: the collection's, `width` display pixels wide; where it has none, or the game's are shown (no `width`: `Shell::face_width`), the game's own.
    pub fn element(&self, family: ChipFamily, width: Option<u32>) -> slint::Image {
        let Some(width) = width else { return self.own_element(family) };
        if let Some(kept) = self.redrawn_elements.borrow().get(&(family, width)) {
            return kept.clone();
        }
        let made = self.graphics.view().element_picture(family);
        let i = made.map_or_else(|| self.own_element(family), |p| image(Some(chip_pictures::scaled(&p.image, width as usize, width as usize))));
        self.redrawn_elements.borrow_mut().insert((family, width), i.clone());
        i
    }

    /// A chip family's 16x16 element icon, as the game's chip window shows it: its frame smooth at any size, drawn
    /// from the game's drawing of it, with the symbol over it as its pixels (`pictures::element_icon_svg`; the user:
    /// "you should draw the element icons in the ui with the smooth frame as well"); the picture where the game's
    /// graphics have no drawing of the frame.
    fn own_element(&self, family: ChipFamily) -> slint::Image {
        if let Some(i) = self.elements.borrow().get(&family) {
            return i.clone();
        }
        let graphics = self.graphics.view();
        let svg = pictures::element_icon_svg(&graphics, family).and_then(|s| slint::Image::load_from_svg_data(s.as_bytes()).ok());
        let i = svg.unwrap_or_else(|| image(pictures::element_icon(&graphics, family)));
        self.elements.borrow_mut().insert(family, i.clone());
        i
    }

    /// The collection's art of a navi or a form where its face goes, `width` display pixels wide and half as high; none:
    /// it has none, or the game's faces are shown (no `width`: `Shell::face_width`). A form's is its head alone.
    fn small(&self, whose: Whose, width: Option<u32>) -> Option<slint::Image> {
        let whose = match whose {
            Whose::Form(key) => Whose::Face(key),
            Whose::Navi(key) => Whose::NaviFace(key),
            other => other,
        };
        width.and_then(|w| self.portrait(whose, Shape { width: w, height: w / 2, ..Default::default() }))
    }

    /// A form's face: the collection's art `width` display pixels wide, else the game's, 32x16.
    pub fn face(&self, form: FormHandle, width: Option<u32>) -> slint::Image {
        let key = nettai_content_api::keys::local(&self.ready.content().defs.form(form).key);
        self.small(Whose::Form(key), width).unwrap_or_else(|| self.own_face(form))
    }

    fn own_face(&self, form: FormHandle) -> slint::Image {
        kept(&self.faces, form, || pictures::form_face(&self.graphics.view(), self.ready.content(), form))
    }

    /// A navi's face: the collection's art `width` display pixels wide, else the game's, 32x16.
    pub fn navi(&self, navi: NaviHandle, width: Option<u32>) -> slint::Image {
        let key = nettai_content_api::keys::local(&self.ready.content().defs.navi(navi).key);
        self.small(Whose::Navi(key), width).unwrap_or_else(|| self.own_navi(navi))
    }

    /// The game's face of a navi: its own, else its starting form's.
    fn own_navi(&self, navi: NaviHandle) -> slint::Image {
        kept(&self.navis, navi, || self.navi_pixels(navi))
    }

    fn navi_pixels(&self, navi: NaviHandle) -> Option<Image> {
        game_face(&self.graphics.view(), self.ready.content(), navi)
    }

    /// Whose art is shown of a build's navi that starts its round with `face` ([`Artist::worn`]).
    pub fn starts_as(&self, navi: NaviHandle, face: Option<&Face>) -> Whose<'_> {
        self.artist.worn(navi, face)
    }

    /// The face of a build's navi that starts its round with `face` (`nettai_match::build::Checked::face`; none: the
    /// round doesn't start): the collection's art `width` display pixels wide, else what the emotion window shows, a
    /// form's for an emotion or a navi's own.
    pub fn shown(&self, navi: NaviHandle, face: Option<&Face>, width: Option<u32>) -> slint::Image {
        if let Some(art) = width.and_then(|_| self.small(self.starts_as(navi, face), width)) {
            return art;
        }
        let Some(face) = face else { return self.own_navi(navi) };
        match face {
            Face::Navi(n) => self.own_navi(*n),
            Face::Form(form, emotion, variant) => kept(&self.shown, face.clone(), || pictures::face(&self.graphics.view(), self.ready.content(), *form, emotion, *variant)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A picture of one color has the chip's icon in its middle, twice as large; what is clear of the icon is left.
    #[test]
    fn a_flat_picture_has_the_icon() {
        let art = Image { width: 6, height: 4, rgba: [9, 9, 9, 255].repeat(24) };
        let icon = Image { width: 2, height: 1, rgba: vec![1, 2, 3, 255, 0, 0, 0, 0] };
        assert!(flat(&art) && !flat(&icon));
        let with = on_flat(art, &icon);
        let set: Vec<usize> = (0..24).filter(|&i| with.rgba[4 * i..][..4] == [1, 2, 3, 255]).collect();
        assert_eq!(set, [7, 8, 13, 14]);
    }
}
