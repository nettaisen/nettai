//! The pictures the builds' screens show of a game's definitions, from its graphics as a frame draws them
//! (`nettai_render::pictures`): a chip's icon and its picture in the chip window, a chip family's element
//! icon, a form's face (a Cross's, a soul's), a navi's, and the face a round starts a navi with. Each is made
//! the first time it is asked for, and kept.

use super::portraits::{Portraits, Whose};
use crate::games::Ready;
use nettai_battle::Battle;
use nettai_battle::content::{ChipClass, ChipFamily};
use nettai_battle::kinds::player::emotion_name;
use nettai_content_api::{ChipHandle, FormHandle, NaviHandle};
use nettai_match::build::Face;
use nettai_render::chip_pictures;
use nettai_render::figures::{self, Leans, Shape};
use nettai_render::form_portraits::Look;
use nettai_render::graphics::GameGraphics;
use nettai_render::pictures::{self, Image};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// How many of the telops' pictures are kept: a battle's last few.
const DIMMING_KEPT: usize = 16;
/// How many redrawn pictures are kept, at the sizes they are shown.
const REDRAWN_KEPT: usize = 128;

/// The colors of the viewer's side and of the other's (the theme's `p1` and `p2`).
pub const MINE: u32 = 0xFF5D50;
pub const THEIRS: u32 = 0x4A93FF;

/// The emotion a dark MegaMan starts with, and whose art is his, where the game has it.
const DARK: &str = "evil";
pub const DARK_MEGAMAN: Whose = Whose::Navi("dark_megaman");

