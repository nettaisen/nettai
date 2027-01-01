//! The battle deck on the window (docs/design/battle-deck.md): what the library's deck has where
//! (`nettai_frontend::deck`), with the names, the pictures and the controls the window draws each item with; the
//! mouse's and a finger's presses on it; and the places of the keys of the fight's pad for the fingers.

use super::bands::{self, Band, Bands, judged, tone};
use super::dimming::{DimmingBand, Shown};
use super::motion::{At, Ease, Motion, SETTLE, Way};
use crate::builds::Kit;
use crate::builds::portraits::Whose;
use crate::games::Names;
use crate::input::{Acts, Bindings, Buttons, TouchPad, hand_act};
use crate::nav::Rect;
use nettai_battle::Battle;
use nettai_battle::content::{ButtonHandle, ChipClass, ChipFlags, FormTraits};
use nettai_battle::custom::layer::Target;
use nettai_battle::perspective::{Announcement, ResultWords};
use nettai_battle::kinds::player::emotion_name;
use nettai_content_api::{ChipHandle, FormHandle, NaviHandle};
use nettai_frontend::Player;
use nettai_frontend::coming::{Coming, coming};
use nettai_frontend::game::Graphics;
use nettai_frontend::deck::{Decked, Item, Kind, Place, Room, Seat, Shape as Outline};
use nettai_render::figures::Shape;
use nettai_frontend::pointer::{PointerButton, PointerEvent, PointerKind};
use nettai_render::custom::ShownDamage;
use nettai_render::hud::EmotionWindow;
use nettai_ui::{BandKind, BandTone, DimmingSide, DeckBand, DeckClass, DeckItem, BandsShown, DeckKind, DeckMoves, DeckView, DimmingShown, OtherDeck, PartyHud};
use slint::{Model, ModelRc, VecModel};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

/// What the window keeps of a battle's deck.
#[derive(Default)]
pub struct DeckState {
    /// The items as the window has them, and what they were made of.
    shown: Rc<VecModel<DeckItem>>,
    made_of: Option<(Vec<Item>, Vec<Moved>, Buttons, &'static str, bool)>,
    glides: Glides,
    /// The slot of the fight's next chip (none inside: no chip is left; none: no fight), and the chip used before it, on
    /// its way out.
    next: Option<Option<u8>>,
    leaving: Option<Leaving>,
    trade: Trade,
    bands: Bands,
    motion: Motion,
    /// Something moved as it was shown last.
    moving: bool,
    /// How dark the field is.
    dark: Way,
    /// The banners as the window has them.
    banded: Vec<Band>,
    bands_shown: BandsShown,
    /// Where the last one was, which its art still goes by as it leaves.
    band_at: Place,
    /// A form chosen on it is its own beast: the navi is in Beast Out, or is to be.
    beast: bool,
    /// How high the banners at a battle's end are.
    end_high: f32,
    /// Since when the match's result has been told, whose own screen comes over the last one.
    told_at: Option<Duration>,
    dimming: DimmingBand,
    /// The band as the window has it, and how high it is.
    dimmed: Option<(Shown, f32)>,
    telops: Telops,
    buttons: HashMap<ButtonHandle, slint::Image>,
    /// The faces on the Cross button with none chosen, and what they were made of.
    faces: Option<((Vec<FormHandle>, Shape, bool), ModelRc<slint::Image>, bool)>,
    /// What the plates show of the navis, the player's first.
    plates: [Plated; 2],
    /// The member of its party each plate has the HP of, and whether the number is still on its way there from another's.
    fielded: [(Option<u8>, bool); 2],
    /// The emotion window as it was last.
    emotion: Option<EmotionWindow>,
    /// The player's plate is black (`flickers`).
    black: bool,
    /// The mouse holds one of the pad's keys down.
    pressing: bool,
    /// Where the mouse is on the deck, and where it or a finger went down on it.
    over: Option<(f32, f32)>,
    down: Option<(f32, f32)>,
    /// On a phone: a keyboard or a gamepad was used since a finger last was, so the focus shows.
    keyed: bool,
    /// A gamepad was used since the keyboard last was.
    padded: bool,
    /// The turns a soul of a side is for, as its setup has them, once asked of it (none inside: its rules don't say).
    soul_time: [Option<Option<i32>>; 2],
}

/// What the window's items are made with.
pub struct Made<'a> {
    pub kit: &'a Kit,
    pub graphics: &'a Graphics,
    pub lang: &'static str,
    /// What the player's keys and buttons are; none: they do nothing on it (a replay's).
    pub bindings: Option<&'a Bindings>,
    pub party: PartyHud,
    /// The match's result has a screen of its own (`MatchResult`), which comes over the last banner.
    pub result_follows: bool,
    pub held: Buttons,
    /// The battle's time: what moves goes by it alone.
    pub now: Duration,
    /// Things move (the player's Reduce motion is off).
    pub motion: bool,
    /// Where the field starts, from the deck's top.
    pub field: f32,
    /// The chips' pictures are the redrawn ones, at this many display pixels a unit; none: the game's.
    pub redrawn: Option<f32>,
}

/// The least the dimming band is high, where the field is up to the plates.
const LEAST_BAND: f32 = 64.0;
/// How high the banners at a battle's end are, of the field's height.
const END_BAND: f32 = 0.57;
/// How far down the window their middle is at most, of its height.
const END_MIDDLE: f32 = 0.475;

/// How long the match's result takes to come over the last banner, from when it is told.
const RESULT_COMES: Duration = Duration::from_millis(600);

/// How much of the judge's band each side's art is at most, and of a result's the winner's: the same, so that it stays
/// as it is from one to the other.
const ART: f32 = 0.4;

/// How high a band at `at` is that ends at the field, where there is room over it.
fn over_field(at: Place, made: &Made) -> f32 {
    (made.field - at.y).min(at.h).max(at.h.min(LEAST_BAND))
}

/// Full Synchro, as every game's rules call it.
const FULL_SYNCHRO: &str = "full_synchro";

/// What an HP plate shows of its navi.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Plated {
    of: Option<(NaviHandle, FormHandle)>,
    /// The form is shown as its alternate (EXE5's Chaos Unison).
    alternate: bool,
    /// It is what the navi is about to be (`nettai_frontend::coming`).
    coming: Option<Coming>,
    /// Its emotion, by its name in the game's rules: the player's own, or what the field shows of the other player's.
    mood: String,
}

/// What the plate of side `side` shows to side `viewer`'s player. Of the other player's emotions the field shows one: Full
/// Synchro, by the aura round its navi, while that is seen. A navi deleted as the round is decided has none: its plate stays
/// as it `was`. One about to change, or to go for another of its party, is shown as what it will be from the start.
pub(super) fn plated(b: &Battle, side: u8, viewer: u8, was: &Plated) -> Plated {
    let stats = &b.stats[side as usize & 1];
    let coming = coming(b, side, viewer).filter(|_| b.player(side).is_some());
    let (navi, form) = coming.map_or((stats.navi, stats.form), |c| (c.navi, c.form));
    let mood = if b.player(side).is_none() {
        was.mood.as_str()
    } else if coming.is_some_and(|c| c.member.is_some()) {
        // (Another navi's is not told before it is in.)
        ""
    } else if side == viewer {
        emotion_name(b, side)
    } else {
        let actor = b.player(side).and_then(|r| b.objects.get(r).actor);
        let aura = actor.and_then(|a| b.actors.get(a).full_synchro_aura);
        if aura.is_some_and(|aura| b.visible_to(aura, viewer)) { FULL_SYNCHRO } else { "" }
    };
    let alternate = coming.map_or_else(|| nettai_battle::kinds::player::face_variant_any_form(b, side), |c| c.alternate);
    Plated { of: Some((navi, form)), alternate, coming, mood: mood.to_string() }
}

impl Plated {
    /// The navi, its form, and whether that is shown as its alternate.
    pub(super) fn worn(&self, b: &Battle, side: usize) -> (NaviHandle, FormHandle, bool) {
        let stats = &b.stats[side & 1];
        let (navi, form) = self.of.unwrap_or((stats.navi, stats.form));
        (navi, form, self.alternate)
    }
}

/// Whether side `side`'s navi is in a form that lasts so many turns (EXE6's Beast forms, which have the target's marker, and
/// the souls), and
/// didn't start the battle in one.
fn counted_form(b: &Battle, side: u8) -> bool {
    let stats = &b.stats[side as usize & 1];
    let counted = |form| b.content.form(form).traits.contains(FormTraits::SHOWS_TARGET_MARKER);
    // (EXE4's and EXE5's souls.)
    if stats.form != stats.starting_form && b.form_turns(side).is_some_and(|left| left > 0) {
        return true;
    }
    // (Beast Over has the one turn.)
    counted(stats.form) && !counted(stats.starting_form) && !b.content.form(stats.form).traits.contains(FormTraits::CONTROLLED)
}

/// The colors of the emotions that double the next chip, as the emotion window has them: Full Synchro's, and Angry's.
const FULL_SYNCHRO_COLOR: u32 = 0xFF4D_F71E;
const ANGRY_COLOR: u32 = 0xFFFF_3A14;

/// Whether a plate's face is black for its navi's bugs, as its emotion window flickers: by turns, or, with less motion
/// asked for, for all of the flicker. (It stops with the round's result, and the plate stays.)
fn flickers(window: &nettai_battle::console::EmotionWindow, motion: bool) -> bool {
    window.running && if motion { window.is_black() || window.is_gone() } else { window.flickers != 0 }
}

/// The size in display pixels of the emotion window across a plate at `place` (the window's `Status`: within its border).
fn plate_window(place: Place, factor: f32) -> (u32, u32) {
    let size = |v: f32| ((v - 2.0) * factor).round().max(1.0) as u32;
    (size(place.w), size(place.h))
}

/// The size in display pixels of the emotion window on a party's switch at `place` (`SwitchPiece` in deck.slint has the same):
/// as high as leaves the bar its room under it, and the HP its own beside the face (29 of the window's pixels by 14).
/// `plated`: how far that member is on its way to its player's `plate`.
fn switch_window(place: Place, plate: Place, plated: f32, factor: f32) -> (u32, u32) {
    let part = |own: f32, plate: f32| own + (plate - own) * plated;
    let high = (place.h - 8.0).min((place.w - 44.0) * 14.0 / 29.0 + 2.0);
    plate_window(Place { w: part(place.w, plate.w), h: part(high, plate.h), ..place }, factor)
}

/// About how much of a card's height its picture hasn't: the lines over and under it.
const ART_LEAVES: f32 = 48.0;

/// How wide a card's element icon is.
const ELEMENT: f32 = 14.0;

/// Whether a button is this high that its picture has room for more than a head.
fn is_tall(place: Place) -> bool {
    place.h > 80.0
}

/// A form's art on a button at `place`, at `factor` display pixels a unit: what its name leaves of it (the window's
/// `DeckButton`).
fn button_shape(place: Place, factor: f32) -> Shape {
    let at = |units: f32| (units * factor).round().max(1.0) as u32;
    let head = if is_tall(place) { 24.0 } else { (place.h * 0.42).min(20.0) };
    Shape { width: at(place.w - 2.0), height: at(place.h - head - 1.0), corner: at(8.4), ..Default::default() }
}

/// A form's art in the list of them, at its row's end (the window's `FormCard`), cut as the build editor's tiles are: nearly
/// without color where it can't be chosen.
fn listed_shape(i: &Item, factor: f32) -> Shape {
    let height = i.at.h - 2.0;
    let at = |units: f32| (units * factor).round().max(1.0) as u32;
    Shape { width: at(height * 2.0), height: at(height), slant: at(height * 0.4), corner: at(8.4), faint: i.dim }
}

