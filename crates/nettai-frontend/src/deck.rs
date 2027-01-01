//! The battle deck: the fight's and the custom screen's controls laid out
//! around the picture, always there and never sliding in or out
//! (docs/design/battle-deck.md). It is another view of what the game's own
//! screen shows, and another way to the same gestures: the chips dealt, the
//! rules' buttons, the forms and OK are its items, each with the pointer's
//! [`Target`] it is, and what is chosen goes through the player's layer
//! (`nettai_battle::custom::layer`) as it does from the picture. The
//! simulation, a replay and the other player know nothing of it.
//!
//! [`Deck::items`] says what is where, in the host's units, for the host to
//! draw; the pointer finds its target among them ([`Deck::target_at`]), and
//! the keys go from one to the next by where they are ([`Deck::keys`]).

use nettai_battle::battle::{fight, mode};
use nettai_battle::content::ButtonHandle;
use nettai_battle::custom::layer::{Gesture, Layer, Presented, Sub, Target};
use nettai_battle::custom::builder::FormedAdvance;
use nettai_battle::custom::screen::{MAX_SELECTIONS, ProgramAdvanceStep};
use nettai_battle::custom::{ButtonCell, FolderChip, Phase, SlotKind, SlotState};
use nettai_battle::hud::CustomGauge;
use nettai_battle::input::{Joypad, Keys};
use nettai_battle::Battle;
use nettai_battle::perspective::{Announcement, TelopName};
use nettai_battle::content::ChipFlags;
use nettai_content_api::{ChipHandle, FormHandle};
use nettai_render::custom::{ShownDamage, chip_damage, code_letter};

const DIRECTIONS: Keys = Keys::UP.union(Keys::DOWN).union(Keys::LEFT).union(Keys::RIGHT);
/// The slots that are always chips of the hand; the next two are chips of a
/// larger hand, or the rules' buttons.
const HAND: usize = 8;
/// The room under the player's plate for its tab, the turns left in a form (the window's `Status`): in a window, and on a
/// phone.
const TURNS_TAB: f32 = 12.0;
const LOW_TURNS_TAB: f32 = 8.0;

/// How much one of a party's two switches is over the other's edge, and their tab over theirs: one line between them.
const SEAM: f32 = 1.5;
/// How big a switch is under the player's plate: as Custom's button on a phone held sideways.
const SWITCH: (f32, f32) = (124.0, 40.0);

/// The gap between the strip at the top, the plates and the host's warning.
const STRIP_GAP: f32 = 8.0;
/// How wide that warning is.
const WARNING: f32 = 28.0;
const OK_SLOT: u8 = 10;
const SPECIAL_SLOT: u8 = 11;
/// Upright, how far from the foot the lowest of the cards' buttons is.
const UNDER_CARDS: f32 = 104.0;
/// The gauge's full count.
const FULL: i32 = 0x4000;
/// The last turn's timer as its time is up, and how long it goes before
/// (`Battle::late_turns`).
const TIME_UP: u16 = 59;
const LAST_TURN: i32 = 600;
/// How high Custom's tab at the gauge's foot is.
const TAB: f32 = 24.0;

/// A box in the host's units, from the room's top left.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Place {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Place {
        Place { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }

    pub fn middle(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    /// A place as wide as this and `h` high, on the same middle line.
    fn middle_line(&self, h: f32) -> Place {
        Place { y: self.y + (self.h - h) / 2.0, h, ..*self }
    }

    /// A place `w` wide on the same middle.
    fn widened(&self, w: f32) -> Place {
        Place { x: self.x + (self.w - w) / 2.0, w, ..*self }
    }

    pub fn holds(&self, x: f32, y: f32) -> bool {
        (self.x..self.right()).contains(&x) && (self.y..self.bottom()).contains(&y)
    }
}

/// How the deck is laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// A window: the cards in a row under the field.
    Wide,
    /// A phone held sideways, or a short window: the same, smaller.
    Sideways,
    /// A phone held upright: the cards in two rows.
    Upright,
}

/// Whose cards a room has: the one player's; or, with both consoles on one screen, the left player's or the right one's,
/// each side's hand in its own part of the room, two short rows of it (upright one under the other). What the two decks
/// both say (the plates, the strip, the banners) is the left one's to show.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Seat {
    #[default]
    Alone,
    Left,
    Right,
}

/// The room the deck and the picture have, in the host's units, and
/// whether it is played by touch (the fight's own buttons are there then).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Room {
    pub shape: Shape,
    pub width: f32,
    pub height: f32,
    pub touch: bool,
    pub seat: Seat,
}

/// What an item is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The player's plate: the emotion window and the HP; `on` while a trap
    /// or the like of theirs is set, `chip` which.
    Me,
    /// The other player's: who they are and their HP; `on` while something of
    /// theirs is set (never which: the player isn't told).
    Foe,
    /// The chip just used that doesn't dim the battle, under its user's
    /// plate, as the game names the other player's (0 the player's, 1 the
    /// other's); or (`dim`) the one that was cut in on,
    /// till it attacks after the cut-in.
    Telop(u8),
    /// The telop of a chip that dims the battle, over the field (0 the
    /// player's, 1 the other's): no `chip` where it is hidden. Its `value` of
    /// `most`: the ticks left to cut in on it (`most` 0: nobody can now); `on`
    /// while it is of a chip that can be cut in on at all.
    Dimming(u8),
    /// Whose cut-in is taken, while its telop waits for the other's to end.
    CutIn(u8),
    /// A counter hit, by who landed it (0 the player, 1 the other).
    CounterHit(u8),
    /// The turn, written on the gauge.
    Clock,
    /// The custom gauge, the strip at the top (`most` 0: it has nothing to
    /// fill); `on` while the battle is stopped for the custom screen.
    Gauge,
    /// A place for a card with none in it.
    Blank,
    /// A chip.
    Chip,
    /// A button of the rules.
    Button(ButtonHandle),
    /// Opens the form list (EXE6's Crosses) in the cards' place, and closes
    /// it; with a `form` chosen, takes it back.
    FormTab,
    /// A form of the list.
    Form,
    /// Sends the picks (`value`, of as many as `uses`); with none picked, the chips left of the last
    /// hand stay (`most`).
    Ok,
    /// OK's place once it was pressed, until the fight goes on.
    Waiting,
    /// Opens the custom screen (the gauge is full).
    Custom,
    /// Uses the next chip.
    Next,
    Buster,
    /// A direction of the pad.
    Direction,
    /// One of a party battle's two switches (0 the left, 1 the right).
    Switch(u8),
    /// The round's switches left, the two's together, under them.
    SwitchesLeft,
    /// The switch of a navi with two charged moves, in the party's two
    /// switches' place: its `value` the one that is on, by its place.
    ChargedMove,
    /// The switch of a navi with two B+Back specials, left of that one:
    /// its `value` the one that is on, likewise.
    BackSpecial,
    Menu,
    /// Blows into the player's microphone, where the game hears one
    /// (`crate::breath`): its `value` the level so far, `on` as it blows.
    Mic,
    /// What R says of a chip or a form, or L's message (neither).
    Description,
    /// What is made of the picks, over them: a Program Advance.
    Advance,
    /// What a banner of the game's or the damage judge says, over the field.
    Banner(Announcement),
}

/// A piece of the deck, and where.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Item {
    pub kind: Kind,
    pub at: Place,
    /// What it is on the custom screen, while that takes a choice.
    pub target: Option<Target>,
    /// What it holds down in the fight.
    pub keys: Keys,
    pub chip: Option<ChipHandle>,
    /// The slot of the custom screen a chip was dealt in, in the fight too: a
    /// host can follow a chip from place to place by it.
    pub slot: Option<u8>,
    /// The key of the number row that presses it (`Player::press_key`), on
    /// the custom screen.
    pub key: Option<u8>,
    pub code: Option<char>,
    pub damage: ShownDamage,
    /// What the navi adds to the next chip's damage, and whether it doubles
    /// it.
    pub bonus: u16,
    pub doubled: bool,
    pub form: Option<FormHandle>,
    /// The form's alternate (EXE5's Chaos Unison).
    pub alternate: bool,
    /// Its place among the picks on the custom screen, from 1.
    pub picked: u8,
    /// It is in the column of buttons beside the cards (a chip there: a dark
    /// chip or the like, offered).
    pub beside: bool,
    /// It can't be chosen now, or it isn't in the hand; the gauge's and
    /// the clock's: the player has chosen, and the battle waits.
    pub dim: bool,
    pub focus: bool,
    /// It is open (the form list's tab), or holds a chip (a button); the
    /// clock's battle is stopped for the custom screen; the next
    /// chip would cut in on the other player's now.
    pub on: bool,
    /// A plate's: what is set is being set now, in the place of any set before. The gauge's: a chip is changing how fast it fills.
    /// The clock's: the gauge is full.
    pub fresh: bool,
    /// The folder's Regular chip.
    pub regular: bool,
    /// A button's uses left, where it has more than one.
    pub uses: u8,
    /// A count, and its most: HP, the gauge, the turn, the picks OK sends.
    pub value: i32,
    pub most: i32,
    /// OK's: the seconds left to press it, 0 where the round has no limit.
    /// The clock's: those left of the last turn's fight.
    pub seconds: u16,
    /// The HP's color, as the HP box has it (0 plain, 1 healing, 2 low). The gauge's: how fast it fills (0 plain, 1 fast, 2 slow).
    pub tone: u8,
    /// The clock's and the gauge's: it is the battle's last turn. In its
    /// fight, once it is timed (the clock's `most`), the gauge is the time
    /// left, and the clock's `seconds` say it.
    pub last: bool,
    /// The clock's and the gauge's: the turn hasn't begun, and with it this
    /// many are left (0: it has, or there is no last turn).
    pub turns_left: u8,
    /// A card's: the hand is being dealt again (the rules' Shuffle), and this
    /// is one of the chips it goes through until it lands.
    pub shuffled: bool,
    /// A chip's: what one of the rules' buttons mixed into it (EXE5's
    /// capsules). That button, a card itself, has the chip's `picked`.
    pub mixed: Option<ChipHandle>,
    /// A card's: a button holds its chip (EXE5's Arm Change), so it is in
    /// the button's place, all of it, and in the hand there is none.
    pub held: bool,
    /// A Program Advance's: the chips it was made of, in the recipe's order.
    pub parts: Parts,
    /// A card's, while a Program Advance is made of the picks: it isn't lit as
    /// one of its parts, or not yet.
    pub waits: bool,
    /// Lit, it stays down until all of them are, which rise together.
    pub lies: bool,
    /// The ticks since a Program Advance's parts became its card, on the card
    /// and on the word over it.
    pub since: u16,
    /// The gauge's: it goes from one plate to the other, not in a row of its
    /// own.
    pub joined: bool,
}