/// A game's pictures, made as they are asked for.
pub struct Pictures {
    ready: Rc<Ready>,
    graphics: GameGraphics,
    /// (None: a hidden chip's.)
    icons: RefCell<HashMap<Option<ChipHandle>, slint::Image>>,
    art: RefCell<HashMap<ChipHandle, slint::Image>>,
    pictured: RefCell<HashMap<ChipHandle, Option<ChipHandle>>>,
    /// The redrawn pictures by chip and width; the chips without one too.
    redrawn: RefCell<HashMap<(ChipHandle, u32), Option<slint::Image>>>,
    /// The patch cards by number and width; those without a picture too.
    cards: RefCell<HashMap<(u8, u32), Option<slint::Image>>>,
    /// The collection's art of the navis and their forms, and what was made of it, by place.
    portraits: Arc<Portraits>,
    /// The chips' on their telops, the dimming band's and the small ones', by whether redrawn, the place, and whose.
    dimming: RefCell<HashMap<(ChipHandle, bool, [u32; 3], bool), slint::Image>>,
    wanted: Cell<bool>,
    placed: RefCell<HashMap<(String, Shape), Option<slint::Image>>>,
    /// The forms' faces of the custom screen, by how high.
    listed: RefCell<HashMap<(FormHandle, bool, u32), Option<slint::Image>>>,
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
#[allow(dead_code)]
impl Pictures {
    pub fn new(ready: Rc<Ready>) -> Pictures {
        let graphics = ready.loaded.graphics.game_graphics();
        let game = &ready.loaded.game;
        let portraits = Arc::new(Portraits::new(game));
        Pictures {
            portraits,
            dimming: Default::default(),
            wanted: Default::default(),
            placed: Default::default(),
            listed: Default::default(),
            ready,
            graphics,
            icons: Default::default(),
            art: Default::default(),
            pictured: Default::default(),
            redrawn: Default::default(),
            cards: Default::default(),
            elements: Default::default(),
            redrawn_elements: Default::default(),
            faces: Default::default(),
            navis: Default::default(),
            shown: Default::default(),
        }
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

    /// A chip's 56x48 picture; an empty image where it has none (a Program Advance).
    pub fn art(&self, chip: ChipHandle) -> slint::Image {
        kept(&self.art, chip, || pictures::chip_art(&self.graphics.view(), self.ready.content(), self.pictured(chip)?))
    }

    /// A chip's picture in the build editor's strip, 84 units wide: redrawn at `factor` display pixels a unit where it
    /// is given and the chip has one, else the game's.
    pub fn strip_art(&self, chip: ChipHandle, factor: Option<f32>) -> slint::Image {
        factor.and_then(|f| self.redrawn(chip, (84.0 * f).round() as u32)).unwrap_or_else(|| self.art(chip))
    }

    /// A chip's picture redrawn (`nettai_render::chip_pictures`), `width` display pixels wide and as high as the game's
    /// would be; none: it has none.
    pub fn redrawn(&self, chip: ChipHandle, width: u32) -> Option<slint::Image> {
        if let Some(kept) = self.redrawn.borrow().get(&(chip, width)) {
            return kept.clone();
        }
        let view = self.graphics.view();
        let key = &self.ready.content().defs.chip(chip).key;
        let (w, h) = (width.max(1), (width * 6 / 7).max(1));
        // (The chip that changes the navi into a soul goes by the soul's name, and is its picture.)
        let of_its_form = || self.portrait(Whose::Form(nettai_content_api::keys::local(key)), Shape { width: w, height: h, ..Default::default() });
        let drawn = self.pictured(chip).and_then(|c| view.chip_picture(&self.ready.content().defs.chip(c).key));
        let made = drawn.map(|p| image(Some(chip_pictures::scaled(&p.image, w as usize, h as usize)))).or_else(of_its_form);
        let mut kept = self.redrawn.borrow_mut();
        if kept.len() >= REDRAWN_KEPT {
            kept.clear();
        }
        kept.insert((chip, width), made.clone());
        made
    }

    /// A chip's picture on its telop, the dimming band or a small one, `width` by `height` pixels, gone into the ground at its
    /// inner end, and without `corner` of it at the bottom right; `mine`: the player's, at the left. `redrawn`: the
    /// redrawn one, where it has one.
    pub fn telop(&self, chip: ChipHandle, redrawn: bool, [width, height, corner]: [u32; 3], mine: bool) -> slint::Image {
        let key = (chip, redrawn, [width, height, corner], mine);
        if self.dimming.borrow().len() >= DIMMING_KEPT {
            self.dimming.borrow_mut().clear();
        }
        kept(&self.dimming, key, || {
            let content = self.ready.content();
            let (w, h) = (width.max(1), height.max(1));
            let view = self.graphics.view();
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

    /// Whose art is shown of side `side`'s navi as it fights now: its form's, where that has some; a dark MegaMan's;
    /// else the navi's.
    fn fights_as<'a>(&self, b: &'a Battle, side: usize) -> Whose<'a> {
        let local = nettai_content_api::keys::local;
        let stats = &b.stats[side];
        let of = Whose::Navi(local(&b.content.defs.navi(stats.navi).key));
        self.wears(of, Whose::Form(local(&b.content.defs.form(stats.form).key)), emotion_name(b, side as u8) == DARK)
    }

    /// That art on the judge's or a result's band, `width` by `height` pixels, gone into the band's ground at its inner end; `mine`: at
    /// the left, else mirrored, as the other side's navi is on the field. None: it has none.
    pub fn on_band(&self, b: &Battle, side: usize, width: u32, height: u32, mine: bool) -> Option<slint::Image> {
        let whose = self.fights_as(b, side);
        let shape = Shape { width, height, ..Default::default() };
        let key = (format!("{whose:?} on a band, {mine}"), shape);
        if let Some(kept) = self.placed.borrow().get(&key) {
            return kept.clone();
        }
        // (The same as the match's result has, which comes over it.)
        let whole = match whose {
            Whose::Navi(navi) => self.portraits.bust(Whose::Member(navi), if mine { MINE } else { THEIRS }, width, height),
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

    /// That art as a match's result has it (`figures::poster`), a party's navis together, at whatever size it is asked for; `mine` as
    /// [`Pictures::winner`]'s.
    pub fn poster(&self, b: &Battle, side: usize, mine: bool, tint: u32) -> impl Fn(u32, u32, u32, Leans) -> Option<slint::Image> + use<> + 'static {
        let content = b.content.clone();
        let (portraits, stats) = (self.portraits.clone(), &b.stats[side]);
        let (navi, form) = (stats.navi, stats.form);
        let whose = self.fights_as(b, side);
        let (formed, dark) = (matches!(whose, Whose::Form(_)), whose == DARK_MEGAMAN);
        // (Its party's others, in order.)
        let party = &b.party[side];
        let others: Vec<_> = party.members().iter().enumerate().filter(|&(m, _)| m != party.active as usize).map(|(_, s)| s.navi).collect();
        move |width, height, by, leans| {
            let local = nettai_content_api::keys::local;
            let whose = match formed {
                true => Whose::Form(local(&content.defs.form(form).key)),
                false if dark => DARK_MEGAMAN,
                false => Whose::Navi(local(&content.defs.navi(navi).key)),
            };
            let front = match whose {
                Whose::Form(key) => Whose::MemberForm(key),
                Whose::Navi(key) => Whose::Member(key),
                other => other,
            };
            let behind: Vec<Whose> = others.iter().map(|&n| Whose::Member(local(&content.defs.navi(n).key))).collect();
            // (A form alone is on its own color, as on the banners.)
            let together = (!formed || !behind.is_empty()).then(|| portraits.party(front, &behind, leans != Leans::Foot, tint, width, height)).flatten();
            let art = together.or_else(|| portraits.large(whose, Shape { width, height, ..Default::default() }))?;
            let art = if mine { art } else { figures::mirrored(&art) };
            Some(image(Some(figures::poster(&art, leans, by, tint))))
        }
    }

    /// A navi's art as its player's half of the window has it before a match (`Halves`), at whatever size it is asked for:
    /// its head at `spot`; `mine` as [`Pictures::winner`]'s.
    pub fn half(&self, navi: NaviHandle, mine: bool) -> impl Fn(u32, u32, u32, Leans, ([f32; 2], f32)) -> Option<slint::Image> + use<> + 'static {
        let key = nettai_content_api::keys::local(&self.ready.content().defs.navi(navi).key).to_string();
        let portraits = self.portraits.clone();
        move |width, height, by, leans, spot| {
            let key = key.as_str();
            let tint = if mine { MINE } else { THEIRS };
            let whole = portraits.alone(Whose::Member(key), spot, tint, width, height);
            // (A picture with a ground of its own is kept clear of the names over the half's outer side.)
            let clear = if width > height { 0.6 } else { 0.8 };
            let scene = || {
                let shape = Shape { width: (width as f32 * clear) as u32, height, ..Default::default() };
                Some(figures::beside(&portraits.large(Whose::Navi(key), shape)?, tint, width))
            };
            let art = whole.or_else(scene)?;
            let art = if mine { art } else { figures::mirrored(&art) };
            Some(image(Some(figures::poster(&art, leans, by, tint))))
        }
    }

    /// That half with nobody's art.
    pub fn bare_half(width: u32, height: u32, by: u32, leans: Leans, mine: bool) -> slint::Image {
        let tint = if mine { MINE } else { THEIRS };
        image(Some(figures::poster(&figures::stripes(tint, width, height), leans, by, tint)))
    }

    /// The whole art of both sides' navis, their partners among them, unpacked before it is shown.
    pub fn want_parties(&self, b: &Battle) {
        let members = b.party.iter().flat_map(|p| p.members()).chain(&b.stats);
        let navis: Vec<String> = members.map(|m| nettai_content_api::keys::local(&b.content.defs.navi(m.navi).key).to_string()).collect();
        self.portraits.want_party(navis);
    }

    /// Patch card `number` as it was printed, `width` display pixels wide (the picture's own width at most); none: the
    /// game wasn't loaded from the Legacy Collection installed, which has them.
    pub fn patch_card(&self, number: u8, width: u32) -> Option<slint::Image> {
        if let Some(kept) = self.cards.borrow().get(&(number, width)) {
            return kept.clone();
        }
        let game = &self.ready.loaded.game;
        // (The small one is 644 wide.)
        let printed = game.graphics.collection.patch_cards.get(&number.into());
        let printed = printed.and_then(|card| if width > 644 { card.large.as_ref() } else { card.small.as_ref() });
        let made = game.gallery.as_ref().zip(printed).and_then(|(gallery, printed)| {
            let card = nettai_extract::chip_art::patch_card(gallery, printed).map_err(|why| log::warn!("the picture of patch card {number}: {why}")).ok()?;
            let w = width.clamp(1, card.width);
            Some(image(Some(chip_pictures::scaled(&card, w as usize, (w * card.height).div_ceil(card.width) as usize))))
        });
        let mut kept = self.cards.borrow_mut();
        if kept.len() >= REDRAWN_KEPT {
            kept.clear();
        }
        kept.insert((number, width), made.clone());
        made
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
        let made = self.portraits.get(whose, shape).map(|i| image(Some(i)));
        let mut kept = self.placed.borrow_mut();
        if kept.len() >= REDRAWN_KEPT {
            kept.clear();
        }
        kept.insert(key, made.clone());
        made
    }

    fn form_portrait(&self, navi: NaviHandle, form: FormHandle, look: Look) -> Option<Arc<Image>> {
        let content = self.ready.content();
        let view = self.graphics.view();
        let version = content.form(form).version.as_deref()?;
        let (_, number) = nettai_render::custom::form_name_picture(content, &view.bundle().custom, navi, form)?;
        view.form_portrait(version, number, look).map(|p| p.image)
    }

    /// Whether the collection's custom screen has a face of `navi`'s form.
    pub fn is_listed(&self, navi: NaviHandle, form: FormHandle) -> bool {
        self.form_portrait(navi, form, Look::Chosen).is_some()
    }

    /// What a list of forms under its own heading calls form `key` in language `lang`; none: its name.
    pub fn listed_name(&self, key: &str, lang: &str) -> Option<&str> {
        self.portraits.listed_name(key, lang)
    }

    /// That face in a place of this shape, on stripes of the form's color: its slanted side a little in from the place's
    /// left, as the longest name reaches there.
    pub fn listed_on_stripes(&self, navi: NaviHandle, form: FormHandle, shape: Shape) -> Option<slint::Image> {
        let key = (format!("{form:?}"), shape);
        if let Some(kept) = self.placed.borrow().get(&key) {
            return kept.clone();
        }
        let ground = self.portraits.ground(nettai_content_api::keys::local(&self.ready.content().defs.form(form).key))?;
        let made = self.form_portrait(navi, form, Look::Chosen).map(|face| {
            let left = shape.slant * 3 / 4;
            let inner = Shape { width: shape.width.saturating_sub(left).max(1), ..shape };
            let width = (face.height * inner.width / inner.height.max(1)).max(1);
            let shown = figures::part(&face, 0, 0, width, face.height);
            image(Some(figures::part(&figures::striped(&shown, ground, inner), -(left as i32), 0, shape.width, shape.height)))
        });
        let mut kept = self.placed.borrow_mut();
        if kept.len() >= REDRAWN_KEPT {
            kept.clear();
        }
        kept.insert(key, made.clone());
        made
    }

    /// The face the collection's custom screen has of `navi`'s form, clear about it, `height` display pixels high; in gray:
    /// it is used. None: it has none.
    pub fn listed(&self, navi: NaviHandle, form: FormHandle, used: bool, height: u32) -> Option<slint::Image> {
        let key = (form, used, height);
        if let Some(kept) = self.listed.borrow().get(&key) {
            return kept.clone();
        }
        let look = if used { Look::Used } else { Look::Chosen };
        let made = self.form_portrait(navi, form, look).map(|face| {
            let (h, w) = (height.max(1), (height * face.width).div_ceil(face.height).max(1));
            image(Some(chip_pictures::scaled(&face, w as usize, h as usize)))
        });
        let mut kept = self.listed.borrow_mut();
        if kept.len() >= REDRAWN_KEPT {
            kept.clear();
        }
        kept.insert(key, made.clone());
        made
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
        let whose = if let Whose::Form(key) = whose { Whose::Face(key) } else { whose };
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
        let content = self.ready.content();
        kept(&self.navis, navi, || {
            let graphics = self.graphics.view();
            let own = nettai_render::lookups::navi_face(&graphics, content, navi, &mut Default::default());
            own.and_then(|(tiles, palettes, _)| pictures::image(tiles, 4, 2, palettes.first()?)).or_else(|| {
                let form = nettai_match::Side::fresh_stats(content, navi).starting_form;
                pictures::form_face(&graphics, content, form)
            })
        })
    }

    /// Whose art is shown of a build's navi that starts its round with `face`: its form's, where it starts in one that
    /// has some; a dark MegaMan's; else the navi's.
    pub fn starts_as(&self, navi: NaviHandle, face: Option<&Face>) -> Whose<'_> {
        let content = self.ready.content();
        let local = nettai_content_api::keys::local;
        let of = Whose::Navi(local(&content.defs.navi(navi).key));
        let Some(Face::Form(form, emotion, _)) = face else { return of };
        let form = Whose::Form(local(&content.defs.form(*form).key));
        self.wears(of, form, emotion == DARK)
    }

    /// Of a navi's art and its form's, the one shown.
    fn wears<'a>(&self, navi: Whose<'a>, form: Whose<'a>, dark: bool) -> Whose<'a> {
        match dark {
            _ if self.has_portrait(form) => form,
            true if self.has_portrait(DARK_MEGAMAN) => DARK_MEGAMAN,
            _ => navi,
        }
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