/// Whose art a form's button at `place` has: a low one has room for its head alone.
fn on_button(key: &str, alternate: bool, place: Place) -> Whose<'_> {
    match (alternate, is_tall(place)) {
        (true, true) => Whose::Alternate(key),
        (true, false) => Whose::AlternateFace(key),
        (false, true) => Whose::Form(key),
        (false, false) => Whose::Face(key),
    }
}

/// How an item is drawn away from its place now, and how much of it shows; and the pointer on it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Moved {
    dx: f32,
    dy: f32,
    shows: f32,
    /// How much larger than its place it is.
    grown: (f32, f32),
    over: bool,
    down: bool,
}

/// How long a chip takes to its new place, how long an item takes to show, and how far apart those of a deal do.
const GLIDE: Duration = Duration::from_millis(220);
const SHOW: Duration = Duration::from_millis(160);
const APART: Duration = Duration::from_millis(28);
/// How long a card takes to snap into its place as the hand is shuffled (the game shows each order for four ticks), and
/// from how far over it.
const SNAP: Duration = Duration::from_millis(60);
const DROP: f32 = 16.0;
/// How long a card takes to the button that takes it.
const HOLD: Duration = Duration::from_millis(320);

/// How much of a glide begun at `since` is left at `now`.
fn left_of(since: Duration, now: Duration) -> f32 {
    let t = (now.saturating_sub(since).as_secs_f32() / GLIDE.as_secs_f32()).min(1.0);
    (1.0 - t).powi(3)
}

/// The deck's own motion: a chip goes from where it was to where it is (the picks into the queue on OK, the queue up
/// to the next chip's button), and what wasn't there shows in its place. None of it holds the battle or a press up:
/// the items are where they are at once, and this is how they are drawn.
#[derive(Default)]
struct Glides {
    room: Option<Room>,
    fighting: bool,
    /// Each item followed: what it is, where it was last, and its motion's start, offset and whether it shows anew.
    was: HashMap<Followed, Seen>,
    /// How many times each slot's card is what a shuffle landed on, and whether it is being shuffled now.
    landed: HashMap<u8, (i32, bool)>,
    /// Each slot's card before the shuffle it is in, which stays till that has landed where things don't move.
    before: HashMap<u8, Item>,
}

/// What an item is followed by: a chip its slot, a form its place in the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Followed {
    Chip(u8),
    Form(u8),
    Description,
    Custom,
}

struct Seen {
    chip: Option<ChipHandle>,
    at: (f32, f32),
    from: (f32, f32),
    since: Duration,
    shows_anew: bool,
    /// It snapped into its place, one of a shuffle's.
    snaps: bool,
    /// Its size, and how much larger it was where it was (`from`).
    size: (f32, f32),
    grew: (f32, f32),
}

/// The chip just used, on its way out ahead of the one that takes its place: as it was drawn, how far it goes and since when.
struct Leaving {
    item: DeckItem,
    by: (f32, f32),
    since: Duration,
}

/// How long two of a party's members take to trade places.
const TRADES: Duration = Duration::from_millis(260);

/// A party's switch: the plate of the member that comes in goes from the button that named it to the player's plate's place,
/// and that of the one it comes in for the other way.
#[derive(Default)]
struct Trade {
    /// Who was where as it was shown last: on the plate, and on the two buttons.
    was: Option<(Option<u8>, [i32; 2])>,
    /// The button of the last switch, and since when.
    on: Option<(usize, Duration)>,
}

impl Trade {
    /// The button whose member is on its way at `now`, and how far, where the plate has `member` now and the buttons
    /// `named`.
    fn follow(&mut self, member: Option<u8>, named: [i32; 2], now: Duration, motion: bool) -> Option<(usize, f32)> {
        if let (Some((Some(left), before)), Some(came)) = (self.was.replace((member, named)), member)
            && let Some(k) = (0..2).find(|&k| before[k] == i32::from(came) && named[k] == i32::from(left))
        {
            self.on = Some((k, now));
        }
        let (k, since) = self.on.filter(|_| motion)?;
        let t = now.saturating_sub(since).as_secs_f32() / TRADES.as_secs_f32();
        if t >= 1.0 {
            self.on = None;
            return None;
        }
        Some((k, t * t * (3.0 - 2.0 * t)))
    }
}

impl Glides {
    fn of(i: &Item) -> Option<Followed> {
        match (i.kind, i.target) {
            (Kind::Chip | Kind::Next, _) if !i.beside => i.slot.map(Followed::Chip),
            (Kind::Form, Some(Target::Form(k))) => Some(Followed::Form(k)),
            (Kind::Description, _) => Some(Followed::Description),
            (Kind::Custom, _) => Some(Followed::Custom),
            _ => None,
        }
    }

    /// Each item's offset and how much of it shows at `now`.
    fn follow(&mut self, items: &[Item], room: Room, now: Duration, motion: bool) -> Vec<(f32, f32, f32)> {
        let fighting = items.iter().any(|i| i.kind == Kind::Next);
        // (Another custom screen's chips are other chips; and in another room nothing moved, the room did.)
        let another_room = self.room.replace(room) != Some(room);
        if another_room || self.fighting && !fighting {
            self.was.clear();
        }
        self.fighting = fighting;
        let motion = motion && !another_room;
        let mut fresh = 0;
        let mut was = std::mem::take(&mut self.was);
        let moved = items
            .iter()
            .map(|i| {
                let Some(key) = Glides::of(i) else { return (0.0, 0.0, 1.0) };
                // (By its middle: the next chip's button is bigger than a card.)
                let at = i.at.middle();
                let ease = |since: Duration, over: Duration| {
                    let t = (now.saturating_sub(since).as_secs_f32() / over.as_secs_f32()).min(1.0);
                    (1.0 - t).powi(3)
                };
                let size = (i.at.w, i.at.h);
                let one = match was.remove(&key) {
                    Some(one) if one.chip == i.chip && one.at == at => one,
                    // (Of a hand being shuffled, or what that lands on.)
                    Some(one) if one.at == at && (i.shuffled || one.snaps) && motion => Seen { chip: i.chip, at, from: (0.0, -DROP), since: now, shows_anew: false, snaps: i.shuffled, size, grew: (0.0, 0.0) },
                    // (What a Program Advance's parts became is there at once, over the first of them.)
                    Some(_) if i.fresh && i.parts[0].is_some() => Seen { chip: i.chip, at, from: (0.0, 0.0), since: now, shows_anew: false, snaps: false, size, grew: (0.0, 0.0) },
                    // (The description stays there as what it says changes.)
                    Some(one) if key == Followed::Description => Seen { chip: i.chip, at, from: (0.0, 0.0), size, ..one },
                    // (On its way already, it goes on from where it is drawn.)
                    Some(one) if one.chip == i.chip && motion => {
                        let left = ease(one.since, GLIDE);
                        let from = (one.at.0 + one.from.0 * left - at.0, one.at.1 + one.from.1 * left - at.1);
                        let grew = (one.size.0 + one.grew.0 * left - size.0, one.size.1 + one.grew.1 * left - size.1);
                        Seen { chip: i.chip, at, from, since: now, shows_anew: false, snaps: i.shuffled, size, grew }
                    }
                    _ => {
                        fresh += 1;
                        let since = if motion { now + APART * (fresh - 1) } else { now.checked_sub(HOLD).unwrap_or(now) };
                        Seen { chip: i.chip, at, from: (0.0, 0.0), since, shows_anew: motion, snaps: i.shuffled, size, grew: (0.0, 0.0) }
                    }
                };
                let left = ease(one.since, if i.held { HOLD } else if one.from == (0.0, -DROP) { SNAP } else { GLIDE });
                let shows = if one.shows_anew { 1.0 - ease(one.since, SHOW) } else { 1.0 };
                let moved = (one.from.0 * left, one.from.1 * left, shows);
                self.was.insert(key, one);
                moved
            })
            .collect();
        moved
    }

    /// How much larger the fight's next chip is drawn than its button is: it grows from its size in the queue on its way.
    /// So does a Program Advance's card, from as wide as its parts were.
    fn grown(&self, i: &Item, now: Duration) -> (f32, f32) {
        let Some(one) = Glides::of(i).filter(|_| i.kind == Kind::Next || i.parts[0].is_some()).and_then(|key| self.was.get(&key)) else { return (0.0, 0.0) };
        let left = left_of(one.since, now);
        (one.grew.0 * left, one.grew.1 * left)
    }

    /// Where the chip just used goes as `next` takes its place: on by as far as that one comes, or a card's width to the
    /// right where none does.
    fn way_out(&self, next: &Item) -> (f32, f32) {
        let from = Glides::of(next).and_then(|key| self.was.get(&key)).map_or((0.0, 0.0), |one| one.from);
        if from == (0.0, 0.0) { (next.at.w, 0.0) } else { (-from.0, -from.1) }
    }

    /// The cards of a hand being shuffled: each that has landed is counted; and where things don't move (`motion`), each
    /// stays what it was till then.
    fn shuffle(&mut self, items: &mut [Item], motion: bool) {
        for i in items.iter_mut().filter(|i| i.kind == Kind::Chip && !i.beside) {
            let Some(slot) = i.slot else { continue };
            let (landed, was) = self.landed.entry(slot).or_default();
            *landed += i32::from(*was && !i.shuffled);
            *was = i.shuffled;
            match self.before.get(&slot) {
                Some(before) if i.shuffled && !motion => *i = Item { at: i.at, shuffled: true, ..before.clone() },
                _ if !i.shuffled => drop(self.before.insert(slot, i.clone())),
                _ => {}
            }
        }
    }
}

/// How far a counter hit's plate goes as it leaves, in units (`CounterHit` in deck.slint comes as far).
const COUNTER_GOES: f32 = 160.0;

/// How far a telop comes, and goes on as it leaves, in units.
const TELOP_GOES: f32 = 64.0;

/// How much of a telop shows where its light is `lit`: it fades in over [`bands::SWEEP`], eased as what sweeps is.
fn swept(lit: f32) -> f32 {
    bands::eased(Duration::ZERO, bands::SWEEP, super::motion::SET_PIECE.mul_f32(1.0 - lit.clamp(0.0, 1.0)), true)
}

/// How far, and which way, a telop comes from: its side's (`k`: whose it is). It goes as far on.
fn telop_way(k: u8) -> f32 {
    if k == 0 { -TELOP_GOES } else { TELOP_GOES }
}

/// The telops under the plates, a counter hit's plate, and the word for a Program Advance: one that goes leaves over [`bands::SWEEP`], a telop
/// on the way it came ([`telop_way`]) and a counter hit on toward who was hit; the word over [`bands::LEAVE`].
#[derive(Default)]
struct Telops {
    up: [Option<(Item, Option<Duration>)>; 4],
    /// The ticks the chip just used has left of its showing, and how many have been used: each comes as the first did,
    /// the same chip again too.
    left: u8,
    again: i32,
    /// The other's as it was drawn last, and the one it sent off as it was then, until that is gone.
    was: Option<DeckItem>,
    under: Option<DeckItem>,
}

impl Telops {
    /// Which of them an item is.
    fn of(kind: Kind) -> Option<usize> {
        match kind {
            Kind::Telop(k) => Some(k as usize),
            Kind::CounterHit(_) => Some(2),
            Kind::Advance => Some(3),
            _ => None,
        }
    }

    /// Tells in `items` a chip just used from the one before it, which may still be up or on its way out: `left`, its ticks left.
    fn count(&mut self, items: &mut [Item], left: u8) {
        // (A few more are a rollback's.)
        if left > self.left.saturating_add(4) {
            self.again += 1;
        }
        self.left = left;
        if let Some(i) = items.iter_mut().find(|i| i.kind == Kind::Telop(1) && !i.dim) {
            i.value = self.again;
        }
    }