/// The chips a Program Advance was made of; none of any other chip.
pub type Parts = [Option<ChipHandle>; 6];

fn parts(pa: &FormedAdvance) -> Parts {
    let mut own = pa.names.iter().skip(pa.start as usize).take(pa.len as usize);
    std::array::from_fn(|_| own.next().copied().flatten().map(|n| n.chip))
}

impl Item {
    /// An item of its kind with nothing said of it.
    pub fn of(kind: Kind) -> Item {
        Item::new(kind, Place::default())
    }

    fn new(kind: Kind, at: Place) -> Item {
        Item {
            kind,
            at,
            target: None,
            keys: Keys::empty(),
            chip: None,
            slot: None,
            key: None,
            code: None,
            damage: ShownDamage::None,
            bonus: 0,
            doubled: false,
            form: None,
            alternate: false,
            picked: 0,
            beside: false,
            dim: false,
            focus: false,
            on: false,
            fresh: false,
            regular: false,
            uses: 0,
            value: 0,
            most: 0,
            seconds: 0,
            tone: 0,
            last: false,
            turns_left: 0,
            shuffled: false,
            mixed: None,
            held: false,
            parts: Parts::default(),
            waits: false,
            lies: false,
            since: 0,
            joined: false,
        }
    }
}

/// A battle whose deck a host draws: one played ([`crate::Player`]), or a
/// replay's ([`crate::viewer::Viewer`]).
pub trait Decked {
    fn battle(&self) -> &Battle;

    /// The deck's items as the battle stands, and their places (none: no
    /// deck).
    fn deck_items(&self) -> Vec<Item>;

    /// The emotion window of side `side` as its frames have it, for the deck's
    /// plate.
    fn emotion_window(&mut self, side: u8) -> Option<nettai_render::hud::EmotionWindow>;
}

/// What was dealt to a slot, kept past the screen for the fight.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Dealt {
    chip: Option<FolderChip>,
    damage: ShownDamage,
    regular: bool,
    mixed: Option<ChipHandle>,
}

/// What the keys go to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Mode {
    /// The battle, as they are.
    #[default]
    Battle,
    Cards,
    List,
    /// The no-running message.
    Reading,
}

/// The deck of a player.
#[derive(Clone, Copy, Debug)]
pub struct Deck {
    pub room: Room,
    /// The hand's slots as the screen last showed them, and the slots
    /// picked.
    dealt: [Dealt; HAND + 2],
    /// The hand is being dealt again: `dealt` is what it was before.
    shuffles: bool,
    picks: [Option<u8>; 6],
    /// The same of the screen the hand was picked on: another hand's chips
    /// stay where a screen sends none.
    hand_of: ([Dealt; HAND + 2], [Option<u8>; 6]),
    /// The Program Advance OK made of the screen's picks, and the one in the
    /// hand.
    forms: Option<FormedAdvance>,
    formed: Option<FormedAdvance>,
    /// How many buttons the last hand had at its end: its cards' size goes by
    /// it, and the queue's are of that size.
    ended: usize,
    /// While there is time to cut in: whether the next chip, this one, does.
    cuts_in: Option<(Option<ChipHandle>, bool)>,
    joypad: Joypad,
    mode: Mode,
    /// Keys held since before the mode began: nobody's until let go.
    latched: Keys,
    /// The keys held the tick before.
    last: Keys,
    /// The focus is on the form list's tab, which is no slot of the
    /// layer's.
    on_tab: bool,
    /// Nothing is in focus among the cards until the keys ask for it
    /// (`Player::hide_deck_focus`), and they have, since the screen opened
    /// and the pointer or the number row was last used.
    pub hides: bool,
    pub moved: bool,
    /// The description is open: of what the cursor is on, or was last on that
    /// has one. It stays whatever the player does there, until its own button
    /// closes it or the hand is sent.
    reads: Option<Read>,
    /// The ticks since the cursor left what it is of for nothing that has one.
    left: u8,
    /// The player's breath, as the player it is of has it.
    pub breath: crate::breath::Breath,
}

/// Whether a blow into side `side`'s microphone would do something now: its
/// navi's emotion says so (EXE5 DS's critical).
pub fn hears_mic(b: &Battle, side: u8) -> bool {
    use nettai_battle::kinds::player::{EmotionRole, emotion_role};
    b.player(side).is_some() && emotion_role(b, side) == Some(EmotionRole::HearsMic)
}

/// How wide and high the menu's button is.
const GEAR: f32 = 40.0;
/// Upright, where it is under the pad.
const LOW_GEAR: f32 = 36.0;
/// How wide the microphone's is: its sign and its levels, and its key where
/// there are keys.
const MIC: f32 = 60.0;
/// Of that, its key's: a host that says no key leaves it off.
pub const MIC_KEY: f32 = 28.0;

/// The ticks the description keeps what the cursor left before it is empty: the
/// time a pointer takes over the gap from one card to the next.
const LINGERS: u8 = 10;

/// What the description is of.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Read {
    Chip(ChipHandle),
    Form(FormHandle),
}

/// Where the deck's parts are.
#[derive(Clone)]
struct Places {
    me: Place,
    foe: Place,
    /// The gauge with the turn on it, between the plates or under them.
    strip: Place,
    custom: Place,
    /// The cards' area, their gap and their rows.
    cards: Place,
    gap: f32,
    rows: usize,
    /// The buttons at the end of the cards, by OK, from the bottom one up;
    /// and where there is one alone.
    column: [Place; 2],
    alone: Place,
    ok: Place,
    pad: Place,
    buster: Place,
    switches: [Place; 2],
    switches_left: Place,
    /// The one switch of a navi with two charged moves.
    charge: Place,
    /// The menu's button, by touch: across from Custom's, or upright in the corner under the pad.
    menu: Place,
    /// The chip just used, under each plate.
    telops: [Place; 2],
    /// Where a counter hit is told, between the telops.
    counter: Place,
    description: Place,
    /// Where a banner goes, over the field: a host has it across its window.
    banner: Place,
    /// Where the band of a chip that dims goes, across the window as well, down to the field at most.
    dimming: Place,
}

impl Room {
    /// `buttons`: how many are at the cards' end.
    fn places(&self, buttons: usize) -> Places {
        let (w, h) = (self.width, self.height);
        // (Upright with no pad to press, the cards are at the foot: nothing is under them.)
        let h = if self.shape == Shape::Upright && !self.touch { h + UNDER_CARDS } else { h };
        let at = Place::new;
        let places = match self.shape {
            Shape::Wide => {
                let x = (w - 1152.0) / 2.0;
                let end = if buttons > 0 { 132.0 } else { 0.0 };
                let column = |y: f32, height: f32| at(x + 908.0, h - y, 120.0, height);
                // (In a low window nearer the plates.)
                let dimming = at(0.0, (h * 0.1).max(76.0), w, (h * 0.22).clamp(96.0, 260.0));
                Places {
                    me: at(x, 18.0, 230.0, 54.0),
                    foe: at(x + 1152.0 - 230.0, 18.0, 230.0, 54.0),
                    // (From plate to plate.)
                    strip: at(x + 230.0, 18.0, 1152.0 - 2.0 * 230.0, 26.0),
                    custom: at(x, h - 138.0, 120.0, 114.0),
                    cards: at(x, h - 138.0, 1028.0 - end, 114.0),
                    gap: 7.0,
                    rows: 1,
                    column: [column(77.0, 53.0), column(138.0, 53.0)],
                    alone: column(138.0, 114.0),
                    // (A card, larger, as wide as the longest damage needs, "300+60×2": the field is over it.)
                    ok: at(x + 1152.0 - 112.0, h - 180.0, 112.0, 156.0),
                    pad: at(x, h - 192.0, 168.0, 168.0),
                    buster: Place::default(),
                    switches: [Place::default(); 2],
                    switches_left: Place::default(),
                    // (Under the player's plate, where the player's telop goes over it: `Deck::items`.)
                    charge: at(x, 76.0 + TURNS_TAB, 230.0, 29.0),
                    menu: at(x, 145.0, GEAR, GEAR),
                    telops: [at(x, 76.0 + TURNS_TAB, 300.0, 64.0), at(x + 1152.0 - 300.0, 76.0 + TURNS_TAB, 300.0, 64.0)],
                    counter: at(w / 2.0, 90.0, 0.0, 50.0).widened(460.0),
                    description: at(w / 2.0 - 280.0, h - 262.0, 560.0, 100.0),
                    dimming,
                    banner: dimming.middle_line((h * 0.12).clamp(60.0, 96.0)),
                }
            }
            Shape::Sideways => {
                let m = 12.0;
                let dimming = at(0.0, 54.0, w, 68.0);
                let end = if buttons > 0 { 100.0 } else { 0.0 };
                let column = |y: f32, height: f32| at(w - m - 208.0, h - y, 92.0, height);
                let cards = at(m, h - 102.0, w - 2.0 * m - 116.0 - end, 88.0);
                let counter = (w - 2.0 * (m + 238.0)).clamp(200.0, 340.0);
                Places {
                    me: at(m, 10.0, 188.0, 40.0),
                    foe: at(w - m - 188.0, 10.0, 188.0, 40.0),
                    strip: at(m + 188.0, 10.0, w - 2.0 * (m + 188.0), 23.0),
                    custom: at(m, h - 114.0, 108.0, 100.0),
                    cards,
                    gap: 5.0,
                    rows: 1,
                    column: [column(55.0, 41.0), column(102.0, 41.0)],
                    alone: column(102.0, 88.0),
                    ok: at(w - m - 108.0, h - 114.0, 108.0, 100.0),
                    // (Bigger than the column: 50 to a direction, a thumb's.)
                    pad: at(m, h - 162.0, 150.0, 150.0),
                    buster: Place::default(),
                    switches: [Place::default(); 2],
                    switches_left: Place::default(),
                    // (Under the player's plate, where the player's telop goes over it: `Deck::items`.)
                    charge: at(m, 56.0 + LOW_TURNS_TAB, 176.0, 44.0),
                    menu: at(m, 115.0 + LOW_TURNS_TAB, GEAR, GEAR),
                    telops: [at(m, 56.0 + LOW_TURNS_TAB, 230.0, 54.0), at(w - m - 230.0, 56.0 + LOW_TURNS_TAB, 230.0, 54.0)],
                    // (Clear of the other player's: left of the middle where there is no room there.)
                    counter: at((w / 2.0 - counter / 2.0).min(w - m - 238.0 - counter), 62.0, counter, 40.0),
                    description: at(cards.x, h - 200.0, cards.w, 80.0),
                    // (The field is up to the plates here: over its first row.)
                    dimming,
                    banner: dimming.middle_line((h * 0.115).clamp(44.0, 60.0)),
                }
            }
            Shape::Upright => {
                let m = 16.0;
                let dimming = at(0.0, 86.0, w, 120.0);
                Places {
                    me: at(m, 5.0, 172.0, 42.0),
                    foe: at(w - m - 172.0, 5.0, 172.0, 42.0),
                    // (The tab's room between.)
                    strip: at(m, 60.0, w - 2.0 * m, 22.0),
                    // (These three the fight's: `Places::in_fight`.)
                    custom: Place::default(),
                    cards: at(m, h - 434.0, w - 2.0 * m, 194.0),
                    gap: 6.0,
                    rows: 2,
                    column: [at(m, h - 168.0, 168.0, 56.0), at(m, h - 232.0, 168.0, 56.0)],
                    alone: at(m, h - 232.0, 168.0, 120.0),
                    ok: at(w - m - 178.0, h - 232.0, 178.0, 120.0),
                    pad: Place::default(),
                    buster: Place::default(),
                    switches: [Place::default(); 2],
                    switches_left: Place::default(),
                    // (On the strip under the field, away from the buster.)
                    charge: at(m, h - 479.0, 176.0, 27.0),
                    menu: at(m, h - LOW_GEAR - 14.0, LOW_GEAR, LOW_GEAR),
                    telops: [at(m, 90.0, 175.0, 50.0), at(w - m - 175.0, 90.0, 175.0, 50.0)],
                    // (Under them.)
                    counter: at(w / 2.0, 150.0, 0.0, 42.0).widened(300.0),
                    description: at(m, h - 548.0, w - 2.0 * m, 92.0),
                    dimming,
                    banner: dimming.middle_line(64.0),
                }
            }
        };
        if self.seat == Seat::Alone { places } else { places.shared(self, buttons) }
    }