    /// Has the telops of the window's `rows` come in from their sides ([`telop_way`]) as a counter hit's
    /// plate does, fading in, by the light they come with; and the one still up as another comes leaves then, as any does.
    fn come(&mut self, rows: &mut [DeckItem]) {
        for k in 0..2 {
            let item = &mut rows[TELOPS + k as usize];
            if item.kind == DeckKind::Telop {
                item.dx += telop_way(k) * item.moves.lit.powi(2);
                item.shows *= swept(item.moves.lit);
            }
        }
        let item = Some(&rows[TELOPS + 1]).filter(|i| i.kind == DeckKind::Telop).cloned();
        let anew = |i: &DeckItem| i.moves.lit > self.was.as_ref().map_or(0.0, |was| was.moves.lit);
        if item.as_ref().is_some_and(anew) {
            self.under = self.was.take();
        }
        let gone = item.as_ref().map_or(1.0, |i| swept(i.moves.lit));
        self.under.take_if(|_| gone >= 1.0);
        if let Some(under) = &self.under {
            // (From where it was, which may be on its way in or out.)
            let mut under = under.clone();
            under.dx += (-telop_way(1) - under.dx) * gone;
            under.shows *= 1.0 - gone;
            under.moves.lit *= 1.0 - gone;
            rows[UNDER] = under;
        }
        self.was = item;
    }

    /// Keeps in `items` a telop on its way out, and says how far out each is.
    fn follow(&mut self, items: &mut Vec<Item>, now: Duration, motion: bool) -> [f32; 4] {
        std::array::from_fn(|k| {
            if let Some(i) = items.iter().find(|i| Telops::of(i.kind) == Some(k)) {
                self.up[k] = Some((*i, None));
                return 0.0;
            }
            let Some((was, since)) = &mut self.up[k] else { return 0.0 };
            let over = if was.kind == Kind::Advance { bands::LEAVE } else { bands::SWEEP };
            let gone = bands::eased(*since.get_or_insert(now), over, now, motion);
            if gone < 1.0 {
                items.push(*was);
            } else {
                self.up[k] = None;
            }
            gone
        })
    }
}

/// The window's rows, one to a piece for the whole battle: a piece that comes or goes moves no other's row, so what
/// the window animates as a row's values change is that piece's own change. In the order they are drawn.
const GAUGE: usize = 0;
const CLOCK: usize = 1;
/// The navi changes left, a tab that comes from under the party's two buttons.
const CHANGES: usize = 2;
/// The plates, over the gauge's ends, and those buttons.
const PLATES: usize = CHANGES + 1;
const SWITCHES: usize = PLATES + 2;
const MENU: usize = SWITCHES + 2;
const BUSTER: usize = MENU + 1;
const BLANKS: usize = BUSTER + 1;
const CARDS: usize = BLANKS + 10;
const BESIDE: usize = CARDS + 10;
const FORMS: usize = BESIDE + 6;
const PAD: usize = FORMS + 8;
/// The chip just used, under the one that takes its place.
const LEAVES: usize = PAD + 4;
/// The telop another sends off, under that one until it is gone.
const UNDER: usize = LEAVES + 1;
const REST: usize = UNDER + 1;
/// The telops, the player's and the other's.
const TELOPS: usize = REST + 4;
const NEXT: usize = REST + 3;
/// The two of a party's members that trade places: the one that goes to its button, and over it the one that comes to the
/// player's plate.
const GOES: usize = REST + 7;
const COMES: usize = REST + 12;
const ROWS: usize = COMES + 1;

/// The row each item has: its own, or for the cards and the buttons its slot's, or for the forms and the pad its place among them.
fn rows(items: &[Item]) -> Vec<Option<usize>> {
    let (mut forms, mut pad) = (0, 0);
    let next = |n: &mut usize, from: usize, to: usize| {
        *n += 1;
        Some(from + *n - 1).filter(|&row| row < to)
    };
    items
        .iter()
        .map(|i| match i.kind {
            Kind::Me => Some(PLATES),
            Kind::Foe => Some(PLATES + 1),
            Kind::Switch(k) => Some(SWITCHES + k as usize),
            // (In the switches' place: no battle has both.)
            Kind::BackSpecial => Some(SWITCHES),
            Kind::ChargedMove => Some(SWITCHES + 1),
            // (The turn over the gauge.)
            Kind::Gauge => Some(GAUGE),
            Kind::Clock => Some(CLOCK),
            Kind::Menu => Some(MENU),
            Kind::Buster => Some(BUSTER),
            // (By its slot, 8 to 11, so one that goes moves no other's.)
            Kind::Chip | Kind::Button(_) if i.beside => i.slot.map(|s| BESIDE + s as usize - 8).filter(|&row| row < FORMS),
            // (Over the button it goes to.)
            Kind::Chip if i.held => Some(REST + 8),
            // (Under every card: one on its way goes over them.)
            Kind::Blank => i.slot.map(|s| BLANKS + s as usize).filter(|&row| row < CARDS),
            Kind::Chip => i.slot.map(|s| CARDS + s as usize).filter(|&row| row < BESIDE),
            Kind::Button(_) => None,
            Kind::FormTab => Some(BESIDE + 4),
            Kind::Form => next(&mut forms, FORMS, PAD),
            Kind::Direction => next(&mut pad, PAD, LEAVES),
            Kind::Ok => Some(REST),
            Kind::Waiting => Some(REST + 1),
            Kind::Custom => Some(REST + 2),
            Kind::Next => Some(NEXT),
            Kind::Telop(k) => Some(TELOPS + k as usize),
            Kind::Description => Some(REST + 6),
            Kind::SwitchesLeft => Some(CHANGES),
            Kind::CounterHit(_) => Some(REST + 9),
            Kind::Mic => Some(REST + 10),
            Kind::Advance => Some(REST + 11),
            // (Their own lists: `bands`, `dimming`.)
            Kind::Banner(_) | Kind::Dimming(_) | Kind::CutIn(_) => None,
        })
        .collect()
}

/// What a press on an item does, but the custom screen's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// Holds a button of the pad, by its bit.
    Key(u8),
    Menu,
}

/// The press an item takes, if it is one of the pad's keys.
fn press_of(item: &Item) -> Option<Press> {
    match item.kind {
        Kind::Menu => Some(Press::Menu),
        // (Its bit: `Buttons::MIC`.)
        Kind::Mic => Some(Press::Key(13)),
        // (The switches' bits: `Buttons::SWITCHES`.)
        Kind::Switch(k) => Some(Press::Key(14 + k)),
        // (Either switches it.)
        Kind::ChargedMove => Some(Press::Key(15)),
        // (The rules': `Player::ask_switch`'s 2.)
        Kind::BackSpecial => Some(Press::Key(14)),
        _ if !item.keys.is_empty() => Some(Press::Key(item.keys.bits().trailing_zeros() as u8)),
        _ => None,
    }
}

/// The deck's room in a battle `width` by `height` units, laid out as the window is.
/// `touch`: a phone's, whose fight has its pad there.
pub fn room(width: f32, height: f32, phone: bool, sideways: bool, touch: bool) -> Room {
    let shape = if phone {
        Outline::Upright
    } else if sideways {
        Outline::Sideways
    } else {
        Outline::Wide
    };
    Room { shape, width, height, touch: phone || touch, seat: Seat::Alone }
}

/// Where a deck is shown: the window's own ([`DeckView`]), or the other console's beside it ([`OtherDeck`]).
pub trait Shows {
    fn shown(&self) -> bool;
    fn show(&self, shown: bool);
    fn items(&self, items: ModelRc<DeckItem>);
    fn dark(&self, dark: f32);
    fn stage(&self, stage: f32);
    fn bands(&self, bands: BandsShown);
    fn dimming(&self, dimming: DimmingShown);

    /// The window's own, where this is it: what else of the window goes round the deck is told it.
    fn window(&self) -> Option<&DeckView<'_>> {
        None
    }
}

macro_rules! shows {
    ($view:ident $(, $window:item)?) => {
        impl Shows for $view<'_> {
            fn shown(&self) -> bool {
                self.get_shown()
            }
            fn show(&self, shown: bool) {
                self.set_shown(shown);
            }
            fn items(&self, items: ModelRc<DeckItem>) {
                self.set_items(items);
            }
            fn dark(&self, dark: f32) {
                self.set_dark(dark);
            }
            fn stage(&self, stage: f32) {
                self.set_stage(stage);
            }
            fn bands(&self, bands: BandsShown) {
                self.set_bands(bands);
            }
            fn dimming(&self, dimming: DimmingShown) {
                self.set_dimming(dimming);
            }
            $($window)?
        }
    };
}

shows!(OtherDeck);
shows!(
    DeckView,
    fn window(&self) -> Option<&DeckView<'_>> {
        Some(self)
    }
);

impl DeckState {
    /// The deck isn't shown.
    pub fn hide(&mut self, view: &dyn Shows, touch: &mut TouchPad) {
        if view.shown() {
            view.show(false);
            view.bands(BandsShown::default());
            view.dimming(DimmingShown::default());
            touch.forget();
            *self = DeckState::default();
        }
    }

    /// The battle is somewhere else (a replay was sought through): nothing of what it was is kept but what it is drawn with.
    pub fn forget(&mut self, view: &dyn Shows) {
        view.bands(BandsShown::default());
        view.dimming(DimmingShown::default());
        let was = std::mem::take(self);
        *self = DeckState { shown: was.shown, buttons: was.buttons, faces: was.faces, soul_time: was.soul_time, ..DeckState::default() };
    }

    /// Tell the window the deck as the battle stands, and the fingers where its keys are.
    /// `corner`: the battle's own corner in the window, which the keys' places are from.
    pub fn show(&mut self, view: &dyn Shows, player: &mut dyn Decked, room: Room, touch: &mut TouchPad, corner: (f32, f32), made: Made) {
        if !view.shown() {
            touch.forget();
            view.items(ModelRc::from(self.shown.clone()));
            view.show(true);
        }
        let mut items = player.deck_items();
        if made.bindings.is_none() {
            // (The viewer has a menu of its own.)
            items.retain(|i| i.kind != Kind::Menu);
        }
        // (Nobody plays in a replay, and an act may have no key.)
        let keyed = made.bindings.is_some_and(|b| !b.key_cap(Acts::MIC).is_empty() || b.pad_drawn(Acts::MIC, &[]).icon != nettai_ui::PadIcon::None);
        if !keyed && !room.touch && let Some(i) = items.iter_mut().find(|i| i.kind == Kind::Mic) {
            i.at.w -= nettai_frontend::deck::MIC_KEY;
        }
        if let Some(window) = view.window() {
            self.around(window, room, &items, &made);
            window.set_clock(made.now.as_millis() as i64);
        }
        self.beast = {
            let side = player.battle().setup.local_side;
            let b = player.battle();
            let worn = b.stats[side as usize & 1].form;
            let picked = |i: &Item| i.picked > 0 && matches!(i.kind, Kind::Button(button) if b.content.defs.button(button).name == "beast_out");
            b.content.form(worn).traits.contains(FormTraits::SHOWS_TARGET_MARKER) || items.iter().any(picked)
        };
        let paused = items.iter().any(|i| i.kind == Kind::Clock && i.on);
        let mut at = At { now: made.now, motion: made.motion, moving: false };
        view.stage(1.0 - nettai_render::render::screen_fade(player.battle()).share());
        view.dark(self.dark.go(if paused { 1.0 } else { 0.0 }, SETTLE, Ease::Linear, &mut at));
        if room.seat == Seat::Right {
            // (The left one's deck says the rest; this one's plate, which is all its own player sees of it, is here.)
            items.retain(|i| matches!(i.kind, Kind::Me | Kind::Blank | Kind::Chip | Kind::Button(_) | Kind::FormTab | Kind::Form | Kind::Ok | Kind::Waiting | Kind::Next | Kind::Description | Kind::Advance | Kind::Switch(_) | Kind::SwitchesLeft | Kind::ChargedMove | Kind::BackSpecial));
        }
        if room.seat == Seat::Left {
            items.retain(|i| i.kind != Kind::Foe);
        }
        // The keys' places. (The menu's isn't a key: its tap is the pointer's.)
        touch.lay(items.iter().filter_map(|i| match press_of(i)? {
            Press::Key(bit) => {
                let at = reach(i);
                Some((bit, Rect { x: corner.0 + at.x, y: corner.1 + at.y, w: at.w, h: at.h }))
            }
            Press::Menu => None,
        }));
        let on = |p: Option<(f32, f32)>, i: &Item| p.is_some_and(|(x, y)| reach(i).holds(x, y)) && takes(i);
        if let Some(window) = view.window() {
            window.set_hand(items.iter().any(|i| on(self.over, i)));
        }
        let side = player.battle().setup.local_side;
        let emotion = self.emotion(player, side);
        let plates = [(side, 0), (side ^ 1, 1)].map(|(of, k)| plated(player.battle(), of, side, &self.plates[k]));
        let replated = std::mem::replace(&mut self.plates, plates.clone()) != plates;
        let black = flickers(&player.battle().consoles[side as usize & 1].emotion_window, made.motion);
        let flickered = std::mem::replace(&mut self.black, black) != black;
        self.field(player.battle(), side, &mut items);
        self.banner(view, player.battle(), side, &items, room, &made);
        self.dim(view, player.battle(), &items, room, &made);
        self.telops.count(&mut items, player.battle().used_chip_for(side).map_or(0, |used| used.ticks));
        let gone = self.telops.follow(&mut items, made.now, made.motion && !player.battle().hud_hidden.gauge);
        let focus = !room.touch || self.keyed || made.bindings.is_none();
        self.glides.shuffle(&mut items, made.motion);
        let moved = self.glides.follow(&items, room, made.now, made.motion);
        let moved: Vec<Moved> = items
            .iter()
            .zip(moved)
            .map(|(i, moved)| match i.kind {
                // (On the way it came.)
                Kind::Telop(k) => (i, (-telop_way(k) * gone[k as usize], 0.0, 1.0 - gone[k as usize])),
                // (On the way it came: from who landed it to who was hit.)
                Kind::CounterHit(who) => (i, (if who == 1 { -COUNTER_GOES } else { COUNTER_GOES } * gone[2], 0.0, 1.0 - gone[2])),
                Kind::Advance => (i, (0.0, 0.0, 1.0 - gone[3])),
                _ => (i, moved),
            })
            .map(|(i, (dx, dy, shows))| {
                // (The pointer is on a held card where it is on its button.)
                let i = items.iter().find(|b| i.held && b.on && matches!(b.kind, Kind::Button(_))).unwrap_or(i);
                Moved { dx, dy, shows, grown: self.glides.grown(i, made.now), over: !room.touch && on(self.over, i), down: on(self.down, i) }
            })
            .collect();
        // (The chip just used goes out ahead of the next one, as it was drawn last.)
        let next = items.iter().find(|i| i.kind == Kind::Next);
        let slot = next.map(|i| i.slot);
        if let Some((Some(_), next)) = self.next.zip(next).filter(|&(was, i)| was != i.slot && made.motion)
            && let Some(was) = self.shown.row_data(NEXT)
        {
            let item = DeckItem { x: was.x + was.dx, y: was.y + was.dy, key: Default::default(), pad: Default::default(), focus: false, over: false, down: false, held: false, ..was };
            self.leaving = Some(Leaving { item, by: self.glides.way_out(next), since: made.now });
        }
        self.next = slot;
        let leaves = self.leaving.is_some();
        self.leaving.take_if(|l| next.is_none() || made.now.saturating_sub(l.since) >= GLIDE);
        let of = (items, moved, made.held, made.lang, focus);
        let party = made.party.shown;
        if self.made_of.as_ref() == Some(&of) && !emotion && !replated && !flickered && !party && !leaves && !self.moving {
            return;
        }
        let b = player.battle();
        let mut now = vec![DeckItem { kind: DeckKind::Nothing, ..Default::default() }; ROWS];
        // (A card a button holds, and how much of its way there is left.)
        let held = of.0.iter().zip(&of.1).find(|(i, _)| i.held).map(|(i, moved)| {
            let from = of.0.iter().find(|b| b.kind == Kind::Blank && b.slot == i.slot).map_or(i.at, |b| b.at).middle();
            let way = (from.0 - i.at.middle().0).hypot(from.1 - i.at.middle().1);
            (i, if way > 0.0 { (moved.dx.hypot(moved.dy) / way).min(1.0) } else { 0.0 })
        });
        let of_held = |h: &Item, i: &Item| i.held || i.on && i.at == h.at && matches!(i.kind, Kind::Button(_));
        for ((original, moved), row) in of.0.iter().zip(&of.1).zip(rows(&of.0)) {
            let Some(row) = row else { continue };
            let mut item = self.item(b, side, original, &made, room, focus);
            (item.dx, item.dy, item.shows) = (moved.dx, moved.dy, moved.shows);
            (item.over, item.down) = (moved.over, moved.down);
            let (wider, taller) = moved.grown;
            (item.width, item.height) = (item.width + wider, item.height + taller);
            (item.x, item.y) = (item.x - wider / 2.0, item.y - taller / 2.0);
            if original.parts[0].is_some() {
                // (All the room the window's `Card` and `Main` have for it.)
                let factor = made.redrawn.unwrap_or(1.0);
                let size = [item.width - 2.0, item.height - ART_LEAVES].map(|v| (v * factor).round().max(1.0) as u32);
                item.picture = made.kit.pictures.advance(&original.parts, made.redrawn.is_some(), size);
                item.redrawn = made.redrawn.is_some();
            }
            // (It grows from its size in the hand to the button's, which goes from under it once it is there.)
            if let Some((held, on_way)) = held.filter(|(h, _)| h.held && of_held(h, original)) {
                if original.held {
                    let from = of.0.iter().find(|i| i.kind == Kind::Blank && i.slot == held.slot).map_or(held.at, |i| i.at);
                    item.width = held.at.w + (from.w - held.at.w) * on_way;
                    item.x += (held.at.w - item.width) / 2.0;
                    // (The button's focus is the card's once it is there.)
                    item.focus = on_way == 0.0 && focus && of.0.iter().any(|i| !i.held && of_held(held, i) && i.focus);
                } else if on_way == 0.0 {
                    item.shows = 0.0;
                }
            }
            now[row] = item;
        }
        if let Some(Leaving { item, by, since }) = &self.leaving {
            let gone = 1.0 - left_of(*since, made.now);
            let shows = 1.0 - made.now.saturating_sub(*since).as_secs_f32() / GLIDE.as_secs_f32();
            now[LEAVES] = DeckItem { dx: by.0 * gone, dy: by.1 * gone, shows: shows.max(0.0), ..item.clone() };
        }
        let mut at = At { moving: false, ..at };
        // (The right one of two decks on one screen has its own player's plate at the right.)
        let [own, other] = self.fielded.map(|(member, _)| member);
        let members = if room.seat == Seat::Right { [other, own] } else { [own, other] };
        self.motion.follow(&mut now, members, &mut at);
        // (The turn is over the gauge, and dark where that is light.)
        let gauge = now[GAUGE].clone();
        let clock = &mut now[CLOCK];
        (clock.tone, clock.joined) = (gauge.tone, gauge.joined);
        clock.moves = DeckMoves { lit: clock.moves.lit, turn: clock.moves.turn.clone(), ..gauge.moves };
        self.moving = at.moving;
        let named = [made.party.left, made.party.right];
        if let Some((k, way)) = self.trade.follow(own, named, made.now, made.motion) {
            self.moving = true;
            let place = |kind: Kind| of.0.iter().find(|i| i.kind == kind).map(|i| i.at);
            if let (Some(plate), Some(button)) = (place(Kind::Me), place(Kind::Switch(k as u8))) {
                let from = now[PLATES].clone();
                let tile = std::mem::take(&mut now[SWITCHES + k]);
                (now[PLATES].kind, now[SWITCHES + k].kind) = (DeckKind::Nothing, DeckKind::Nothing);
                // (The switch, `plated` of the way to the plate. Its way says that it switched.)
                let on_way = |plated: f32, face: Option<slint::Image>| {
                    let part = |own: f32, plate: f32| own + (plate - own) * plated;
                    DeckItem {
                        x: part(button.x, plate.x),
                        y: part(button.y, plate.y),
                        width: part(button.w, plate.w),
                        height: part(button.h, plate.h),
                        plated,
                        plate: plate.h,
                        picture: face.unwrap_or_default(),
                        element: if from.on { from.element.clone() } else { Default::default() },
                        over: false,
                        down: false,
                        held: false,
                        moves: DeckMoves { lit: 0.0, ..tile.moves.clone() },
                        ..tile.clone()
                    }
                };
                let of = side as usize & 1;
                let face = |plated: f32, whose, mood: &str| {
                    let size = switch_window(button, plate, plated, made.redrawn.unwrap_or(3.0));
                    made.kit.pictures.window_on_way(b, of, whose, size, !tile.on, mood)
                };
                let left = u8::try_from(named[k]).ok().and_then(|at| b.party[of].member(at));
                now[GOES] = DeckItem {
                    tone: if tile.value <= tile.most / 4 { 2 } else { 0 },
                    ..on_way(1.0 - way, left.and_then(|s| face(1.0 - way, (s.navi, s.form, false), "")))
                };
                let comes = on_way(way, face(way, self.plates[0].worn(b, of), &self.plates[0].mood));
                now[COMES] = DeckItem {
                    value: from.value,
                    most: from.most,
                    tone: from.tone,
                    moves: DeckMoves { hp: from.moves.hp, trail: from.moves.trail, ..comes.moves.clone() },
                    ..comes
                };
            }
        }
        self.telops.come(&mut now);
        for (row, item) in now.into_iter().enumerate() {
            match self.shown.row_data(row) {
                Some(was) if was == item => {}
                Some(_) => self.shown.set_row_data(row, item),
                None => self.shown.push(item),
            }
        }
        self.made_of = Some(of);
    }

    /// Tell the window what else goes round the deck, in its `room`.
    fn around(&self, view: &DeckView, room: Room, items: &[Item], made: &Made) {
        view.set_motion(made.motion);
        view.set_foot(room.foot().0);
        let (right, top) = room.corner();
        view.set_corner_right(right);
        view.set_corner(top);
        let foe = room.foe();
        view.set_foe_x(foe.x);
        view.set_foe_y(foe.y);
        view.set_foe_width(foe.w);
        view.set_foe_height(foe.h);
        let warning = room.warning();
        view.set_warning_x(warning.x);
        view.set_warning_y(warning.y);
        view.set_warning_width(warning.w);
        view.set_warning_height(warning.h);
        view.set_warned(room.warned());
        let acts = room.acts().filter(|_| items.iter().any(|i| i.kind == Kind::Ok));
        let acts = acts.zip(made.bindings);
        view.set_acts(acts.is_some());
        if let Some(((x, y), bindings)) = acts {
            view.set_acts_x(x);
            view.set_acts_y(y);
            view.set_pad_choose(bindings.pad_drawn(Acts::CHOOSE, &[]));
            view.set_pad_back(bindings.pad_drawn(Acts::TAKE_BACK, &[]));
            view.set_pad_details(bindings.pad_drawn(Acts::DETAILS, &[]));
        }
        // (Upright a description has the notice's place.)
        let described = room.shape == Outline::Upright && items.iter().any(|i| i.kind == Kind::Description);
        let notice = room.notice(items.iter().any(|i| i.kind == Kind::ChargedMove || matches!(i.kind, Kind::Switch(_)) && !room.touch));
        view.set_notice_x(notice.x);
        view.set_notice_y(notice.y);
        view.set_notice_width(notice.w);
        view.set_notice_height(if described { 0.0 } else { notice.h });
    }