    /// Where the band of a chip that dims goes, down to the field at most.
    pub fn dimming(&self) -> Place {
        self.places(0).dimming
    }

    /// Where what a controller's buttons do is said, under the cards; none: it has no room there.
    pub fn acts(&self) -> Option<(f32, f32)> {
        let cards = self.places(0).cards;
        (self.shape == Shape::Wide && !self.touch).then_some((cards.x, cards.y + cards.h + 2.0))
    }

    /// Whether Custom is a tab of the gauge's, not a button: with a keyboard, a gamepad or a mouse.
    fn tabbed(&self) -> bool {
        !self.touch && self.shape != Shape::Upright
    }

    /// Where the deck starts under the field, and where the field's foot
    /// goes over it.
    pub fn foot(&self) -> (f32, f32) {
        let places = self.places(0);
        let top = places.cards.y.min(places.ok.y) - if self.shape == Shape::Upright { 10.0 } else { 3.0 };
        (top, top - if self.shape == Shape::Upright { 36.0 } else { 4.0 })
    }

    /// Where the host's own corner (a practice's settings) goes, down the right side
    /// under the plates and the chip just used: how far from the right edge,
    /// and from the top. By touch Custom is there, but upright: it is beside
    /// that.
    pub fn corner(&self) -> (f32, f32) {
        let margin = if self.shape == Shape::Wide { 64.0 } else { 12.0 };
        let beside = self.touch && self.shape != Shape::Upright;
        let right = if beside { self.width - self.places(0).in_fight(self).custom.x + 8.0 } else { margin };
        (right, self.places(0).telops[1].bottom() + 8.0)
    }

    /// Where the host's warning of a poor connection goes: under the strip, by
    /// the other player's plate, whose link it is; upright, where the strip is a
    /// row of its own, over its start (`Room::warned`).
    pub fn warning(&self) -> Place {
        let strip = self.places(0).strip;
        match self.shape {
            Shape::Upright => Place::new(strip.x, strip.y, WARNING, strip.h),
            _ => Place::new(strip.right() - STRIP_GAP - WARNING, strip.bottom() + 5.0, WARNING, 22.0),
        }
    }

    /// Where a line of the host's over the battle goes (the wait for an opponent): under the strip, between the chips
    /// just used; upright, where those have the width, under the field, `beside` a navi's switch or a party's where
    /// one is there.
    pub fn notice(&self, beside: bool) -> Place {
        let places = self.places(0);
        let strip = places.strip;
        if self.shape == Shape::Upright {
            let x = if beside { places.charge.right() + 6.0 } else { strip.x };
            return Place::new(x, places.charge.y - 1.0, strip.right() - x, 34.0);
        }
        let clear = self.width - 2.0 * (places.telops[0].right() + 6.0);
        let w = clear.min(440.0);
        // (Under Custom's tab.)
        let tab = if self.tabbed() { TAB } else { 0.0 };
        Place::new((self.width - w) / 2.0, strip.bottom() + tab + 8.0, w, 30.0)
    }

    /// How much later the strip starts while the warning is there.
    pub fn warned(&self) -> f32 {
        if self.shape == Shape::Upright { WARNING + 6.0 } else { 0.0 }
    }

    /// The other player's plate, a press on which is the host's: their
    /// connection's.
    pub fn foe(&self) -> Place {
        self.places(0).foe
    }

    /// The rows at its top that are the deck's plates'.
    pub fn head(&self) -> f32 {
        self.places(0).me.bottom() + 6.0
    }
}

impl Places {
    /// One of the two hands on a screen of both consoles.
    fn shared(mut self, room: &Room, buttons: usize) -> Places {
        let right = room.seat == Seat::Right;
        // The whole's left, its width and its foot, a hand's height, and the width of what is at the cards' end.
        let (x, w, foot, h, end) = match room.shape {
            Shape::Wide => ((room.width - 1152.0) / 2.0, 1152.0, room.height - 24.0, 150.0, 92.0),
            Shape::Sideways => (12.0, room.width - 24.0, room.height - 14.0, 100.0, 66.0),
            Shape::Upright => (16.0, room.width - 32.0, room.height, 156.0, 76.0),
        };
        let gap = 7.0;
        let between = if room.shape == Shape::Upright { 12.0 } else { 20.0 };
        let (x, y, w) = match room.shape {
            Shape::Upright => (x, foot - h - if right { 0.0 } else { h + between }, w),
            _ => (x + if right { (w + between) / 2.0 } else { 0.0 }, foot - h, (w - between) / 2.0),
        };
        let at = |k: f32, y: f32, h: f32| Place::new(x + w - end * k - gap * (k - 1.0), y, end, h);
        let half = (h - gap) / 2.0;
        self.ok = at(1.0, y, h);
        self.column = [at(2.0, y + half + gap, half), at(2.0, y, half)];
        self.alone = at(2.0, y, h);
        let taken = if room.shape == Shape::Upright {
            // (Narrow: the buttons are over OK.)
            let low = (half - 5.0) / 2.0;
            self.ok = at(1.0, y + half + gap, half);
            self.column = [at(1.0, y + low + 5.0, low), at(1.0, y, low)];
            self.alone = at(1.0, y, half);
            1.0
        } else if buttons > 0 {
            2.0
        } else {
            1.0
        };
        self.cards = Place::new(x, y, w - (end + gap) * taken, h);
        (self.gap, self.rows) = (5.0, 2);
        self.description = Place::new(x, y - 96.0, w, 88.0);
        if right {
            // (This one's own plate is the other end's.)
            self.charge.x = self.me.x + self.foe.right() - self.charge.right();
            self.me = self.foe;
        }
        self
    }

    /// The fight's: the cards' area is the queue's, beside the pad where there
    /// is one there; upright the pad and what is pressed beside it have the
    /// room of the cards' second row. By touch each is where the host's pad of
    /// the console's buttons has the button it is, so a thumb finds it on
    /// either: Custom R's place (the console opens the screen with either
    /// shoulder), the next chip A's, the buster B's, left of A and no higher.
    fn in_fight(mut self, room: &Room) -> Places {
        let (w, h) = (room.width, room.height);
        match room.shape {
            // (A row, at the foot.)
            _ if room.seat != Seat::Alone => {
                let row = (self.cards.h - self.gap) / 2.0;
                (self.cards.y, self.cards.h) = (self.cards.bottom() - row, row);
                self.custom = Place::new(self.strip.middle().0 - 66.0, self.strip.bottom(), 132.0, TAB);
            }
            // (Watched, the next chip is under the queue, as wide as OK is.)
            Shape::Upright if !room.touch => {
                self.cards.h = 112.0;
                self.custom = self.column[0];
            }
            Shape::Upright => {
                let m = self.cards.x;
                self.cards.h = 112.0;
                let cross = (w - 2.0 * m - 12.0 - 100.0).min(210.0);
                self.pad = Place::new(m, h - 72.0 - cross, cross, cross);
                let beside = (w - 2.0 * m - cross - 12.0).min(132.0);
                let x = w - m - beside;
                self.custom = Place::new(x, h - 314.0, beside, 48.0);
                self.ok = Place::new(x, h - 256.0, beside, 106.0);
                self.buster = Place::new(self.pad.right() + 12.0, h - 142.0, 96.0, 96.0);
            }
            _ if room.touch => {
                let (custom, across) = if room.shape == Shape::Wide { ((140.0, 48.0), 96.0) } else { ((124.0, 40.0), 88.0) };
                // (Over the field, under the other player's telop.)
                let telop = self.telops[1];
                self.custom = Place::new(telop.right() - custom.0, telop.bottom() + 5.0, custom.0, custom.1);
                self.buster = Place::new(self.ok.x - 12.0 - across, self.ok.bottom() - across, across, across);
                let from = self.pad.right() + self.gap + 5.0;
                (self.cards.x, self.cards.w) = (from, self.buster.x - 12.0 - from);
            }
            // (A tab at the gauge's foot.)
            _ => self.custom = Place::new(self.strip.middle().0 - 66.0, self.strip.bottom(), 132.0, TAB),
        }
        self
    }

    /// A party battle's: its two switches, each other's neighbor, their tab under them, and what makes room for them.
    /// They are on their player's own side, one over the other under the plate; by touch sideways right over the pad.
    /// Upright they are in a row, by touch with Custom over the pad, and on the custom screen under what is beside OK.
    fn party(mut self, room: &Room, fights: bool) -> Places {
        let (w, h) = (room.width, room.height);
        let tab = if room.shape == Shape::Wide { 16.0 } else { 13.0 };
        let upright = room.shape == Shape::Upright;
        let (y, (across, high)) = match room.shape {
            Shape::Sideways if room.touch => (self.pad.y - 4.0 - tab - 2.0 * (SWITCH.1 - SEAM), SWITCH),
            Shape::Wide | Shape::Sideways => (self.charge.y, SWITCH),
            Shape::Upright if !room.touch => (self.charge.y, ((self.charge.w + SEAM) / 2.0, self.charge.h)),
            // (The three as wide as each other, and the pad lower by what they need.)
            Shape::Upright => {
                let m = self.charge.x;
                let across = ((w - 2.0 * m - 6.0 + SEAM) / 3.0).floor();
                if fights {
                    self.custom = Place::new(w - m - across, h - 318.0, across, 48.0);
                    self.pad.y = self.custom.bottom() + tab + 3.0;
                    (self.custom.y, (across, self.custom.h))
                } else {
                    (h - 109.0, (across, 44.0))
                }
            }
        };
        // (From its side's outer end.)
        let outer = if upright { self.charge } else { self.me };
        let at = |along: f32, down: f32| {
            let x = if room.seat == Seat::Right { outer.right() - along - across } else { outer.x + along };
            Place::new(x, y + down, across, high)
        };
        self.switches = [at(0.0, 0.0), if upright { at(across - SEAM, 0.0) } else { at(0.0, high - SEAM) }];
        let [first, second] = self.switches;
        let x = first.x.min(second.x);
        self.switches_left = Place::new(x, second.bottom() - SEAM, first.right().max(second.right()) - x, tab);
        if !upright {
            // (The menu's button, and the microphone's, over them or under.)
            self.menu.y = if room.shape == Shape::Sideways && room.touch { self.charge.y } else { self.switches_left.bottom() + 8.0 };
        }
        self
    }

    /// The form list's `n` entries, from the top.
    fn list(&self, n: usize) -> impl Iterator<Item = Place> + use<> {
        let (gap, foot) = (4.0, self.column[1].y - 6.0);
        let each = |room: f32| (room + gap) / n.max(1) as f32 - gap;
        let area = match self.rows {
            // (As high as there is room for under the plates.)
            1 => {
                let h = each(foot - self.foe.bottom() - 8.0).min(self.column[1].h.min(44.0));
                let w = 176.0;
                Place::new(self.column[1].right() - w, foot - (h + gap) * n as f32 + gap, w, h)
            }
            _ => Place { h: each(self.cards.h), ..self.cards },
        };
        (0..n).map(move |k| Place { y: area.y + (area.h + gap) * k as f32, ..area })
    }

    /// The `n` parts of the cards' area, over `rows` rows.
    fn split(&self, n: usize, rows: usize) -> impl Iterator<Item = Place> + '_ {
        let columns = n.div_ceil(rows).max(1);
        let (w, h) = ((self.cards.w - self.gap * (columns - 1) as f32) / columns as f32, (self.cards.h - self.gap * (rows - 1) as f32) / rows as f32);
        (0..n).map(move |k| Place::new(self.cards.x + (w + self.gap) * (k % columns) as f32, self.cards.y + (h + self.gap) * (k / columns) as f32, w, h))
    }
}

impl Deck {
    pub fn new(room: Room) -> Deck {
        Deck { room, dealt: Default::default(), shuffles: false, picks: [None; 6], hand_of: Default::default(), forms: None, formed: None, ended: 0, cuts_in: None, joypad: Joypad::new(0), mode: Mode::Battle, latched: Keys::empty(), last: Keys::empty(), on_tab: false, hides: false, moved: false, reads: None, left: 0, breath: Default::default() }
    }

    /// It as it is, in another room.
    pub fn in_room(self, room: Room) -> Deck {
        Deck { room, ..self }
    }

    /// Another round: nothing dealt.
    pub fn clear(&mut self) {
        *self = Deck::new(self.room);
    }

    /// Follow a tick of the battle: what side `side`'s screen deals and
    /// what is picked, while it shows them.
    pub fn observe(&mut self, b: &Battle, side: u8) {
        let next = b.hands[side as usize & 1].next_chip();
        self.cuts_in = match (b.cut_in_left(side), self.cuts_in) {
            (None, _) => None,
            (Some(_), Some((chip, cuts_in))) if chip == next => Some((chip, cuts_in)),
            _ => Some((next, b.next_chip_cuts_in(side))),
        };
        let Some(p) = b.presented(side) else {
            self.reads = None;
            self.shuffles = false;
            // (Sent: the hand is these picks', or with none the one it was.)
            if self.picks[0].is_some() {
                self.hand_of = (self.dealt, self.picks);
                self.formed = self.forms;
                self.picks = [None; 6];
            }
            return;
        };
        self.forms = p.screen.program_advance;
        if !still_chooses(&p) {
            // (A party's switch comes back to the cards.)
            if !matches!(p.screen.phase, Phase::Switching { .. }) {
                self.reads = None;
            }
            return;
        }
        self.ended = at_the_end(&p);
        let mut now = self.dealt;
        for (s, dealt) in now.iter_mut().enumerate() {
            let slot = &p.screen.slots[s];
            *dealt = match slot.kind {
                SlotKind::Chip { regular, .. } => {
                    let chip = p.screen.chip_in(s as u8, p.folder).map(|c| nettai_battle::custom::screen::checked(c, &p.view));
                    Dealt { chip, damage: chip.map_or(ShownDamage::None, |c| chip_damage(b, c, side)), regular, mixed: slot.attached.and_then(|button| p.screen.slots.get(button as usize)?.face) }
                }
                _ => Dealt::default(),
            };
        }
        // (The game shows the hand in one order after another as it is dealt
        // again, by a phase of its own or, EXE4's, a window of the rules'.)
        let changed = || self.dealt.iter().zip(&now).any(|(was, is)| was.chip.is_some() && is.chip.is_some() && was.chip != is.chip);
        self.shuffles = match p.screen.phase {
            Phase::Redealing { .. } => true,
            Phase::Window { .. } => self.shuffles || changed(),
            _ => false,
        };
        self.dealt = now;
        self.picks = [None; 6];
        for (pick, &s) in self.picks.iter_mut().zip(p.screen.selection()) {
            *pick = Some(s);
        }
    }

    /// The hand in the fight, by the slot each chip left was picked from: the
    /// slot and the chip's place in the hand, the next one first.
    /// (A chip the hand made of others, a Program Advance, is in the place of
    /// the first of them.)
    fn hand(&self, b: &Battle, side: u8) -> Vec<(u8, usize)> {
        let hand = &b.hands[side as usize & 1];
        let left = b.player(side).map_or(0, |r| b.objects.get(r).chips_held as usize);
        let (dealt, picks) = &self.hand_of;
        let picks: Vec<u8> = picks.iter().flatten().copied().collect();
        let mut from = 0;
        let mut out = Vec::new();
        for (k, chip) in hand.ids.iter().map_while(|c| *c).enumerate() {
            let own = |s: &u8| dealt.get(*s as usize).and_then(|d| d.chip).is_some_and(|c| c.id == chip);
            let j = picks.iter().skip(from).position(own).map_or(from, |j| from + j);
            from = j + 1;
            if k >= hand.cursor as usize && k < hand.cursor as usize + left {
                // (More chips than picks, or picks that were no cards: the
                // first place none of the hand's is in.)
                let slot = picks.get(j).copied().filter(|&s| (s as usize) < dealt.len());
                let taken = |s: u8| out.iter().any(|&(t, _)| t == s);
                if let Some(slot) = slot.filter(|&s| !taken(s)).or_else(|| (0..HAND as u8).find(|&s| !taken(s) && !picks.contains(&s))) {
                    out.push((slot, k));
                }
            }
        }
        out
    }