    /// Tell the window the banners as they are drawn now.
    fn banner(&mut self, view: &dyn Shows, b: &Battle, side: u8, items: &[Item], room: Room, made: &Made) {
        let found = items.iter().find_map(|i| match i.kind {
            Kind::Banner(says) => Some((says, i.at)),
            _ => None,
        });
        if let Some((_, at)) = found {
            self.band_at = at;
            if found.is_some_and(|(says, _)| says.ends_battle()) {
                // (Over the field, the battle there being over: on its middle, or the window's where that is higher.)
                let field = room.foot().1 - made.field;
                self.end_high = (field * END_BAND).max(LEAST_BAND);
                let middle = (made.field + field / 2.0).min(room.height * END_MIDDLE);
                (self.bands_shown.end_y, self.bands_shown.end_height) = (middle - self.end_high / 2.0, self.end_high);
            } else {
                // (On the dimming band's middle line, which ends at the field.)
                let dimming = room.dimming();
                (self.bands_shown.y, self.bands_shown.height) = ((dimming.y + (over_field(dimming, made) - at.h) / 2.0).max(dimming.y), at.h);
            }
        }
        // (The last banner stays until the result's screen has come over it.)
        if made.result_follows && self.told_at.is_none() && b.result_told(side).is_some() {
            self.told_at = Some(made.now);
        }
        let stays = self.told_at.is_some_and(|since| made.now.saturating_sub(since) < RESULT_COMES);
        let says = found.map(|(says, _)| says).or_else(|| self.bands.last().filter(|_| stays));
        let (bands, edges) = self.bands.follow(says, made.now, made.motion);
        if bands.is_empty() && self.banded.is_empty() {
            return;
        }
        self.bands_shown.edges = ModelRc::new(VecModel::from(edges));
        let over = |band: &Band| if band.says.ends_battle() { (band.to - band.from) * band.halves } else { 0.0 };
        self.bands_shown.stays = self.told_at.is_some();
        self.bands_shown.end_shade = bands.iter().map(over).sum::<f32>().min(1.0);
        if bands == self.banded {
            view.bands(self.bands_shown.clone());
            return;
        }
        let names = Names::of(&b.content, made.graphics);
        // (A side's art at its end of the judge's.)
        let art = |mine: bool| {
            let Some(f) = made.redrawn else { return Default::default() };
            let high = self.end_high;
            let size = |units: f32| (units * f).round().max(1.0) as u32;
            let whose = if mine { side } else { side ^ 1 } as usize & 1;
            made.kit.pictures.on_band(b, whose, size((3.0 * high).min(self.band_at.w * ART)), size(high), mine).unwrap_or_default()
        };
        let shown: Vec<DeckBand> = bands
            .iter()
            .map(|band| {
                let mut out = DeckBand { tone: tone(band.says), from: band.from, to: band.to, halves: band.halves, push: band.push, end: band.says.ends_battle(), ..Default::default() };
                out.kind = match band.says {
                    Announcement::Round(n) => {
                        out.number = n as i32;
                        BandKind::Round
                    }
                    Announcement::Turn(n) => {
                        out.number = n as i32;
                        BandKind::Turn
                    }
                    Announcement::FinalTurn => BandKind::FinalTurn,
                    Announcement::TimeUp => BandKind::TimeUp,
                    Announcement::Draw => BandKind::Draw,
                    Announcement::Judge { taken: [mine, theirs], .. } => {
                        (out.mine, out.theirs) = (mine.min(9999) as i32, theirs.min(9999) as i32);
                        out.tone = judged(band.says).map_or(BandTone::Even, |won| if won { BandTone::Mine } else { BandTone::Theirs });
                        (out.art_mine, out.art_theirs) = (art(true), art(false));
                        BandKind::Judge
                    }
                    Announcement::Result(words) => {
                        out.navi = names.navi(b.stats[side as usize & 1].navi).into();
                        match words {
                            ResultWords::NaviWins => BandKind::NaviWins,
                            ResultWords::YouWin => BandKind::YouWin,
                            ResultWords::EnemyDeleted => BandKind::EnemyDeleted,
                            ResultWords::NaviDeleted => BandKind::NaviDeleted,
                            ResultWords::YouLose => BandKind::YouLose,
                        }
                    }
                };
                out
            })
            .collect();
        self.bands_shown.bands = ModelRc::new(VecModel::from(shown));
        view.bands(self.bands_shown.clone());
        self.banded = bands;
    }

    /// Tell the window the dimming band as it is drawn now.
    fn dim(&mut self, view: &dyn Shows, b: &Battle, items: &[Item], room: Room, made: &Made) {
        let shown = self.dimming.follow(items, made.now, made.motion);
        let Some(shown) = shown else {
            if self.dimmed.take().is_some() {
                view.dimming(DimmingShown::default());
            }
            return;
        };
        // (Down to the field, where there is room over it.)
        let at = shown.sides.iter().flatten().next().map_or(Place::default(), |s| s.item.at);
        let height = over_field(at, made);
        if self.dimmed == Some((shown, height)) {
            return;
        }
        let names = Names::of(&b.content, made.graphics);
        let side = |k: usize| {
            let Some(s) = shown.sides[k] else { return DimmingSide { wedge: shown.wedges[k], ..Default::default() } };
            let i = &s.item;
            // (Three times as wide as it is high: most of the art's width, and enough of its height for a face.)
            let factor = made.redrawn;
            let high = (height * factor.unwrap_or(1.0)).round().max(1.0) as u32;
            DimmingSide {
                shown: true,
                name: i.chip.map_or("????".into(), |c| names.chip(c).into()),
                damage: damage(i).into(),
                doubled: doubled(i),
                art: i.chip.map(|c| made.kit.pictures.telop(c, factor.is_some(), [3 * high, high, 0], k == 0)).unwrap_or_default(),
                open: i.on,
                left: if i.most > 0 { (i.value as f32 / i.most as f32).clamp(0.0, 1.0) } else { 0.0 },
                share: s.share,
                flash: s.flash,
                wedge: shown.wedges[k],
            }
        };
        let foe = room.foe();
        view.dimming(DimmingShown {
            shown: true,
            mine: side(0),
            theirs: side(1),
            edge: shown.edge,
            mine_newer: shown.newer == 0,
            gone: shown.gone,
            y: at.y,
            height,
            margin: room.width - foe.x - foe.w,
        });
        self.dimmed = Some((shown, height));
    }

    /// The plates' HP of the navis they show: a party's member that comes in has its own at once, where the game's number
    /// rolls to it from that of the one it comes in for.
    fn field(&mut self, b: &Battle, side: u8, items: &mut [Item]) {
        for (k, kind) in [Kind::Me, Kind::Foe].into_iter().enumerate() {
            let of = (side as usize ^ k) & 1;
            let party = &b.party[of];
            let coming = self.plates[k].coming.and_then(|c| c.member);
            let member = Some(coming.unwrap_or(party.active)).filter(|_| party.has_partners());
            let (was, rolls) = &mut self.fielded[k];
            *rolls |= was.is_some() && *was != member;
            *was = member;
            let own = b.player(of as u8).map(|r| b.objects.get(r));
            let Some((hp, most)) = coming.and_then(|m| party.member(m)).map(|s| (s.hp, s.max_hp)).or(own.map(|o| (o.hp, o.max_hp))) else { continue };
            let Some(i) = items.iter_mut().find(|i| i.kind == kind && i.value >= 0) else { continue };
            if !*rolls {
                continue;
            }
            if coming.is_none() && i.value == i32::from(hp) {
                *rolls = false;
                continue;
            }
            // (Red at a quarter, as the game's.)
            (i.value, i.most, i.tone) = (hp.into(), most.into(), if hp <= most / 4 { 2 } else { 0 });
        }
    }

    /// The turns the player's navi has left in the form its plate shows, by the emotion window's count `window`: how many,
    /// whether it is a form that is counted (`counted_form`), and whether it is a soul's.
    fn turns_left(&mut self, b: &Battle, side: u8, window: Option<u8>) -> Option<(i32, bool, bool)> {
        let Some(c) = self.plates[0].coming else {
            let turns = b.form_turns(side);
            return window.or(turns).map(|count| (count.into(), counted_form(b, side), turns.is_some()));
        };
        if c.member.is_some() {
            return None;
        }
        let traits = b.content.form(c.form).traits;
        if traits.contains(FormTraits::SHOWS_TARGET_MARKER) {
            return window.map(|count| (count.into(), !traits.contains(FormTraits::CONTROLLED), false));
        }
        self.unison_turns(b, side, Some(c.form), c.alternate).map(|turns| (turns, true, true))
    }

    /// The game's emotion window across plate `of`, side `side`'s, at `at`: its face says the emotion. `mine`: the plate at
    /// the left.
    fn window(&self, of: usize, b: &Battle, side: u8, at: Place, mine: bool, made: &Made) -> slint::Image {
        let (side, plate) = (side as usize & 1, &self.plates[of]);
        let size = plate_window(at, made.redrawn.unwrap_or(3.0));
        made.kit.pictures.window(b, side, plate.worn(b, side), size, mine, &plate.mood).unwrap_or_default()
    }

    /// The turns side `side` would be in soul `form` for: the soul's own (EXE4's), or those of the side's setup (EXE5's,
    /// which programs and patch cards change), but 1 in Chaos Unison (`alternate`).
    fn unison_turns(&mut self, b: &Battle, side: u8, form: Option<FormHandle>, alternate: bool) -> Option<i32> {
        let defs = &b.content.defs;
        // (Asked with none on offer yet too: it takes a moment, which the first pick shouldn't.)
        let set = *self.soul_time[side as usize & 1].get_or_insert_with(|| {
            let overview = nettai_frontend::party::overview(b, side)?;
            overview.stats.iter().find(|s| s.key == "soul_time").map(|s| s.stat.value)
        });
        let own = defs.extension(nettai_content_api::Registry::Form, &defs.form(form?).key, "soul").and_then(|soul| soul.field("turns").int());
        match own {
            Some(turns) => i32::try_from(turns).ok(),
            None if alternate => set.map(|_| 1),
            None => set,
        }
    }

    /// The emotion window anew, where it changed.
    fn emotion(&mut self, player: &mut dyn Decked, side: u8) -> bool {
        let Some(now) = player.emotion_window(side) else {
            // (A navi deleted as the round is decided leaves its face on the plate, as it was last.)
            let b = player.battle();
            let stays = b.is_decided() && !b.hud_hidden.emotion_window;
            return !stays && self.emotion.take().is_some();
        };
        if self.emotion.as_ref() == Some(&now) {
            return false;
        }
        self.emotion = Some(now);
        true
    }