    /// The deck of side `side`'s player, whose layer is `layer`: every item
    /// and its place. `hp`: each side's HP as its HUD rolls it, with its
    /// color, the player's own first.
    pub fn items(&self, b: &Battle, layer: &Layer, side: u8, hp: [Option<(u16, u8)>; 2]) -> Vec<Item> {
        let p = b.presented(side);
        let mut places = self.room.places(p.as_ref().map_or(0, at_the_end));
        if p.is_none() {
            places = places.in_fight(&self.room);
        }
        let party = crate::party::view(b, side).is_some();
        // (With both on one screen the other's switches are under their plate, and the chip they just used under those.)
        if self.room.seat == Seat::Left && self.room.shape != Shape::Upright {
            let under = match crate::party::view(b, side ^ 1) {
                Some(_) => Some(places.clone().party(&self.room, p.is_none()).switches_left),
                None => crate::party::charged_move(b, side ^ 1).map(|_| places.charge),
            };
            if let Some(under) = under {
                places.telops[1].y = under.bottom() + 6.0;
            }
        }
        if party {
            places = places.party(&self.room, p.is_none());
        }
        let mut out = Vec::new();
        let fighting = b.round.mode == mode::FIGHTING;
        // (A chip can hide the game's gauge while it plays: Gregar and Falzar.
        // Then nothing of the deck is there but a finger's buttons: the HP
        // goes too, which the game leaves.)
        let bare = b.hud_hidden.gauge || b.hud_hidden.level_gauge;
        // The plates.
        let most = |side: u8| b.player(side).map_or(0, |r| b.objects.get(r).max_hp as i32);
        if let Some((value, tone)) = hp[0].filter(|_| !b.hud_hidden.hp_box && !bare) {
            // (One its telop didn't name to its player either isn't named here.)
            let set = b.linked[side as usize & 1].chip;
            out.push(Item { value: value as i32, most: most(side), tone, on: set.is_some(), fresh: b.sets_trap(side), chip: set.filter(|_| !b.trap_set[side as usize & 1].unnamed), ..Item::new(Kind::Me, places.me) });
        }
        // (A blind navi's player sees no HP, as the numbers under the navis.)
        let blind = b
            .player(side)
            .and_then(|r| b.objects.get(r).collision)
            .is_some_and(|c| b.collision.get(c).f1.contains(nettai_battle::collision::StatusFlags::BLIND));
        let (value, tone) = hp[1].filter(|_| !blind).map_or((-1, 0), |(v, t)| (v as i32, t));
        // (That something is set, and no more: the game shows "????".)
        let set = b.linked[(side ^ 1) as usize & 1].chip.is_some();
        if !bare {
            out.push(Item { value, tone, most: most(side ^ 1), on: set, fresh: b.sets_trap(side ^ 1), ..Item::new(Kind::Foe, places.foe) });
        }
        self.telops(b, side, &places, &mut out);
        // (No switch is made while the player's own chip dims the battle, the
        // time its telop is up or it is still to attack: but upright, the
        // telop has their place.)
        let covered = self.room.shape != Shape::Upright && out.iter().any(|i| matches!(i.kind, Kind::Dimming(0) | Kind::Telop(0)));
        if party && !covered && !bare {
            for k in 0..2 {
                out.push(Item::new(Kind::Switch(k), places.switches[usize::from(k)]));
            }
            out.push(Item::new(Kind::SwitchesLeft, places.switches_left));
        }
        if let Some(on) = crate::party::charged_move(b, side).filter(|_| !covered && !bare) {
            let mut place = places.charge;
            // (Its left end the special's, whose names are short.)
            if let Some(on) = crate::party::back_special(b, side) {
                let gap = 4.0;
                let w = ((place.w - gap) * 0.37).round();
                let mirrored = self.room.seat == Seat::Right;
                let x = if mirrored { place.right() - w } else { place.x };
                out.push(Item { value: on as i32, ..Item::new(Kind::BackSpecial, Place { x, w, ..place }) });
                (place.x, place.w) = (if mirrored { place.x } else { place.x + w + gap }, place.w - w - gap);
            }
            out.push(Item { value: on as i32, ..Item::new(Kind::ChargedMove, place) });
        }
        let gauge = b.gauge_for(side) as i32;
        // (Once the round is decided it stays as it is.)
        let decided = b.is_decided();
        let says = b.announcement_for(side);
        let fills = p.is_none() && (b.gauge.enabled || decided) && !b.hud_hidden.gauge;
        // (The last turn has no custom screen after it: its fight is timed,
        // and the gauge fills for nothing. The timer is set as it starts.)
        let last = b.late_turns();
        let over = decided || says.is_some_and(Announcement::ends_battle);
        let timed = last && p.is_none() && (b.fight.turn_timer > 0 || over);
        let left = i32::from(b.fight.turn_timer.saturating_sub(TIME_UP));
        let (value, most) = match fills {
            // (Up, as the gauge goes, to Time up.)
            _ if timed => (LAST_TURN - left, LAST_TURN),
            true => (gauge.min(FULL), FULL),
            false => (0, 0),
        };
        let sent = p.as_ref().is_some_and(|p| !still_chooses(p));
        // (A turn begins with its banner: till then the strip says how many
        // are left with it.)
        let turn = b.round.turn.max(1);
        // (The first tick after the custom screen the fight is still the last
        // turn's, and the banner is up a tick after its state is; as the
        // custom screen opens, the turn is still the one played.)
        let begun = match b.round.mode {
            mode::FIGHTING => b.round.init != 0 && b.fight.state != fight::SETUP && (b.fight.state != fight::START_BANNER || b.fight.init != 0),
            mode::CUSTOM => b.round.turn > 0,
            m => m == mode::FADE_OUT,
        };
        let turns_left = if (begun || over) && p.is_none() { 0 } else { b.turns_left(turn).unwrap_or(0) };
        // (Not there while a beast plays.)
        if !bare {
            let tone = match b.gauge.rate.cmp(&CustomGauge::new().rate) {
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
                std::cmp::Ordering::Less => 2,
            };
            // (The game has an arrow at its gauge then.)
            let fresh = b.warnings[side as usize & 1].iter().any(|w| w.at.is_none());
            out.push(Item { value, most, tone, fresh, on: p.is_some(), dim: sent, last, turns_left, joined: places.strip.y < places.me.bottom(), ..Item::new(Kind::Gauge, places.strip) });
        }
        // (A button is there all through the fight, and dim till the gauge is full; the gauge's tab drops as it is.)
        let ready = fighting && b.gauge.enabled && gauge >= FULL && !last;
        // (Upright the button is clear of a banner.)
        let covered = bare || (says.is_some() || decided) && self.room.shape != Shape::Upright;
        // (On a screen of both, nobody's to press.)
        if p.is_none() && !covered && (ready || !self.room.tabbed()) && self.room.seat == Seat::Alone {
            out.push(Item { keys: if ready { Keys::L } else { Keys::empty() }, dim: !ready, ..Item::new(Kind::Custom, places.custom) });
        }
        // (The count goes up as a custom screen opens: before the first it is
        // the first turn already.)
        let seconds = if timed { b.fight.turn_timer / 60 } else { 0 };
        if !bare {
            out.push(Item { value: turn as i32, on: p.is_some(), dim: sent, last, turns_left, seconds, most: if timed { LAST_TURN } else { 0 }, ..Item::new(Kind::Clock, places.strip) });
        }
        if self.room.touch {
            out.push(Item::new(Kind::Menu, places.menu));
        }
        // (Only while a blow would do something. Without touch it has the menu's place.)
        if p.is_none() && fighting && !bare && hears_mic(b, side) {
            let (x, w) = if self.room.touch { (places.menu.right() + 8.0, MIC) } else { (places.menu.x, MIC + MIC_KEY) };
            let at = Place { x, w, ..places.menu };
            out.push(Item { value: self.breath.shown() as i32, on: self.breath.blows(), ..Item::new(Kind::Mic, at) });
        }
        match p {
            Some(p) => self.screen(b, &p, layer, side, &places, &mut out),
            None if bare && !self.room.touch => {}
            None => self.fight(b, side, fighting, &places, &mut out),
        }
        if let Some(says) = says {
            let at = if says.ends_battle() { places.dimming } else { places.banner };
            out.push(Item::new(Kind::Banner(says), at));
        }
        out
    }

    /// The chips just used, as the game's telops name them for side `side`'s
    /// player.
    fn telops(&self, b: &Battle, side: u8, places: &Places, out: &mut Vec<Item>) {
        // (The one that waits, till it attacks after the cut-in: not while a beast plays.)
        // (With both on one screen each chip is named as its own player's console names it.)
        let both = self.room.seat == Seat::Left;
        let waits = b.attacks_after(side).and_then(|t| if both && t.remote { b.attacks_after(side ^ 1).map(|own| nettai_battle::perspective::ShownTelop { remote: true, ..own }) } else { Some(t) });
        if let Some(t) = waits.filter(|_| !b.hud_hidden.gauge && !b.hud_hidden.level_gauge) {
            let k = u8::from(t.remote);
            let chip = match t.name {
                TelopName::Chip(chip) => Some(Some(chip)),
                TelopName::Hidden => Some(None),
                TelopName::Unknown => None,
            };
            if let Some(chip) = chip {
                let damage = if t.damage == 0 { ShownDamage::None } else { ShownDamage::Of(t.damage) };
                out.push(Item { chip, damage, bonus: t.bonus, doubled: t.doubled, dim: true, ..Item::new(Kind::Telop(k), places.telops[k as usize]) });
            }
        }
        let mut say = |kind: Kind, at: Place, remote: bool, chip: Option<ChipHandle>, damage: u16, bonus: u16, doubled: bool, on: bool| {
            if out.iter().any(|i| i.kind == kind) {
                return;
            }
            let shows = if damage == 0 { ShownDamage::None } else { ShownDamage::Of(damage) };
            // (Who can cut in is the other than its user.)
            let (left, all) = b.cut_in_left(if remote { side } else { side ^ 1 }).unwrap_or_default();
            out.push(Item { chip, damage: shows, bonus, doubled, value: left as i32, most: all as i32, on, ..Item::new(kind, at) });
        };
        for (t, _) in if both { b.telops_for_both(side) } else { b.telops_for(side) }.into_iter().flatten() {
            let on = b.telop_takes_cut_in(if t.remote { side ^ 1 } else { side });
            let kind = Kind::Dimming(u8::from(t.remote));
            match t.name {
                TelopName::Chip(chip) => say(kind, places.dimming, t.remote, Some(chip), t.damage, t.bonus, t.doubled, on),
                TelopName::Hidden => say(kind, places.dimming, t.remote, None, t.damage, t.bonus, t.doubled, on),
                TelopName::Unknown => {}
            }
        }
        if let Some(used) = b.used_chip_for(side) {
            say(Kind::Telop(1), places.telops[1], true, Some(used.chip), used.damage, used.bonus, used.doubled, false);
        }
        if let Some(nettai_battle::hud::MessageLine { message: nettai_battle::hud::Message::CounterHit(who), .. }) = b.message {
            out.push(Item::new(Kind::CounterHit(u8::from(who != side & 1)), places.counter));
        }
        if let Some(who) = b.cutting_in() {
            out.push(Item::new(Kind::CutIn(u8::from(who != side & 1)), places.dimming));
        }
    }

    /// The custom screen's items.
    fn screen(&self, b: &Battle, p: &Presented, layer: &Layer, side: u8, places: &Places, out: &mut Vec<Item>) {
        let screen = p.screen;
        if let Some(pa) = screen.program_advance.filter(|_| matches!(screen.phase, Phase::Closing { .. } | Phase::ProgramAdvance { .. } | Phase::Sending { .. })) {
            self.advance(b, screen.phase, &pa, side, out);
            out.push(Item::new(Kind::Waiting, places.ok));
            return;
        }
        // (It takes a choice while it chooses; the window of a choice made,
        // a re-deal, plays with the cards where they are.)
        let takes = screen.phase == Phase::Choosing;
        // (What one of the rules' buttons does is soon over: OK and the keys
        // stay as they are.)
        let soon = self.shuffles || matches!(screen.phase, Phase::Window { .. });
        let shows = still_chooses(p);
        let list = layer.list_stage().filter(|_| takes).and(p.form_list);
        let reading = matches!(layer.sub, Sub::RunMessage { .. });
        let focused = |t: Target| takes && !reading && self.focus(p, layer) == Some(t);
        // The form list, one under the other as the game has it: up from its
        // button, or upright in the cards' place.
        if let Some(list) = list {
            for (k, at) in places.list(list.count as usize).enumerate() {
                let target = Target::Form(k as u8);
                out.push(Item {
                    target: Some(target),
                    form: list.forms[k],
                    dim: list.marked[k],
                    focus: focused(target),
                    ..Item::new(Kind::Form, at)
                });
            }
        }
        if list.is_none() || places.rows == 1 {
            // (Beside the list they are to be seen, not chosen.)
            let (takes, shows) = (takes && list.is_none(), shows && list.is_none());
            // (The game's ten cells, five to a row or all in one: the rules'
            // buttons and the chips offered are in the last two, as there.)
            let cells: Vec<Place> = places.split(HAND + 2, places.rows).collect();
            for (s, &at) in cells.iter().enumerate() {
                out.push(match screen.slots[s].kind {
                    SlotKind::Button { cell: ButtonCell::Right, .. } => continue,
                    SlotKind::Button { cell: ButtonCell::Left, .. } => {
                        let wide = Place { w: cells[s + 1].right() - at.x, ..at };
                        self.button(b, p, side, s as u8, wide, takes, &focused)
                    }
                    SlotKind::Button { .. } => self.button(b, p, side, s as u8, at, takes, &focused),
                    // (A card as the hand's are.)
                    SlotKind::Offered(_) => Item { beside: false, ..self.button(b, p, side, s as u8, at, takes, &focused) },
                    // (Past what the hand can hold there is nothing, as on the
                    // game's own screen.)
                    SlotKind::Hidden if self.dealt[s].chip.is_none() => continue,
                    _ => self.card(p, s as u8, at, takes, shows, &focused),
                });
            }
            // (A chip a button holds went there from the hand.)
            let holds = out.iter().find(|i| i.on && matches!(i.kind, Kind::Button(_))).map(|i| i.at);
            let held = screen.hold.and_then(|h| out.iter_mut().find(|i| i.kind == Kind::Chip && i.slot == Some(h.chip)));
            if let Some((to, card)) = holds.zip(held) {
                let left = Item { slot: card.slot, focus: card.focus, ..Item::new(Kind::Blank, card.at) };
                let card = std::mem::replace(card, left);
                out.push(Item { target: None, dim: false, focus: false, held: true, at: to, ..card });
            }
        }
        // The buttons at their end, from the foot up.
        let tab = has_list(p);
        let alone = [places.alone];
        let mut at = (if at_the_end(p) == 1 { &alone[..] } else { &places.column[..] }).iter().copied();
        if has_special(p)
            && let Some(at) = at.next()
        {
            out.push(self.button(b, p, side, SPECIAL_SLOT, at, takes, &focused));
        }
        let offered = p.form_list.filter(|l| tab && l.count != 0 && (screen.form.is_none() || l.chosen.is_some()));
        if tab && let Some(at) = at.next() {
            let chosen = p.form_list.and_then(|l| l.chosen.and_then(|k| l.forms[k as usize & 7]));
            out.push(Item {
                target: takes.then_some(Target::FormTab),
                form: chosen,
                dim: offered.is_none() || !shows,
                focus: focused(Target::FormTab),
                on: list.is_some(),
                ..Item::new(Kind::FormTab, at)
            });
        }
        // OK.
        let ok = Target::Slot(OK_SLOT);
        out.push(match shows {
            true => {
                let kept = if screen.selection().is_empty() { b.hands[side as usize & 1].remaining() } else { 0 };
                Item { target: takes.then_some(ok), focus: focused(ok), value: screen.selection().len() as i32, most: kept as i32, uses: MAX_SELECTIONS as u8, seconds: p.time_left.map_or(0, |t| t.div_ceil(60) as u16), dim: !takes && !soon, ..Item::new(Kind::Ok, places.ok) }
            }
            false => Item::new(Kind::Waiting, places.ok),
        });
        // The keys that press them.
        let keyed = |i: &Item| match i.kind {
            Kind::FormTab => pressed_by(p, list.is_some(), Pressed::FormTab),
            Kind::Form => match i.target? {
                Target::Form(k) => pressed_by(p, list.is_some(), Pressed::Form(k)),
                _ => None,
            },
            // (A held chip's is its button's.)
            Kind::Chip if i.held => pressed_by(p, list.is_some(), Pressed::Slot((0..screen.slots.len() as u8).find(|&s| screen.button_slot(s).is_some_and(|b| screen.hold.is_some_and(|h| h.button == b)))?)),
            Kind::Chip | Kind::Button(_) => pressed_by(p, list.is_some(), Pressed::Slot(i.slot?)),
            _ => None,
        };
        for item in out.iter_mut().filter(|_| takes || soon) {
            item.key = keyed(item);
        }
        // What is being read, over the field's foot.
        match layer.sub {
            Sub::RunMessage { chatbox: Some(chatbox) } if chatbox.is_open() => out.push(Item { on: true, ..Item::new(Kind::Description, places.description) }),
            _ => {
                if let Some(read) = self.reads {
                    let item = Item::new(Kind::Description, places.description);
                    // (By touch the cursor is on nothing once the finger is
                    // off: it is of what was held.)
                    let last = Some(read).filter(|_| self.room.touch || self.left < LINGERS);
                    out.push(match self.on(p, layer).and_then(|t| described(p, t)).or(last) {
                        Some(Read::Chip(chip)) => Item { chip: Some(chip), ..item },
                        Some(Read::Form(form)) => Item { form: Some(form), ..item },
                        None => item,
                    });
                }
            }
        }
    }

    /// The picks as OK makes a Program Advance of them, in the queue's places
    /// left of OK's: its parts light one after another as the game names them,
    /// rise together, close up and are one card, as wide as they were, the word
    /// over it as it comes. It is one of the queue's once the game's banner
    /// goes.
    fn advance(&self, b: &Battle, phase: Phase, pa: &FormedAdvance, side: u8, out: &mut Vec<Item>) {
        /// The tick the game names what they make on.
        const NAMED: u16 = 0x10;
        let (mut rises, mut lights, mut closes, mut made, mut over, mut since) = (false, 0, false, false, false, 0);
        match phase {
            Phase::ProgramAdvance { anim } => {
                rises = matches!(anim.step, ProgramAdvanceStep::Pause | ProgramAdvanceStep::Result);
                lights = match anim.step {
                    ProgramAdvanceStep::FadeOut | ProgramAdvanceStep::BannerIn => 0,
                    ProgramAdvanceStep::Names => (anim.timer as usize).div_ceil(8),
                    _ => pa.picks as usize,
                };
                closes = anim.step == ProgramAdvanceStep::Result;
                over = matches!(anim.step, ProgramAdvanceStep::BannerOut | ProgramAdvanceStep::FadeIn);
                made = over || closes && anim.timer >= NAMED;
                since = if closes { anim.timer.saturating_sub(NAMED) } else { 0 };
            }
            Phase::Sending { .. } => (made, over) = (true, true),
            _ => {}
        }
        let (start, len) = (pa.start as usize, pa.len as usize);
        let recipe = start..start + len;
        // Each pick's slot, as `hand` finds the queue's.
        let picks: Vec<u8> = self.picks.iter().flatten().copied().collect();
        let mut slots: Vec<Option<u8>> = Vec::new();
        for name in pa.names.iter().take(pa.picks as usize).flatten() {
            let own = |s: u8| self.dealt.get(s as usize).and_then(|d| d.chip).is_some_and(|c| c.id == name.chip);
            let found = picks.iter().copied().find(|&s| own(s) && !slots.contains(&Some(s)));
            // (One that is no card: a place none of the picks is in.)
            slots.push(found.or_else(|| (0..HAND as u8).find(|s| !picks.contains(s) && !slots.contains(&Some(*s)))));
        }
        // The queue's cards, back from OK's place.
        let row = self.room.places(0);
        let rows = self.room.places(self.ended);
        let cell = rows.split(HAND + 2, rows.rows).next().unwrap_or(row.cards);
        let count = slots.len().max(1) as f32;
        let (w, h) = (cell.w.min((row.cards.w - row.gap * (count - 1.0)) / count), cell.h);
        let y = if self.room.seat == Seat::Alone { row.cards.y } else { row.cards.bottom() - h };
        let place = |j: usize| Place::new(row.cards.right() - (w + row.gap) * (j + 1) as f32 + row.gap, y, w, h);
        let middle = (place(start).right() + place(recipe.end - 1).x) / 2.0;
        let rise = (h * 0.23).round();
        for (k, (name, slot)) in pa.names.iter().flatten().zip(&slots).enumerate() {
            let part = recipe.contains(&k);
            if part && made {
                if k == start {
                    let wide = Place::new(middle - w * len as f32 / 2.0, y - rise, w * len as f32, h + rise);
                    let built = b.custom.sides[side as usize & 1].built.as_ref().and_then(|(hand, _)| hand.as_ref());
                    let damage = built.and_then(|hand| hand.damage[hand.ids.iter().position(|&c| c == Some(pa.chip))?].into());
                    out.push(Item {
                        chip: Some(pa.chip),
                        slot: *slot,
                        damage: worth(b, Some(pa.chip), damage.unwrap_or_default()),
                        picked: k as u8 + 1,
                        parts: parts(pa),
                        fresh: !over,
                        since,
                        ..Item::new(Kind::Chip, if over { place(start) } else { wide })
                    });
                }
                continue;
            }
            let at = match part {
                true if closes => Place { x: middle + w * (len as f32 / 2.0 - (k - start) as f32 - 1.0), ..place(k) },
                false if over && k > start => place(k + 1 - len),
                _ => place(k),
            };
            let dealt = slot.and_then(|s| self.dealt.get(s as usize)).filter(|d| d.chip.is_some_and(|c| c.id == name.chip)).copied().unwrap_or_default();
            let lit = part && k < lights;
            out.push(Item {
                chip: Some(name.chip),
                slot: *slot,
                code: dealt.chip.and_then(|c| code_letter(c.code.0)),
                damage: dealt.damage,
                mixed: dealt.mixed,
                picked: k as u8 + 1,
                waits: !lit,
                lies: lit && !rises,
                dim: lights > 0 && !lit && !over,
                ..Item::new(Kind::Chip, at)
            });
        }
        if made && !over {
            let tw = 196.0_f32.min(self.room.width - 24.0);
            let x = (middle - tw / 2.0).clamp(12.0, self.room.width - 12.0 - tw);
            out.push(Item { since, ..Item::new(Kind::Advance, Place::new(x, y - rise - 28.0, tw, 24.0)) });
        }
    }