    /// The faces of the Crosses there are to choose from, side by side on a button at `at`, each leaning over the one
    /// before it; and whether they are the collection's art.
    fn faces(&mut self, b: &Battle, side: u8, at: Place, made: &Made) -> (ModelRc<slint::Image>, bool) {
        let forms: Vec<FormHandle> = b.form_list(side).map_or_else(Vec::new, |l| l.forms.iter().take(l.count as usize).copied().flatten().collect());
        let shape = made.redrawn.map(|f| button_shape(at, f)).unwrap_or_default();
        let of = (forms, shape, self.beast);
        if self.faces.as_ref().is_none_or(|(was, ..)| *was != of) {
            let pictures = &made.kit.pictures;
            let count = of.0.len();
            let lean = made.redrawn.map_or(0, |f| (6.0 * f).round() as u32);
            let art = |(k, &form): (usize, &FormHandle)| {
                let last = k + 1 == count;
                let shape = Shape {
                    width: shape.width / count as u32 + if last { 0 } else { lean },
                    slant: if k == 0 { 0 } else { lean },
                    corner: if last { shape.corner } else { 0 },
                    ..shape
                };
                let key = nettai_content_api::keys::local(&b.content.defs.form(form).key);
                let beast = of.2.then(|| pictures.portrait(Whose::Button("beast_out", key), shape)).flatten();
                beast.or_else(|| pictures.portrait(Whose::Face(key), shape))
            };
            let drawn = made.redrawn.and_then(|_| of.0.iter().enumerate().map(art).collect::<Option<Vec<_>>>());
            let redrawn = drawn.is_some();
            let faces = drawn.unwrap_or_else(|| of.0.iter().map(|&form| pictures.face(form, None)).collect());
            self.faces = Some((of, ModelRc::new(VecModel::from(faces)), redrawn));
        }
        self.faces.as_ref().map(|(_, faces, redrawn)| (faces.clone(), *redrawn)).unwrap_or_default()
    }

    /// An item as the window draws it.
    fn item(&mut self, b: &Battle, side: u8, i: &Item, made: &Made, room: Room, focus: bool) -> DeckItem {
        let content = &b.content;
        let names = Names::of(content, made.graphics);
        let pictures = &made.kit.pictures;
        let hint = |out: &mut DeckItem, act: Acts| {
            if let Some(bindings) = made.bindings.filter(|_| !room.touch) {
                (out.key, out.pad) = (bindings.key_cap(act).into(), bindings.pad_drawn(act, &[]));
            }
        };
        let mut out = DeckItem {
            x: i.at.x,
            y: i.at.y,
            width: i.at.w,
            height: i.at.h,
            code: i.code.map(String::from).unwrap_or_default().into(),
            damage: damage(i).into(),
            doubled: doubled(i),
            beside: i.beside,
            picked: i.picked as i32,
            dim: i.dim,
            focus: i.focus && focus,
            on: i.on,
            // (The next chip's not while a press doesn't use it.)
            held: !(i.kind == Kind::Next && i.dim) && matches!(press_of(i), Some(Press::Key(bit)) if made.held.contains(Buttons::from_bits_retain(1 << bit))),
            regular: i.regular,
            uses: i.uses as i32,
            value: i.value,
            most: i.most,
            seconds: i.seconds as i32,
            tone: i.tone as i32,
            last: i.last,
            fresh: i.fresh,
            turns_left: i.turns_left as i32,
            joined: i.joined,
            ..Default::default()
        };
        if let Some(chip) = i.chip {
            let data = content.chip(chip);
            // (A card's line has no room for most whole names.)
            out.text = if i.fresh && i.parts[0].is_some() { names.chip(chip) } else { names.chip_short(chip) }.into();
            // (Up to the line round the card.)
            let redrawn = made.redrawn.filter(|_| matches!(i.kind, Kind::Chip | Kind::Next)).and_then(|factor| pictures.redrawn(chip, ((i.at.w - 2.0) * factor).round() as u32));
            out.redrawn = redrawn.is_some();
            out.picture = redrawn.unwrap_or_else(|| pictures.art(chip));
            out.icon = pictures.icon(chip);
            out.element = pictures.chip_element(chip, made.redrawn.map(|f| (ELEMENT * f).round() as u32));
            out.class = match data.class {
                ChipClass::ProgramAdvance => DeckClass::Advance,
                _ if data.flags.contains(ChipFlags::DARK) => DeckClass::Dark,
                ChipClass::Mega => DeckClass::Mega,
                ChipClass::Giga => DeckClass::Giga,
                _ => DeckClass::Standard,
            };
        }
        if let Some(c) = i.mixed {
            out.mixed = pictures.strip_art(c, made.redrawn);
        }
        if i.kind == Kind::Next && out.doubled {
            // (In the color of the emotion that doubles it.)
            out.mood_line = slint::Color::from_argb_encoded(if self.plates[0].mood == "angry" { ANGRY_COLOR } else { FULL_SYNCHRO_COLOR });
            out.moody = true;
        }
        if let Some(form) = i.form {
            let key = nettai_content_api::keys::local(&content.defs.form(form).key);
            // (In the list, what tells it from the others; and the collection's art, where there is some.)
            // (In Beast Out it is the form's own beast, by its art, and by its name where that is all there is to read.)
            let beast = Whose::Button("beast_out", key);
            let beast_name = self.beast.then(|| pictures.listed_name(beast, made.lang)).flatten();
            let listed = match i.kind {
                Kind::Form => pictures.listed_name(Whose::Form(key), made.lang),
                Kind::FormTab => beast_name,
                _ => None,
            };
            out.text = listed.map_or_else(|| names.form(form).into(), Into::into);
            let art = made.redrawn.and_then(|f| match i.kind {
                Kind::Form => pictures.portrait(if beast_name.is_some() { beast } else { Whose::Face(key) }, listed_shape(i, f)),
                Kind::FormTab if beast_name.is_some() => pictures.portrait(beast, button_shape(i.at, f)),
                _ => pictures.portrait(on_button(key, i.alternate, i.at), button_shape(i.at, f)),
            });
            out.redrawn = art.is_some();
            out.picture = art.unwrap_or_else(|| pictures.face(form, None));
        }
        // (Its key of the number row, in a window.)
        if let (Outline::Wide, false, Some(place), Some(bindings)) = (room.shape, room.touch, i.key, made.bindings) {
            out.key = bindings.row_cap(place).into();
            // (A button that switches does nothing else, where there is something to switch.)
            let switches: &[Acts] = if made.party.shown || !made.party.charged_move.is_empty() { &[Acts::SWITCH_LEFT, Acts::SWITCH_RIGHT] } else { &[] };
            out.pad = hand_act(place).map(|act| bindings.pad_drawn(act, switches)).unwrap_or_default();
        }
        out.kind = match i.kind {
            Kind::Me => {
                let right = room.seat == Seat::Right;
                out.picture = self.window(0, b, side, i.at, !right, made);
                out.black = self.black;
                if let Some(count) = self.emotion.as_ref().map(|window| window.count) {
                    // (What the count is of: a soul's unison, or a beast. Its last turn too, with none after it.)
                    if let Some((count, counted, soul)) = self.turns_left(b, side, count) {
                        (out.uses, out.picked) = (count, counted.into());
                        out.text = if soul { "soul" } else { "" }.into();
                    }
                }
                out.element = i.chip.map_or_else(|| pictures.hidden_icon(), |c| pictures.icon(c));
                if right { DeckKind::Foe } else { DeckKind::Me }
            }
            Kind::Foe => {
                out.picture = self.window(1, b, side ^ 1, i.at, false, made);
                out.element = pictures.hidden_icon();
                DeckKind::Foe
            }
            Kind::Telop(k) => {
                out.on = k == 1;
                // (Its whole name: a line has the room.)
                out.text = i.chip.map_or("????".into(), |c| names.chip(c).into());
                // (Within its frame, two units wide.)
                let factor = made.redrawn.unwrap_or(1.0);
                let size = [2.1 * (i.at.h - 4.0), i.at.h - 4.0, 0.0].map(|v| (v * factor).round().max(0.0) as u32);
                out.picture = i.chip.map(|c| pictures.telop(c, made.redrawn.is_some(), size, k == 0)).unwrap_or_default();
                out.redrawn = made.redrawn.is_some();
                DeckKind::Telop
            }
            Kind::CounterHit(who) => {
                out.on = who == 1;
                DeckKind::CounterHit
            }
            Kind::Clock => DeckKind::Clock,
            Kind::Gauge => DeckKind::Gauge,
            Kind::Blank => DeckKind::Blank,
            Kind::Chip => {
                // (One a button holds is chosen as a pick is. It lights as it lands.)
                out.on = i.held;
                // (What a Program Advance is made of has its place in the picks as it lights, and what is made none.)
                if i.waits || i.parts[0].is_some() {
                    out.picked = 0;
                }
                out.lies = i.lies;
                out.since = i.since.into();
                out.value = i.slot.and_then(|s| self.glides.landed.get(&s)).map_or(0, |l| l.0);
                DeckKind::Chip
            }
            Kind::Button(button) => {
                // (Its name, as the words go by; what it would unite with is its picture.)
                let name = content.defs.button(button).name.as_str();
                // (With no turns of Beast Out left it is Beast Over.)
                let left = self.emotion.as_ref().and_then(|window| window.count);
                let over = name == "beast_out" && left == Some(0);
                let name = if over { "beast_over" } else { name };
                (out.text, out.more) = (name.into(), name.replace('_', " ").into());
                // (A chip it holds is a card in its place.)
                out.on = false;
                // (With nothing to unite with, its word alone.)
                let nothing = name == "soul" && i.form.is_none();
                if name == "soul" {
                    out.uses = self.unison_turns(b, side, i.form, i.alternate).unwrap_or_default();
                }
                if !nothing && i.form.is_none() {
                    let version = nettai_render::custom::button_version(b, side);
                    let art = made.redrawn.zip(version).and_then(|(f, v)| pictures.portrait(Whose::Button(name, v), button_shape(i.at, f)));
                    // (One the app has a drawing for, on stripes of its color: the game's picture of it is its name.)
                    let ground = match name {
                        "scrap" => Some(0x163054),
                        "redeal" => Some(0x3E3480),
                        "arm_change" => Some(0x80_5C14),
                        _ => None,
                    };
                    out.drawn = art.is_none() && ground.is_some();
                    let art = art.or_else(|| Some(pictures.stripes(ground?, button_shape(i.at, made.redrawn.unwrap_or(3.0)))));
                    out.redrawn = art.is_some();
                    out.picture = art.unwrap_or_else(|| self.buttons.entry(button).or_insert_with(|| crate::builds::pictures::image(nettai_render::pictures::button(&made.graphics.game_graphics().view(), b, side, button))).clone());
                }
                if name == "beast_out" {
                    out.uses = left.unwrap_or_default().into();
                }
                DeckKind::Button
            }
            Kind::FormTab => {
                if i.form.is_none() {
                    (out.faces, out.redrawn) = self.faces(b, side, i.at, made);
                }
                DeckKind::FormTab
            }
            Kind::Form => DeckKind::Form,
            Kind::Ok => {
                hint(&mut out, Acts::OK);
                DeckKind::Ok
            }
            Kind::Waiting => DeckKind::Waiting,
            Kind::Advance => {
                out.since = i.since.into();
                DeckKind::Advance
            }
            Kind::Custom => {
                hint(&mut out, Acts::OPEN_CUSTOM);
                DeckKind::Custom
            }
            // (With no chip left there is nothing there, though its key still takes a finger: one may hold it yet.)
            Kind::Next if i.chip.is_none() => DeckKind::Nothing,
            Kind::Next => {
                hint(&mut out, Acts::USE_CHIP);
                DeckKind::Next
            }
            Kind::Buster => DeckKind::Buster,
            Kind::Direction => {
                out.value = i.keys.bits().trailing_zeros() as i32;
                DeckKind::Direction
            }
            Kind::Switch(k) => {
                let at = if k == 0 { made.party.left } else { made.party.right };
                // (Lit as it names another.)
                out.picked = at;
                out.on = room.seat == Seat::Right;
                // (Upright the other is beside the first, at its corner.)
                out.cornered = k == 1 || room.shape != Outline::Upright;
                match usize::try_from(at).ok().and_then(|at| made.party.members.row_data(at)) {
                    Some(m) => {
                        // (Its plain face, as the game's own tabs of the party have it.)
                        let stats = u8::try_from(at).ok().and_then(|at| b.party[side as usize & 1].member(at));
                        let size = switch_window(i.at, i.at, 0.0, made.redrawn.unwrap_or(3.0));
                        out.picture = stats.and_then(|s| pictures.window(b, side as usize, (s.navi, s.form, false), size, !out.on, "")).unwrap_or_default();
                        (out.value, out.most) = (m.hp, m.max_hp);
                    }
                    None => out.dim = true,
                }
                // (A replay's are nobody's.)
                let (key, pad, act) = if k == 0 { (&made.party.left_key, &made.party.left_pad, Acts::SWITCH_LEFT) } else { (&made.party.right_key, &made.party.right_pad, Acts::SWITCH_RIGHT) };
                if !key.is_empty() || *pad != Default::default() {
                    hint(&mut out, act);
                }
                DeckKind::Switch
            }
            Kind::SwitchesLeft => {
                (out.picked, out.uses) = (made.party.switches, made.party.limit);
                out.on = room.seat == Seat::Right;
                DeckKind::SwitchesLeft
            }
            Kind::ChargedMove => {
                (out.text, out.picked) = (made.party.charged_move.clone(), i.value);
                out.on = room.seat == Seat::Right;
                // (A replay's is nobody's.)
                if !made.party.right_key.is_empty() || made.party.right_pad != Default::default() {
                    hint(&mut out, Acts::SWITCH_RIGHT);
                }
                DeckKind::ChargedMove
            }
            Kind::BackSpecial => {
                (out.text, out.picked) = (made.party.back_special.clone(), i.value);
                out.on = room.seat == Seat::Right;
                if !made.party.left_key.is_empty() || made.party.left_pad != Default::default() {
                    hint(&mut out, Acts::SWITCH_LEFT);
                }
                DeckKind::ChargedMove
            }
            Kind::Menu => DeckKind::Menu,
            Kind::Mic => {
                hint(&mut out, Acts::MIC);
                DeckKind::Mic
            }
            // (It has no row: `banner`.)
            Kind::Banner(_) | Kind::Dimming(_) | Kind::CutIn(_) => DeckKind::Nothing,
            Kind::Description => {
                let run = || names.run_message(b.stats[side as usize & 1].navi);
                // (Of neither, it is the navi's word on running, or empty: the cursor is on nothing.)
                let text = i.chip.map(|c| names.chip_description(c)).or_else(|| i.form.map(|f| names.form_description(f))).or_else(|| i.on.then(run)).flatten();
                out.more = text.unwrap_or_default().into();
                // (The whole name, where the deck has the game's short one.)
                if let Some(name) = i.chip.map(|c| names.chip(c)).or_else(|| i.form.map(|f| names.form(f))) {
                    out.text = name.into();
                }
                DeckKind::Description
            }
        };
        out
    }