    /// The card of slot `s` of the hand.
    fn card(&self, p: &Presented, s: u8, at: Place, takes: bool, shows: bool, focused: &impl Fn(Target) -> bool) -> Item {
        let dealt = &self.dealt[s as usize];
        let Some(chip) = dealt.chip else { return Item { slot: Some(s), ..Item::new(Kind::Blank, at) } };
        let place = p.screen.selection().iter().position(|&t| t == s);
        // (A picked chip is its pick, which a click takes back.)
        let target = place.map_or(Target::Slot(s), |k| Target::Pick(k as u8));
        let state = p.screen.slots[s as usize].state;
        // (A picked chip and the Regular one stay.)
        let shuffled = self.shuffles && place.is_none() && !dealt.regular;
        Item {
            target: takes.then_some(target),
            chip: Some(chip.id),
            slot: Some(s),
            code: code_letter(chip.code.0),
            damage: dealt.damage,
            regular: dealt.regular,
            mixed: dealt.mixed,
            picked: place.map_or(0, |k| k as u8 + 1),
            dim: !shuffled && place.is_none() && (state != SlotState::Selectable || !shows),
            focus: focused(target),
            shuffled,
            ..Item::new(Kind::Chip, at)
        }
    }

    /// The button, or the chip offered, in slot `s` beside the hand.
    #[allow(clippy::too_many_arguments)]
    fn button(&self, b: &Battle, p: &Presented, side: u8, s: u8, at: Place, takes: bool, focused: &impl Fn(Target) -> bool) -> Item {
        let screen = p.screen;
        let slot = &screen.slots[s as usize];
        let place = screen.selection().iter().position(|&t| t == s);
        // (Mixed into a pick, it is in that one's place.)
        let mixed = screen.selection().iter().position(|&t| screen.slots[t as usize].attached == Some(s));
        let holds = screen.hold.filter(|h| screen.button_slot(s) == Some(h.button));
        // (Picked in its own right, it is its pick; attached to a chip, or
        // holding one, itself.)
        let target = place.map_or(Target::Slot(s), |k| Target::Pick(k as u8));
        let mut item = Item {
            target: takes.then_some(target),
            picked: place.or(mixed).map_or(0, |k| k as u8 + 1),
            beside: true,
            slot: Some(s),
            // (Not while it deals the hand again.)
            dim: place.or(mixed).is_none() && holds.is_none() && slot.state != SlotState::Selectable && !(self.shuffles && matches!(slot.kind, SlotKind::Button { .. })),
            focus: focused(target),
            ..Item::new(Kind::Chip, at)
        };
        match slot.kind {
            SlotKind::Button { button, .. } => {
                // (One that is a chip, EXE5's capsules, is a card as the hand's
                // are.)
                if let Some(chip) = slot.face {
                    (item.chip, item.beside) = (Some(chip), false);
                    return item;
                }
                item.kind = Kind::Button(button);
                item.on = holds.is_some();
                if b.content.defs.button(button).uses > 1 {
                    item.uses = slot.uses_left;
                }
                if let Some(h) = holds {
                    item.chip = screen.chip_in(h.chip, p.folder).map(|c| c.id);
                }
                if b.content.defs.button(button).view == Some(nettai_battle::content::ButtonView::FormOffer) {
                    let offer = b.offer(side).unwrap_or_default();
                    (item.form, item.alternate) = (offer.form, offer.alternate);
                }
            }
            _ => {
                let chip = screen.chip_in(s, p.folder).map(|c| nettai_battle::custom::screen::checked(c, &p.view));
                item.chip = chip.map(|c| c.id);
                item.code = chip.and_then(|c| code_letter(c.code.0));
                item.damage = chip.map_or(ShownDamage::None, |c| chip_damage(b, c, side));
            }
        }
        item
    }

    /// The fight's items: the cards are the hand's queue now, the next chip
    /// in OK's place and those after it lined up to it, and by touch the pad.
    fn fight(&self, b: &Battle, side: u8, fighting: bool, places: &Places, out: &mut Vec<Item>) {
        let hand = &b.hands[side as usize & 1];
        let left = self.hand(b, side);
        // Pick `k` of the hand, dealt in slot `s`, as the card at `at`.
        let own = |s: usize, k: usize| self.hand_of.0[s].chip.filter(|c| Some(c.id) == hand.ids[k]);
        let code = |s: usize, k: usize| own(s, k).and_then(|c| code_letter(c.code.0));
        let mixed = |s: usize, k: usize| own(s, k).and(self.hand_of.0[s].mixed);
        let made_of = |k: usize| self.formed.filter(|pa| hand.ids[k] == Some(pa.chip)).map_or(Parts::default(), |pa| parts(&pa));
        let card = |s: usize, k: usize, at: Place| {
            Item { slot: Some(s as u8), code: code(s, k), mixed: mixed(s, k), parts: made_of(k), ..held(b, side, k, Item::new(Kind::Chip, at)) }
        };
        // (Nothing where there is no chip left.)
        // (More than have room at their width share it.)
        let count = left.len().saturating_sub(1).max(1) as f32;
        let cell = self.room.places(self.ended).split(HAND + 2, places.rows).next().unwrap_or(places.cards);
        let queued = cell.w.min((places.cards.w - places.gap * (count - 1.0)) / count);
        for (j, &(s, k)) in left.iter().skip(1).enumerate() {
            let x = places.cards.right() - (queued + places.gap) * (j + 1) as f32 + places.gap;
            out.push(card(s as usize, k, Place::new(x, places.cards.y, queued, cell.h)));
        }
        let mut next = Item { keys: Keys::A, dim: true, ..Item::new(Kind::Next, places.ok) };
        if let (Some(&(s, k)), Some(r)) = (left.first(), b.player(side)) {
            next = Item { slot: Some(s), code: code(s as usize, k), mixed: mixed(s as usize, k), parts: made_of(k), ..held(b, side, k, next) };
            next.bonus = nettai_battle::kinds::player::next_chip_bonus(b, r);
            next.on = self.cuts_in.is_some_and(|(_, cuts_in)| cuts_in);
            // (Lit while a press uses it, and no longer.)
            next.dim = !(fighting && !b.is_decided() && (next.on || b.takes_chip(side)));
            next.doubled = nettai_battle::kinds::player::next_chip_doubles(b, r);
        }
        out.push(next);
        if self.room.touch {
            out.push(Item { keys: Keys::B, ..Item::new(Kind::Buster, places.buster) });
            let key = places.pad.w / 3.0;
            for (keys, x, y) in [(Keys::UP, 1.0, 0.0), (Keys::LEFT, 0.0, 1.0), (Keys::RIGHT, 2.0, 1.0), (Keys::DOWN, 1.0, 2.0)] {
                out.push(Item { keys, ..Item::new(Kind::Direction, Place::new(places.pad.x + key * x, places.pad.y + key * y, key, key)) });
            }
        }
    }

    /// What shows as in focus on the custom screen: what the cursor is on,
    /// where the deck shows it.
    fn focus(&self, p: &Presented, layer: &Layer) -> Option<Target> {
        let shows = layer.list_stage().is_some() || !self.hides || self.moved;
        self.on(p, layer).filter(|_| shows)
    }

    /// What the keys and the pointer are on, on the custom screen.
    fn on(&self, p: &Presented, layer: &Layer) -> Option<Target> {
        if layer.list_stage().is_some() {
            return Some(Target::Form(layer.list_cursor));
        }
        if self.on_tab {
            return Some(Target::FormTab);
        }
        if layer.away {
            return None;
        }
        if let Some(k) = layer.pick_cursor {
            return Some(Target::Pick(k));
        }
        // (The slot of a pick is its pick; a button's second cell its
        // first.)
        let s = p.screen.button_slot(layer.cursor).unwrap_or(layer.cursor);
        Some(p.screen.selection().iter().position(|&t| t == s).map_or(Target::Slot(s), |k| Target::Pick(k as u8)))
    }

    /// The pointer's gesture goes to the player's layer, but what is the
    /// description's: a right-click or a finger held opens it on its target,
    /// and closes it again.
    pub fn gesture(&mut self, g: Gesture, b: &Battle, layer: &mut Layer, side: u8) {
        self.moved = false;
        match g {
            Gesture::Describe(_) if self.reads.is_some() => self.close(layer),
            Gesture::Describe(t) => self.describe(t, b, layer, side),
            g => self.send(g, layer),
        }
    }

    /// Open the description on `t`, if it has one, and put the cursor there.
    pub fn describe(&mut self, t: Target, b: &Battle, layer: &mut Layer, side: u8) {
        let Some(p) = b.presented(side).filter(|p| p.screen.phase == Phase::Choosing) else { return };
        let Some(read) = described(&p, t) else { return };
        self.left = 0;
        if self.reads.replace(read).is_none() {
            layer.point(Gesture::Read(true));
        }
        self.send(Gesture::Over(t), layer);
    }

    fn close(&mut self, layer: &mut Layer) {
        self.reads = None;
        layer.point(Gesture::Read(false));
    }

    fn send(&mut self, g: Gesture, layer: &mut Layer) {
        match g {
            Gesture::Over(t) | Gesture::Click(Some(t)) => self.on_tab = t == Target::FormTab,
            Gesture::Away => self.on_tab = false,
            _ => {}
        }
        layer.point(g);
    }

    /// The target at a place.
    pub fn target_at(items: &[Item], x: f32, y: f32) -> Option<Target> {
        items.iter().find(|i| i.target.is_some() && i.at.holds(x, y)).and_then(|i| i.target)
    }

    /// The buttons held this tick as the battle and the layer get them:
    /// in the fight as they are; on the custom screen the directions go from
    /// item to item by where they are, A clicks the one in focus, R opens
    /// the description and closes it, and UP from the top opens the form list, as gestures;
    /// the other keys do what the game has them do.
    pub fn keys(&mut self, held: Keys, b: &Battle, layer: &mut Layer, side: u8, items: &[Item]) -> Keys {
        let p = b.presented(side).filter(|p| p.screen.phase == Phase::Choosing);
        let mode = match (&p, layer.sub) {
            (None, _) => Mode::Battle,
            (_, Sub::None) => Mode::Cards,
            (_, Sub::List(_)) => Mode::List,
            _ => Mode::Reading,
        };
        if mode != self.mode {
            self.moved &= self.mode != Mode::Battle;
            self.mode = mode;
            self.latched = self.last;
        }
        self.last = held;
        self.latched &= held;
        let free = held - self.latched;
        let (Some(p), true) = (p, mode != Mode::Battle) else {
            self.joypad.update(held);
            return held;
        };
        self.joypad.update(free);
        let (pressed, repeat) = (self.joypad.pressed, self.joypad.repeat);
        if matches!(mode, Mode::Cards | Mode::List) {
            let on = self.on(&p, layer);
            if self.reads.is_some() {
                match on.and_then(|t| described(&p, t)) {
                    Some(read) => (self.reads, self.left) = (Some(read), 0),
                    None => self.left = self.left.saturating_add(1),
                }
                if pressed.contains(Keys::R) {
                    // (The press is the description's until it is let go.)
                    self.latched |= Keys::R;
                    self.close(layer);
                    return Keys::empty();
                }
            } else if pressed.contains(Keys::R) {
                self.moved = true;
                // (On nothing, or the form list's button with no form chosen,
                // it is of what the keys were last on.)
                let has = |&t: &Target| mode == Mode::List || !layer.away || described(&p, t).is_some();
                let on = on.filter(has).unwrap_or(Target::Slot(layer.cursor));
                self.describe(on, b, layer, side);
                return Keys::empty();
            }
        }
        // (Nothing of the deck's hides: SELECT, Backspace at first, takes the
        // last pick back as B does.)
        let mut out = free - Keys::SELECT - if mode == Mode::Reading { Keys::empty() } else { Keys::R };
        if mode == Mode::Cards && free.contains(Keys::SELECT) {
            out |= Keys::B;
        }
        match mode {
            Mode::Battle => {}
            Mode::Cards => {
                let focus = self.focus(&p, layer);
                // (OK says its key, which sends the picks at once; from a
                // card a keyboard is on, it goes to OK first, as the game's
                // own screen has it.)
                if pressed.contains(Keys::START) {
                    let ok = Target::Slot(OK_SLOT);
                    let goes = self.hides && focus.is_some_and(|f| f != ok);
                    self.send(if goes { Gesture::Over(ok) } else { Gesture::Click(Some(ok)) }, layer);
                    return Keys::empty();
                }
                out -= DIRECTIONS | Keys::START;
                let direction = [Keys::UP, Keys::DOWN, Keys::LEFT, Keys::RIGHT].into_iter().find(|&k| repeat.contains(k));
                let Some(focus) = focus else {
                    // (Nothing in focus: what the keys were on is.)
                    if direction.is_some() || pressed.contains(Keys::A) {
                        self.moved = true;
                        self.send(Gesture::Over(Target::Slot(layer.cursor)), layer);
                    }
                    return out - Keys::A;
                };
                self.moved |= direction.is_some();
                if let Some(direction) = direction {
                    match toward(items, focus, direction) {
                        Some(t) => self.send(Gesture::Over(t), layer),
                        // (To the button alone where a press of it takes
                        // the form chosen back.)
                        None if direction == Keys::UP
                            && let Some(tab) = items.iter().find(|i| i.kind == Kind::FormTab && !i.dim) =>
                        {
                            let to = if tab.form.is_some() { Gesture::Over(Target::FormTab) } else { Gesture::Click(Some(Target::FormTab)) };
                            self.send(to, layer);
                        }
                        None => {}
                    }
                } else if pressed.contains(Keys::A) {
                    self.send(Gesture::Click(Some(focus)), layer);
                }
                out -= Keys::A;
            }
            Mode::List => {
                // (The list's own cursor goes up and down it.)
                out -= DIRECTIONS;
                if free.intersects(Keys::UP | Keys::LEFT) {
                    out |= Keys::UP;
                } else if free.intersects(Keys::DOWN | Keys::RIGHT) {
                    out |= Keys::DOWN;
                }
                // (A keyboard's Enter chooses in it as A does.)
                let chooses = if self.hides { Keys::A | Keys::START } else { Keys::A };
                if pressed.intersects(chooses)
                    && let Some(focus) = self.focus(&p, layer)
                {
                    layer.point(Gesture::Click(Some(focus)));
                }
                out -= chooses;
            }
            Mode::Reading => {
                // (The whole text shows at once: the box is through it as
                // soon as it can be, so that one key or click closes it.)
                if layer.chatbox().is_some_and(|c| c.is_open() && !c.waits_for_key()) {
                    out |= Keys::B;
                }
            }
        }
        out
    }
}

/// What the description says of a target: the chip in it, as the screen checks
/// it, or the one its button shows; or the form.
fn described(p: &Presented, t: Target) -> Option<Read> {
    let slot = match t {
        Target::Slot(s) => s,
        Target::Pick(k) => *p.screen.selection().get(k as usize)?,
        Target::Form(k) => return p.form_list.and_then(|l| l.forms.get(k as usize).copied().flatten()).map(Read::Form),
        // (The form chosen, which the button shows.)
        Target::FormTab => return p.form_list.and_then(|l| l.forms.get(l.chosen? as usize).copied().flatten()).map(Read::Form),
        Target::FormExit => return None,
    };
    let chip = p.screen.chip_in(slot, p.folder).map(|c| nettai_battle::custom::screen::checked(c, &p.view).id);
    chip.or(p.screen.slots.get(slot as usize)?.face).map(Read::Chip)
}

/// What a key of the number row presses on the custom screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pressed {
    Slot(u8),
    FormTab,
    Form(u8),
}

/// What key `k` of the number row presses: 1 to 0 the ten cells, and the two
/// after them (- and =) the buttons at their end, the form list's first where
/// the game has one. While the list is open (`listed`), 1 on its forms from the
/// top, and of the rest its button's alone, which closes it.
pub(crate) fn pressed(p: &Presented, listed: bool, k: u8) -> Option<Pressed> {
    if let Some(list) = p.form_list.filter(|_| listed) {
        return if k < list.count { Some(Pressed::Form(k)) } else { pressed(p, false, k).filter(|&what| what == Pressed::FormTab) };
    }
    let ends = [has_list(p).then_some(Pressed::FormTab), Some(Pressed::Slot(SPECIAL_SLOT))];
    match k as usize {
        cell if cell < HAND + 2 => Some(Pressed::Slot(k)),
        end => ends.into_iter().flatten().nth(end - (HAND + 2)),
    }
}

/// The key that presses `what`.
fn pressed_by(p: &Presented, listed: bool, what: Pressed) -> Option<u8> {
    (0..=SPECIAL_SLOT).find(|&k| pressed(p, listed, k) == Some(what))
}

/// Whether the side's screen has a form list (EXE6's Crosses).
fn has_list(p: &Presented) -> bool {
    p.view.library.layout().form_list.is_some() && p.screen.megaman
}

/// Whether the side's screen has something in the slot by OK (Beast Out,
/// Unite, a link navi's chip).
fn has_special(p: &Presented) -> bool {
    !p.screen.slots[SPECIAL_SLOT as usize].kind.is_absent()
}

/// Whether the side's player is still to send their choice.
fn still_chooses(p: &Presented) -> bool {
    p.screen.phase.chooses() || matches!(p.screen.phase, Phase::Opening { .. })
}

/// How many buttons are at the cards' end: that slot's and the form list's.
fn at_the_end(p: &Presented) -> usize {
    has_special(p) as usize + has_list(p) as usize
}

/// `item` with chip `k` of side `side`'s hand, worth what the hand has it.
fn held(b: &Battle, side: u8, k: usize, item: Item) -> Item {
    let hand = &b.hands[side as usize & 1];
    Item { chip: hand.ids[k], damage: worth(b, hand.ids[k], hand.damage[k]), ..item }
}

/// What a chip of a hand that has it at `damage` shows.
fn worth(b: &Battle, chip: Option<ChipHandle>, damage: u16) -> ShownDamage {
    let shows = chip.is_some_and(|c| b.content.chip(c).flags.contains(ChipFlags::HAS_DAMAGE));
    if shows { ShownDamage::Of(damage) } else { ShownDamage::None }
}

/// The nearest target from `from`'s place in a direction: the items level
/// with it first; past the last on a row, round to the row's other end.
fn toward(items: &[Item], from: Target, direction: Keys) -> Option<Target> {
    let here = items.iter().find(|i| i.target == Some(from))?.at;
    let (cx, cy) = here.middle();
    let sideways = direction.intersects(Keys::LEFT | Keys::RIGHT);
    let sign = if direction.intersects(Keys::RIGHT | Keys::DOWN) { 1.0 } else { -1.0 };
    // How far along the direction an item is, and how far off level.
    let of = |i: &Item| {
        let (x, y) = i.at.middle();
        let gap = |a0: f32, a1: f32, b0: f32, b1: f32| (b0 - a1).max(a0 - b1).max(0.0);
        match sideways {
            true => (sign * (x - cx), gap(here.y, here.bottom(), i.at.y, i.at.bottom()), (y - cy).abs()),
            false => (sign * (y - cy), gap(here.x, here.right(), i.at.x, i.at.right()), (x - cx).abs()),
        }
    };
    let others = || items.iter().filter(|i| i.target.is_some() && i.target != Some(from)).map(|i| (i.target, of(i)));
    let nearest = |level: bool| {
        others()
            .filter(|&(_, (along, off, _))| along > 1.0 && (!level || off <= 0.0))
            .min_by(|(_, a), (_, b)| (a.0 + 4.0 * a.1 + 0.01 * a.2).total_cmp(&(b.0 + 4.0 * b.1 + 0.01 * b.2)))
    };
    let found = nearest(true).or_else(|| nearest(false).filter(|_| sideways)).or_else(|| {
        let round = others().filter(|&(_, (along, off, _))| sideways && along < -1.0 && off <= 0.0);
        round.min_by(|(_, a), (_, b)| (a.0 + 0.01 * a.2).total_cmp(&(b.0 + 0.01 * b.2)))
    });
    found.and_then(|(t, _)| t)
}

#[cfg(test)]
mod tests;