    /// The pointer at a place on the deck, in units: a press of one of its keys (none: nothing of the pad's), or
    /// the custom screen's to take. True as well for the menu's.
    pub fn point(&mut self, player: &mut Player, touch: &mut TouchPad, kind: PointerKind, button: PointerButton, x: f32, y: f32) -> Option<Press> {
        self.keyed = false;
        let under = player.deck_items().iter().find(|i| reach(i).holds(x, y)).filter(|i| i.kind != Kind::Next || takes(i)).and_then(press_of);
        self.over = (!matches!(kind, PointerKind::Left | PointerKind::Cancel)).then_some((x, y));
        match kind {
            PointerKind::Down => self.down = Some((x, y)),
            PointerKind::Up | PointerKind::Cancel | PointerKind::Left => self.down = None,
            _ => {}
        }
        if self.pressing && matches!(kind, PointerKind::Up | PointerKind::Cancel | PointerKind::Left) {
            self.pressing = false;
            touch.press(None);
            return None;
        }
        if kind == PointerKind::Down && button == PointerButton::Primary && under.is_some() {
            if let Some(Press::Key(bit)) = under {
                self.pressing = true;
                touch.press(Some(bit));
            }
            return under;
        }
        player.point_deck(PointerEvent { kind, button, x, y });
        None
    }

    /// The keys or a gamepad hold something: they are what is played with.
    pub fn keyed(&mut self, keys: Acts, pad: Acts) {
        self.keyed |= !(keys | pad).is_empty();
        self.padded = !pad.is_empty() || (self.padded && keys.is_empty());
    }

    /// A gamepad is what is played with: the focus always shows, as it is all a gamepad has.
    pub fn padded(&self) -> bool {
        self.padded
    }
}

/// Where a press is an item's: its place, and round the menu's small button and a party's switches a little more.
fn reach(i: &Item) -> Place {
    match i.kind {
        // (As much as a finger needs.)
        Kind::Menu => Place::new(i.at.x - 4.0, i.at.y - 4.0, i.at.w + 8.0, i.at.h + 8.0),
        // (Their tab under them too, but not each other's: the first is the one found where they meet.)
        Kind::Switch(0) => Place::new(i.at.x - 6.0, i.at.y - 4.0, i.at.w + 6.0, i.at.h + 4.0),
        Kind::Switch(_) => Place::new(i.at.x, i.at.y, i.at.w + 6.0, i.at.h + 11.0),
        Kind::ChargedMove | Kind::BackSpecial => Place::new(i.at.x, i.at.y - 6.0, i.at.w, i.at.h + 17.0),
        _ => i.at,
    }
}

/// Whether a click does something on an item now.
fn takes(i: &Item) -> bool {
    !i.dim && (i.kind != Kind::Next || i.chip.is_some()) && (i.target.is_some() || press_of(i).is_some())
}

/// An item's damage in words: the chip's, and what the navi adds.
fn damage(i: &Item) -> String {
    let own = match i.damage {
        ShownDamage::None => return String::new(),
        ShownDamage::Unknown => "????".to_string(),
        ShownDamage::Of(n) => n.to_string(),
    };
    if i.bonus > 0 { format!("{own}+{}", i.bonus) } else { own }
}

/// Whether an item's damage has the "×2" after it: the navi doubles it. (A chip that does none has none to double.)
fn doubled(i: &Item) -> bool {
    i.doubled && i.damage != ShownDamage::None
}

#[cfg(test)]
mod tests {
    use super::*;
    use nettai_battle::input::Keys;

    /// A party's plates trade places from the frame both say so, and not as a party or a round is new.
    #[test]
    fn a_switch_trades_the_plates_places() {
        let mut trade = Trade::default();
        let ms = Duration::from_millis;
        assert_eq!(trade.follow(Some(0), [1, 2], ms(0), true), None);
        assert_eq!(trade.follow(Some(2), [1, 0], ms(100), true), Some((1, 0.0)));
        assert_eq!(trade.follow(Some(2), [1, 0], ms(230), true), Some((1, 0.5)));
        assert_eq!(trade.follow(Some(1), [2, 0], ms(240), true), Some((0, 0.0)), "another on its way");
        assert_eq!(trade.follow(Some(1), [2, 0], ms(500), true), None);
        assert_eq!(trade.follow(Some(0), [1, 2], ms(600), true), None, "all of them are new");
        assert_eq!(trade.follow(Some(1), [0, 2], ms(700), false), None, "nothing moves");
    }

    /// A member on its way is what its button has at that end, and what the plate has at the other: its face goes on from the
    /// one to the other.
    #[test]
    fn a_members_face_goes_from_one_place_to_the_other() {
        for (plate, tile) in [(Place::new(64.0, 18.0, 230.0, 54.0), Place::new(64.0, 88.0, 124.0, 40.0)), (Place::new(16.0, 5.0, 172.0, 42.0), Place::new(16.0, 482.0, 117.0, 48.0))] {
            assert_eq!(switch_window(tile, plate, 1.0, 3.0), plate_window(plate, 3.0));
            let mut last = switch_window(tile, plate, 0.0, 3.0);
            for part in 1..=20 {
                let size = switch_window(tile, plate, part as f32 / 20.0, 3.0);
                assert!(size.0 >= last.0 && size.0 - last.0 < 40 && size.1 >= last.1 && size.1 - last.1 < 10, "{last:?}, then {size:?}");
                last = size;
            }
        }
    }

    /// A telop leaves once it is gone, and one in its place doesn't wait for it; with Reduce motion at once.
    #[test]
    fn a_telop_leaves() {
        let telop = |value| Item { value, ..Item::of(Kind::Telop(1)) };
        let (start, mut telops) = (Duration::from_secs(1), Telops::default());
        let mut at = |items: &[Item], after: Duration, motion: bool| {
            let mut items = items.to_vec();
            let gone = telops.follow(&mut items, start + after, motion);
            (items, gone[1])
        };
        assert_eq!(at(&[], Duration::ZERO, true), (vec![], 0.0));
        assert_eq!(at(&[telop(1)], Duration::ZERO, true), (vec![telop(1)], 0.0));
        assert_eq!(at(&[], bands::SWEEP, true), (vec![telop(1)], 0.0));
        let (there, gone) = at(&[], bands::SWEEP * 3 / 2, true);
        assert!(there == [telop(1)] && gone > 0.0 && gone < 1.0);
        assert_eq!(at(&[telop(2)], bands::SWEEP * 3 / 2, true), (vec![telop(2)], 0.0));
        at(&[], bands::SWEEP * 2, true);
        assert!(at(&[], bands::SWEEP * 3, true).0.is_empty());
        at(&[telop(3)], bands::SWEEP * 4, true);
        assert!(at(&[], bands::SWEEP * 4, false).0.is_empty());
    }

    /// A chip used while another's telop is up or leaves comes as that did, the same chip again too; its ticks running out, or a
    /// rollback's few more, are no other chip.
    #[test]
    fn a_chip_used_again_is_told_again() {
        let mut telops = Telops::default();
        let mut at = |left: u8| {
            let mut items = [Item::of(Kind::Telop(1))];
            telops.count(&mut items, left);
            items[0].value
        };
        assert_eq!([60, 59, 40, 42, 41].map(&mut at), [1; 5]);
        assert_eq!([60, 59].map(&mut at), [2; 2]);
        assert_eq!([0, 60, 30, 60].map(&mut at), [2, 3, 3, 4]);
    }

    /// A telop comes in from its side, and one still up leaves as it does.
    #[test]
    fn a_telop_comes_from_its_side() {
        let mut telops = Telops::default();
        let mut at = |text: &str, lit: f32| {
            let mut rows = vec![DeckItem { kind: DeckKind::Nothing, ..Default::default() }; ROWS];
            rows[TELOPS + 1] = DeckItem { kind: DeckKind::Telop, text: text.into(), shows: 1.0, moves: nettai_ui::DeckMoves { lit, ..Default::default() }, ..Default::default() };
            telops.come(&mut rows);
            (rows[TELOPS + 1].dx, (rows[UNDER].kind == DeckKind::Telop).then(|| (rows[UNDER].text.to_string(), rows[UNDER].dx, rows[UNDER].shows)))
        };
        // (The light of a time after it came.)
        let after = |time: Duration| 1.0 - time.as_secs_f32() / crate::battle::motion::SET_PIECE.as_secs_f32();
        let (half, there) = (0.5, after(crate::battle::motion::SET_PIECE));
        assert_eq!(at("Cannon", 1.0), (TELOP_GOES, None));
        let (left, under) = at("Cannon", half);
        assert!((left - TELOP_GOES / 4.0).abs() < 0.1 && under.is_none(), "{left}");
        assert_eq!(at("Cannon", there), (0.0, None));
        assert_eq!(at("Cannon", 0.0), (0.0, None));
        assert_eq!(at("Sword", 1.0), (TELOP_GOES, Some(("Cannon".into(), 0.0, 1.0))));
        let (_, dx, shows) = at("Sword", after(bands::SWEEP / 2)).1.unwrap();
        assert!(dx < 0.0 && dx > -TELOP_GOES && shows > 0.0 && shows < 1.0, "{dx} {shows}");
        // (One on its way in goes on from there.)
        let (from, _) = at("Sword", 0.7);
        let (_, under) = at("Bomb", 1.0);
        assert_eq!(under.map(|(text, dx, _)| (text, dx)), Some(("Sword".into(), from)));
        assert_eq!(at("Bomb", after(bands::SWEEP * 11 / 10)).1, None);
        assert_eq!(at("Bomb", there), (0.0, None));
        // (The player's comes the other way.)
        let mut rows = vec![DeckItem { kind: DeckKind::Nothing, ..Default::default() }; ROWS];
        rows[TELOPS] = DeckItem { kind: DeckKind::Telop, shows: 1.0, moves: nettai_ui::DeckMoves { lit: 1.0, ..Default::default() }, ..Default::default() };
        Telops::default().come(&mut rows);
        assert_eq!((rows[TELOPS].dx, rows[TELOPS].shows), (-TELOP_GOES, 0.0));
    }

    /// A finger's or the mouse's press goes to the item's own button.
    #[test]
    fn an_items_press_is_its_buttons_bit() {
        let item = |kind, keys| Item { kind, keys, ..Item::of(kind) };
        assert_eq!(press_of(&item(Kind::Next, Keys::A)), Some(Press::Key(0)));
        assert_eq!(press_of(&item(Kind::Buster, Keys::B)), Some(Press::Key(1)));
        assert_eq!(press_of(&item(Kind::Custom, Keys::L)), Some(Press::Key(9)));
        assert_eq!(press_of(&item(Kind::Switch(1), Keys::empty())), Some(Press::Key(15)));
        assert_eq!([Kind::BackSpecial, Kind::ChargedMove].map(|k| press_of(&item(k, Keys::empty()))), [Some(Press::Key(14)), Some(Press::Key(15))]);
        assert_eq!(press_of(&item(Kind::Mic, Keys::empty())), Some(Press::Key(13)));
        assert_eq!(press_of(&item(Kind::Menu, Keys::empty())), Some(Press::Menu));
        assert_eq!(press_of(&item(Kind::Ok, Keys::empty())), None);
    }

    const ROOM: Room = Room { shape: Outline::Wide, width: 1280.0, height: 800.0, touch: false, seat: Seat::Alone };

    fn chip(kind: Kind, slot: u8, x: f32) -> Item {
        Item { slot: Some(slot), at: nettai_frontend::deck::Place::new(x, 600.0, 100.0, 100.0), ..Item::of(kind) }
    }

    /// The description shows as it opens, and is there at once of whatever it is of next.
    #[test]
    fn a_description_shows_once() {
        let start = Duration::from_secs(1);
        let mut g = Glides::default();
        g.follow(&[], ROOM, start, true);
        let of = |chip| Item { chip, ..Item::of(Kind::Description) };
        assert_eq!(g.follow(&[of(Some(ChipHandle(1)))], ROOM, start, true)[0].2, 0.0, "it opens");
        let later = start + SHOW * 2;
        for chip in [Some(ChipHandle(2)), None, Some(ChipHandle(1))] {
            assert_eq!(g.follow(&[of(chip)], ROOM, later, true), [(0.0, 0.0, 1.0)], "{chip:?}");
        }
    }

    /// The next chip comes to its button from the queue as large as it was there, and the used one goes on ahead of it.
    #[test]
    fn the_next_chip_grows_on_its_way() {
        let start = Duration::from_secs(1);
        let sized = |i: Item, w: f32, h: f32| Item { at: Place { w, h, ..i.at }, ..i };
        let mut g = Glides::default();
        g.follow(&[sized(chip(Kind::Next, 1, 900.0), 120.0, 114.0), sized(chip(Kind::Chip, 2, 800.0), 80.0, 114.0)], ROOM, start, true);
        let next = sized(chip(Kind::Next, 2, 900.0), 120.0, 114.0);
        g.follow(&[next], ROOM, start, true);
        assert_eq!((g.grown(&next, start), g.way_out(&next)), ((-40.0, 0.0), (120.0, 0.0)));
        let half = g.grown(&next, start + GLIDE / 2).0;
        assert!(half > -40.0 && half < 0.0, "{half}");
        assert_eq!(g.grown(&next, start + GLIDE), (0.0, 0.0));
    }

    /// A chip that changes its place is drawn where it was and goes to where it is; one that wasn't there shows in
    /// its place; with Reduce motion each is where it is at once.
    #[test]
    fn a_chip_goes_to_its_place() {
        let start = Duration::from_secs(1);
        let end = start + GLIDE * 2;
        let mut g = Glides::default();
        assert_eq!(g.follow(&[chip(Kind::Chip, 3, 100.0)], ROOM, start, true), [(0.0, 0.0, 1.0)], "the room is new: nothing moves");
        let queue = [chip(Kind::Next, 3, 900.0), chip(Kind::Chip, 5, 700.0)];
        let moved = g.follow(&queue, ROOM, start, true);
        assert_eq!(moved[0], (-800.0, 0.0, 1.0), "the chip is still where it was");
        assert_eq!(moved[1], (0.0, 0.0, 0.0), "the new one doesn't show yet");
        let half = g.follow(&queue, ROOM, start + GLIDE / 2, true);
        assert!(half[0].0 > -800.0 && half[0].0 < 0.0 && half[1].2 > 0.0, "{half:?}");
        assert_eq!(g.follow(&queue, ROOM, end, true), [(0.0, 0.0, 1.0); 2]);
        // (The next custom screen's chip in that slot is another one, the same chip or not.)
        assert_eq!(g.follow(&[chip(Kind::Chip, 3, 100.0)], ROOM, end, true), [(0.0, 0.0, 0.0)]);
        let mut still = Glides::default();
        still.follow(&[chip(Kind::Chip, 3, 100.0)], ROOM, start, false);
        assert_eq!(still.follow(&queue, ROOM, start, false), [(0.0, 0.0, 1.0); 2]);
    }

    /// A hand dealt again goes to a pile in its middle and stays there, and the new one is dealt from it, a card after
    /// A hand being shuffled snaps from one order to the next in its place, and lands once; where things don't move it
    /// stays as it was till then. The Regular chip does neither.
    #[test]
    fn a_hand_is_shuffled_in_its_place() {
        let start = Duration::from_secs(1);
        let hand = |shuffled: bool, first: u32| -> Vec<Item> {
            (0..5u8).map(|s| Item { chip: Some(ChipHandle(if s == 0 { 0 } else { first } as _)), shuffled: shuffled && s != 0, ..chip(Kind::Chip, s, 100.0 * f32::from(s)) }).collect()
        };
        for motion in [true, false] {
            let mut g = Glides::default();
            let mut at = |mut items: Vec<Item>, ms: u64| {
                g.shuffle(&mut items, motion);
                let moved = g.follow(&items, ROOM, start + Duration::from_millis(ms), motion);
                let landed: Vec<i32> = (0..5).map(|s| g.landed[&s].0).collect();
                (items[1].chip.unwrap(), moved, landed)
            };
            let still = vec![(0.0, 0.0, 1.0); 5];
            at(hand(false, 1), 0);
            for k in 0..8 {
                let (shown, moved, landed) = at(hand(true, 2 + k), 1000 + 67 * u64::from(k));
                assert_eq!(shown, ChipHandle(if motion { 2 + k } else { 1 } as _));
                assert_eq!((moved[0], landed), (still[0], vec![0; 5]));
                assert_eq!(moved[1], (0.0, if motion { -DROP } else { 0.0 }, 1.0), "none of them fades");
            }
            let (shown, moved, landed) = at(hand(false, 20), 1540);
            assert_eq!((shown, moved[1].2, landed), (ChipHandle(20), if motion { 1.0 } else { moved[1].2 }, vec![0, 1, 1, 1, 1]));
            assert_eq!(at(hand(false, 20), 3000), (ChipHandle(20), still, vec![0, 1, 1, 1, 1]));
        }
    }

    /// A card a button takes goes to it and stays there; given back, it goes to its place.
    #[test]
    fn a_held_card_goes_to_its_button() {
        let start = Duration::from_secs(1);
        let (hand, held) = ([chip(Kind::Chip, 0, 0.0)], [Item { held: true, ..chip(Kind::Chip, 0, 300.0) }]);
        for motion in [true, false] {
            let mut g = Glides::default();
            g.follow(&hand, ROOM, start, motion);
            let late = start + GLIDE * 4;
            assert_eq!(g.follow(&held, ROOM, late, motion), [(if motion { -300.0 } else { 0.0 }, 0.0, 1.0)]);
            assert_eq!(g.follow(&held, ROOM, late + HOLD, motion), [(0.0, 0.0, 1.0)]);
            let back = g.follow(&hand, ROOM, late + GLIDE * 2, motion)[0];
            assert_eq!(back.0, if motion { 300.0 } else { 0.0 });
        }
    }

    /// A piece that comes or goes (a telop, Custom) leaves every other in its row, and no two have one.
    #[test]
    fn each_piece_keeps_its_row() {
        let slot = |kind, s| Item { slot: Some(s), ..Item::of(kind) };
        let fight = [Item::of(Kind::Me), Item::of(Kind::Foe), Item::of(Kind::Gauge), Item::of(Kind::Clock), slot(Kind::Chip, 4), slot(Kind::Next, 2)];
        let mut more = fight.to_vec();
        more.insert(2, Item::of(Kind::Telop(1)));
        more.insert(4, Item::of(Kind::Custom));
        let of = |items: &[Item]| items.iter().map(|i| i.kind).zip(rows(items)).filter(|(k, _)| !matches!(k, Kind::Telop(_) | Kind::Custom)).collect::<Vec<_>>();
        assert_eq!(of(&fight), of(&more));
        let mut all: Vec<Item> = vec![Item::of(Kind::Ok), Item::of(Kind::FormTab), Item::of(Kind::BackSpecial), Item::of(Kind::ChargedMove), Item::of(Kind::SwitchesLeft), Item::of(Kind::Menu), Item::of(Kind::Mic), Item::of(Kind::Buster), Item::of(Kind::Telop(0))];
        all.extend(more);
        all.extend([Item::of(Kind::Direction); 4]);
        all.extend([Item::of(Kind::Form); 5]);
        all.extend((5..10).map(|s| slot(Kind::Blank, s)));
        let mut taken: Vec<usize> = rows(&all).into_iter().map(|r| r.expect("each has a row")).collect();
        taken.sort();
        assert!(taken.windows(2).all(|w| w[0] < w[1]) && taken.iter().all(|&r| r < ROWS), "{taken:?}");
    }

    /// The mouse's hand is over what a click takes: a chip that can be picked, not one that can't, nor a plate.
    #[test]
    fn the_hand_is_over_what_a_click_takes() {
        let pick = Item { target: Some(Target::Slot(0)), ..chip(Kind::Chip, 0, 0.0) };
        assert!(takes(&pick));
        assert!(!takes(&Item { dim: true, ..pick }));
        assert!(!takes(&chip(Kind::Chip, 0, 0.0)), "the queue's take no click");
        assert!(!takes(&Item::of(Kind::Me)) && takes(&Item::of(Kind::Menu)));
    }
}
