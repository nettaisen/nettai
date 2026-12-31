//! A battle on screen (docs/app.md §1): the two cards while it is made ready, then the battle itself, with
//! nettai's menu over it when Start or Esc asks.
//!
//! A screen starts one with [`Shell::start_battle`] and stays its owner: the menu's controls are the owner's
//! (the practice menu is Practice's, the match menu Play's: their names begin `menu.`), and the owner hears
//! when the battle begins and ends ([`BattleEvent`]). The shell does the rest: it makes the match ready before
//! its first tick (the library's `preload`: docs/frontend.md §9), runs the ticks due each frame with the buttons
//! held, presents the picture, and takes the keys for the battle while nothing is over it.
//!
//! The game's own pause never runs: START in a fight is reported by the library, not acted on, and what it
//! opens is nettai's menu.
//!
//! A replay is watched through the library's `Viewer`, which is no battle of the shell's: the cards make it
//! ready the same way ([`Play::Watch`]) and hand it to the screen that asked ([`BattleEvent::Watching`]),
//! which keeps it, shows it in a `Picture` of its own ([`Shell::show_surface`]) and plays its sound
//! ([`Shell::play_samples`]).

use nettai_ui::Control;
use crate::builds::cast::Cast;
use crate::control;
use crate::errors::UserError;
use crate::games::Ready;
use crate::input::{Acts, Buttons};
use crate::nav::Key;
use crate::screens::ScreenId;
use crate::shell::Shell;
use crate::stage::{self, Stage, Surface};
use nettai_battle::BattleResult;
use nettai_frontend::driver::{Driver, StopReason};
use nettai_frontend::pointer::{PointerButton, PointerEvent, PointerKind};
use nettai_frontend::preload::{Part, Preload};
use nettai_frontend::replay::{Recorder, Replay};
use nettai_frontend::viewer::Viewer;
use nettai_match::Set;
use nettai_render::vfont::TextRenderer;
use nettai_ui::{BattleKind, VersusCard};
use slint::ComponentHandle;
use std::rc::Rc;
use std::time::Duration;
use web_time::Instant;

mod bands;
pub(crate) mod deck;
mod dimming;
pub(crate) mod halves;
mod hold;
mod motion;
pub mod shots;
pub(crate) mod link;
pub(crate) mod party;
pub(crate) mod pictured;

/// How a deck of a battle watched is shown ([`show_watched_on`]).
pub(crate) struct Watched<'a> {
    kit: &'a crate::builds::Kit,
    graphics: &'a nettai_frontend::game::Graphics,
    lang: &'static str,
    /// The chips' pictures are the redrawn ones, at this many display pixels a unit; none: the game's.
    redrawn: Option<f32>,
    /// Where the field starts, from the deck's top.
    field: f32,
    motion: bool,
    /// The battle's time ([`time_of_deck`]).
    now: Duration,
}

/// The time a deck is shown at, `into` its battle. (From a second in: what a deck was before the first tick is long over.)
pub(crate) fn time_of_deck(into: Duration) -> Duration {
    Duration::from_secs(1) + into
}

/// The buttons side `side` of a battle watched holds, as the pad has them.
pub(crate) fn held_by(battle: &nettai_battle::battle::Battle, side: u8) -> Buttons {
    Buttons::from_bits_retain((battle.inputs[side as usize & 1].held & nettai_battle::input::Keys::BUTTONS).bits())
}

/// The ticks a deck is made of before the one it is shown at, where it didn't follow the battle there
/// (`Viewer::once_more`): longer than anything on it lasts that it isn't told anew each tick.
pub(crate) const LEAD: u32 = 240;

/// Tell `view` the deck in `room` of the battle side `side` of `of` watches; its party's as it is now, where that changed.
/// `state` and `party`: what was kept of them. `corner`: the battle's own in the window.
#[allow(clippy::too_many_arguments)]
pub(crate) fn show_watched_on(view: &dyn deck::Shows, state: &mut deck::DeckState, party: &mut party::PartyState, of: &mut dyn nettai_frontend::deck::Decked, side: u8, room: nettai_frontend::deck::Room, corner: (f32, f32), how: &Watched) -> Option<nettai_ui::PartyHud> {
    let &Watched { kit, graphics, lang, redrawn, field, motion, now } = how;
    let moves = crate::games::Names::of(kit.content(), graphics).moves(of.battle(), side);
    let hud = party.hud(of.battle(), side, moves, |n| party::picture_of(redrawn, Some(kit), n), Default::default());
    // (What its player holds, on the pad where there is one.)
    let held = if room.touch { held_by(of.battle(), side) } else { Buttons::empty() };
    let made = deck::Made { kit, graphics, lang, bindings: None, party: party.shown(), result_follows: false, held, now, motion, field, redrawn };
    state.show(view, of, room, &mut Default::default(), corner, made);
    hud
}

/// How long the two cards show at the least. A match is ready in a few milliseconds once the game is loaded,
/// and a screen shown for two frames is a flash; the bars say how far the loading is, not this.
pub(crate) const CARDS_SHOWN: Duration = Duration::from_millis(500);

/// How long a frame of the cards spends making the match ready, at the most.
const STEP_BUDGET: Duration = Duration::from_millis(6);

/// What the cards make ready.
pub enum Play {
    /// A battle the shell runs: what plays its set (a live set against a dummy, a match over a link).
    Drive(Box<dyn Driver>),
    /// The same, its driver made as the battle begins: an online match's, on the channel its lobby gives once
    /// both sides have loaded (the `gate` holds the start until then). None: there is none after all, and no
    /// battle begins.
    Make(Box<dyn FnOnce() -> Option<Box<dyn Driver>>>),
    /// A replay to watch, from a side (none: its recorder's). Its set is `replay::set_of`'s.
    Watch(Box<Replay>, Option<u8>),
}

/// The music a battle plays (docs/app.md §1, "The battle's music").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BattleMusic {
    /// The player's pick: Practice's own sessions (the pick is Practice's alone: the user, "why does the music
    /// setting carry over from practice mode into pvp mode?").
    Picked,
    /// Each round's background's: a match, a replay (the user: "for pvp it should use the game's default for
    /// now", then backgrounds paired with music, "Everywhere").
    Background,
    /// None of its own: the menus' music goes on under it (the practice battle beside a waiting invite: the user,
    /// "in the practice mode while the lobby is waiting, don't switch the music").
    None,
}

/// A battle to start.
pub struct BattleStart {
    /// The screen that starts it: its menu's controls and its events are that screen's.
    pub owner: ScreenId,
    /// Which menu Start opens.
    pub kind: BattleKind,
    /// The game it is of (ready).
    pub game: String,
    /// The game as it is drawn and heard, and its content played: other content of it than its own (a replay's,
    /// made on another revision: `Games::other_ready`); none, the game's own.
    pub ready: Option<std::rc::Rc<crate::games::Ready>>,
    /// The set played, and what plays it.
    pub set: Set,
    pub play: Play,
    /// The side whose console is shown: the local player's.
    pub viewer: u8,
    /// What it is recorded with, if it is.
    pub recorder: Option<Recorder>,
    /// The two cards shown while it is made ready, left and right; none: it starts with no cards (the practice
    /// battle beside a waiting invite).
    pub cards: Option<[VersusCard; 2]>,
    /// Its music.
    pub music: BattleMusic,
    /// Online: called each frame with how far this side is (0 to 1), it tells the other side and says how far
    /// that one is. The battle starts when both are 1. None: nobody to wait for.
    pub gate: Option<Box<dyn FnMut(f32) -> f32>>,
}

/// What a battle's owner hears of it.
pub enum BattleEvent {
    /// It is ready and its first tick is about to run.
    Started,
    /// The replay asked for is ready to watch: its viewer, which is the owner's from here.
    Watching(Box<Viewer>),
    /// The set is over: how it went for this player (none: nobody's).
    Finished(#[allow(dead_code)] Option<BattleResult>),
    /// It stopped without ending: why, as a player can be told it (`UserError::of_stop`). The detail is in
    /// the log.
    Stopped(StopReason),
}

/// The battle on screen.
pub struct Battle {
    pub stage: Stage,
    /// When it was made, which its deck's time is from.
    made: Instant,
    pub owner: ScreenId,
    pub kind: BattleKind,
    pub game: String,
    /// Its music: with none, the menus' music goes on under it.
    pub music: BattleMusic,
    /// The side whose console is shown.
    pub viewer: u8,
    /// nettai's menu is over it.
    menu: bool,
    /// Something of its owner's is over it, which has the keys (a match's result: [`Shell::cover_battle`]).
    covered: bool,
    /// The owner has heard how it ended.
    over: bool,
    /// Its owner keeps the keys from it while it shows something over it that they move (a match's builds while
    /// Tab is held: [`Shell::keep_keys`]): no button reaches the battle, and the moves are the owner's to scroll.
    kept: bool,
    /// Under the menu it is held where it stands, its sound and its scenery going on, if it can stop (not an
    /// online match): `battle/hold.rs`.
    hold: hold::Hold,
    /// Online: the round trip's recent past, for the link panel (`battle/link.rs`).
    link: link::LinkHistory,
    /// A party battle's party beside it: the switches asked, and what the window shows (`battle/party.rs`).
    party: party::PartyState,
    /// The battle deck, where the battle is played on it (`battle/deck.rs`).
    deck: deck::DeckState,
}

/// The keys of a phone's pad held sideways that are over the custom screen's window, by bit: SELECT, the four
/// directions, R and L (A, B and START stay).
pub(crate) const PAD_OVER_WINDOW: Buttons =
    Buttons::SELECT.union(Buttons::RIGHT).union(Buttons::LEFT).union(Buttons::UP).union(Buttons::DOWN).union(Buttons::R).union(Buttons::L);

impl Battle {
    /// Whether the battle has the keys: it runs, and nothing is over it.
    pub fn playing(&self) -> bool {
        !self.menu && !self.over && !self.covered
    }

    /// The player's custom screen is up: the keys and the pads do what they do there ([`Acts::buttons`]).
    pub fn on_custom(&self) -> bool {
        let battle = self.stage.player.battle();
        battle.round.mode == nettai_battle::battle::mode::CUSTOM || battle.presented(self.viewer).is_some()
    }

    /// The player has something to switch: partners, or a navi with two charged moves.
    pub fn switches(&self) -> bool {
        let battle = self.stage.player.battle();
        nettai_frontend::party::view(battle, self.viewer).is_some() || nettai_frontend::party::charged_move(battle, self.viewer).is_some()
    }

    pub fn menu_open(&self) -> bool {
        self.menu
    }

    /// Start what it plays over from its beginning (a set from its first round), if it can stop (not an online
    /// match): it runs again, and its owner will hear of its end again (a practice set that ended starts over).
    /// False, and nothing changes, in real time.
    pub fn restart(&mut self) -> bool {
        if !self.stage.player.restart() {
            return false;
        }
        self.hold.reset(&mut self.stage.player);
        self.over = false;
        self.stage.hold();
        self.stage.surface.stale = true;
        true
    }
}

/// Whether a piece of art is unpacked.
pub(crate) type Unpacked = Box<dyn Fn() -> bool>;

/// A battle being made ready.
pub struct Loading {
    pub(crate) start: BattleStart,
    /// When the cards came up: once their art is drawn, whole. (What was shown stays till then.)
    began: Option<Instant>,
    /// Made on the first frame after the cards are up.
    preload: Option<Preload>,
    /// The art the battle shows, being unpacked: each says when it is.
    art: Vec<Unpacked>,
    theirs: f32,
}

/// A pointer's event as the UI says it (`Shell.picture-pointer`, `DeckView.pointer`): its kind and its button.
fn pointer_event(kind: i32, button: i32) -> (PointerKind, PointerButton) {
    let kind = match kind {
        0 => PointerKind::Down,
        1 => PointerKind::Up,
        2 => PointerKind::Moved,
        3 => PointerKind::Cancel,
        _ => PointerKind::Left,
    };
    let button = match button {
        0 => PointerButton::Primary,
        1 => PointerButton::Secondary,
        _ => PointerButton::Other,
    };
    (kind, button)
}

/// What a player brings: the game's builds, and who fights for them.
type Brought = (Rc<crate::builds::Kit>, Cast);

/// A half's place in display pixels, `factor` to a unit.
fn half_place(factor: f32, upright: bool, width: f32, height: f32, by: f32) -> halves::Place {
    let size = |units: f32| (units * factor).round().max(1.0) as u32;
    halves::Place { width: size(width), height: size(height), by: size(by), upright }
}

/// A second, small picture ([`Shell::show_inset`]), in the window's logical pixels.
pub struct Inset {
    pub image: Option<slint::Image>,
    pub width: f32,
    pub height: f32,
    /// Where the frame is in it (cut by it, where it is larger).
    pub picture: crate::nav::Rect,
}

impl Shell {
    /// Start a battle: the two cards while it is made ready, then the battle. The battle before it, if there
    /// is one, ends unheard.
    pub fn start_battle(&mut self, start: BattleStart) {
        self.battle = None;
        self.nav.close(control::Part::Menu);
        let ui = self.ui();
        let shell = ui.global::<nettai_ui::Shell>();
        if let Some(cards) = &start.cards {
            let ready = start.ready.clone().or_else(|| self.games.ready(&start.game));
            self.lay_cards(ready, start.kind, &start.game, &start.set, start.viewer, cards);
        }
        shell.set_battle(BattleKind::None);
        shell.set_battle_menu(false);
        self.loading = Some(Loading { start, began: None, preload: None, art: Vec::new(), theirs: 0.0 });
    }

    /// The two cards of a set of game `game`, seen from `viewer`'s side, as they are to be shown: their art is drawn from
    /// now on ([`Shell::raise_cards`] has them up).
    pub(crate) fn lay_cards(&self, ready: Option<Rc<Ready>>, kind: BattleKind, game: &str, set: &Set, viewer: u8, [left, right]: &[VersusCard; 2]) {
        // (What an opponent online brings isn't shown before the battle does, unless the setups are open: their card names
        // it.)
        let hidden = kind == BattleKind::Online && right.navi.is_empty();
        let kit = ready.and_then(|ready| crate::builds::kit_of(game, &ready));
        let navi = |side: u8| {
            let (kit, first, side) = (kit.clone()?, set.first(), side as usize & 1);
            let rules = first.players[side].rules.clone().map(|block| nettai_match::Side { facts: nettai_match::facts::Facts::of_block(block) });
            let cast = match rules {
                Some(side) => Cast::of_side(kit.content(), &side, None),
                None => Cast::alone(first.navi_stats[side].navi),
            };
            Some((kit, cast))
        };
        self.show_halves(navi(viewer), navi(viewer ^ 1).filter(|_| !hidden), hidden);
        let ui = self.ui();
        let shell = ui.global::<nettai_ui::Shell>();
        shell.set_versus_left(left.clone());
        shell.set_versus_right(right.clone());
    }

    /// The cards laid out come up once their art is drawn, whole: whether they did.
    pub(crate) fn raise_cards(&self) -> bool {
        if !self.halves_drawn() {
            return false;
        }
        let ui = self.ui();
        let shell = ui.global::<nettai_ui::Shell>();
        shell.set_versus(true);
        // (The field's hexagons rush as a battle is entered.)
        shell.set_rush_seq(shell.get_rush_seq() + 1);
        true
    }

    /// How far the two cards' bars are.
    pub(crate) fn fill_cards(&self, bars: [f32; 2]) {
        let ui = self.ui();
        let shell = ui.global::<nettai_ui::Shell>();
        let (mut left, mut right) = (shell.get_versus_left(), shell.get_versus_right());
        (left.progress, right.progress) = (bars[0], bars[1]);
        shell.set_versus_left(left);
        shell.set_versus_right(right);
    }

    /// The cards go; as what they were for begins (`begins`), with the jack-in.
    pub(crate) fn drop_cards(&mut self, begins: bool) {
        self.ui().global::<nettai_ui::Shell>().set_versus(false);
        if begins {
            self.jack_in();
        }
    }

    /// A frame of the cards: the match made ready a few steps at a time, and the battle begun once it is, the
    /// other side is, and the cards were up long enough to be seen. What its owner hears, once it is ready.
    pub(crate) fn load_battle(&mut self, now: Instant) -> Option<(ScreenId, BattleEvent)> {
        let mut loading = self.loading.take()?;
        let Some(ready) = loading.start.ready.clone().or_else(|| self.games.ready(&loading.start.game)) else {
            crate::errors::log("starting a battle", &format_args!("{} isn't ready", loading.start.game));
            self.loading_failed();
            return None;
        };
        let ui = self.ui();
        let shell = ui.global::<nettai_ui::Shell>();
        let Some(began) = loading.began else {
            if loading.start.cards.is_none() || self.raise_cards() {
                loading.began = Some(now);
            }
            self.loading = Some(loading);
            return None;
        };
        match &mut loading.preload {
            // (The first frame shows the cards; the work starts on the next.)
            None => {
                let start = &loading.start;
                let (preload, art) = self.preload(&ready, start.kind, &start.game, &start.set, start.viewer, start.music);
                loading.preload = Some(preload);
                loading.art = art;
            }
            Some(preload) => {
                let began = Instant::now();
                while preload.step() && began.elapsed() < STEP_BUDGET {}
                if let Some(why) = preload.stopped() {
                    crate::errors::log("making a battle ready", &why);
                    self.loading_failed();
                    return None;
                }
            }
        }
        let preload = loading.preload.as_ref().expect("made above");
        let mine = preload.fraction();
        loading.theirs = match &mut loading.start.gate {
            Some(gate) => gate(mine),
            None => mine,
        };
        if loading.start.cards.is_some() {
            // A bar a card: online each is its machine's; alone both are this one's, each side's own steps
            // with the match's.
            let side = |n: u8| (preload.fraction_of(Part::Match) + preload.fraction_of(Part::Side(n))) / 2.0;
            let bars = if loading.start.gate.is_some() { [mine, loading.theirs] } else { [side(0), side(1)] };
            let bars = if loading.start.viewer == 1 && loading.start.gate.is_none() { [bars[1], bars[0]] } else { bars };
            self.fill_cards(bars);
        }
        let seen = loading.start.cards.is_none() || now.saturating_duration_since(began) >= CARDS_SHOWN;
        // (Nothing of the battle's comes in after it has begun.)
        // (Practice's menu opens over it, with its places' pictures.)
        let places = loading.start.owner == ScreenId::Practice && self.practice.thumbs.is_making(&loading.start.game);
        let whole = !places && loading.art.iter().all(|unpacked| unpacked());
        if !preload.done() || loading.theirs < 1.0 || !seen || !whole || self.hold_cards {
            self.loading = Some(loading);
            return None;
        }
        // The battle.
        let Loading { start, preload, .. } = loading;
        let preload = preload.expect("made above");
        for missing in preload.missing() {
            crate::errors::log("the game's assets lack something this battle draws", &missing);
        }
        let driver = match start.play {
            Play::Drive(driver) => driver,
            Play::Make(make) => match make() {
                Some(driver) => driver,
                None => {
                    crate::errors::log("starting a battle", &"its driver wasn't made");
                    self.loading_failed();
                    return None;
                }
            },
            // A replay's viewer is its screen's: the cards go, and the screen shows it.
            Play::Watch(replay, side) => {
                self.drop_cards(true);
                return self.viewer_of(preload, &replay, side).map(|viewer| (start.owner, BattleEvent::Watching(viewer)));
            }
        };
        let mut player = preload.player(driver);
        if let Some(recorder) = start.recorder
            && let Err(why) = player.record(recorder)
        {
            crate::errors::log("recording the battle", &why);
        }
        let mut stage = Stage::new(player);
        let (music, effects) = self.sound.battle_levels();
        stage.player.set_sound_levels(if start.music == BattleMusic::None { 0.0 } else { music }, effects);
        stage.hold();
        self.drop_cards(start.cards.is_some());
        shell.set_battle(start.kind);
        shell.set_battle_menu(false);
        shell.set_connection_shown(false);
        shell.set_connection_open(false);
        self.keys.pressed.clear();
        self.battle = Some(Battle { stage, made: Instant::now(), owner: start.owner, kind: start.kind, game: start.game, music: start.music, viewer: start.viewer, menu: false, covered: false, over: false, kept: false, hold: Default::default(), link: Default::default(), party: Default::default(), deck: Default::default() });
        Some((start.owner, BattleEvent::Started))
    }

    /// The work of making a set of game `game` ready to be shown from `viewer`'s side, none of it done yet, and what says
    /// whether the art it shows is unpacked.
    pub(crate) fn preload(&self, ready: &Rc<Ready>, kind: BattleKind, game: &str, set: &Set, viewer: u8, music: BattleMusic) -> (Preload, Vec<Unpacked>) {
        // The picture's size as the battle will show it: the text is laid out at it.
        let ui = self.ui();
        let size = ui.window().size();
        let (width, height) = (size.width as f32, size.height as f32);
        let fit = match self.settings.style().deck() {
            true => self.deck_fit(width, height, 0.0, self.deck_room(width / ui.window().scale_factor(), height / ui.window().scale_factor(), kind == BattleKind::Replay)),
            false => self.fit(width, height),
        };
        let enhancements = self.enhancements();
        let graphics = ready.graphics(self.i18n.code);
        let font = ready.loaded.font_in(self.i18n.code).filter(|_| enhancements.wants_font());
        let renderer = graphics.renderer(enhancements, font.clone());
        let mut art: Vec<Unpacked> = Vec::new();
        // (The chips' pictures redrawn, unpacked before the first custom screen shows them.)
        if let Some(pictures) = graphics.chip_pictures.as_ref().filter(|_| enhancements.chips) {
            let content = ready.content();
            let chips = set.folders()[viewer as usize & 1].chips.iter();
            if let Some(kit) = crate::builds::kit_of(game, ready) {
                kit.pictures.want_portraits();
                // (Both builds are shown over the battle, which can't wait for their pictures.)
                crate::builds::overview::want_chips(self, &kit, set.folders());
                art.push(Box::new(move || kit.pictures.portraits_unpacked()));
            }
            if let Some(portraits) = &graphics.form_portraits {
                portraits.want();
            }
            let unpacked = pictures.want(chips.map(|c| nettai_content_api::keys::local(&content.defs.chip(c.id).key).to_string()).collect());
            art.push(Box::new(move || unpacked.load(std::sync::atomic::Ordering::Acquire)));
        }
        // (The music the player picked, the backgrounds' or a theme, where the battle plays the pick; else the
        // backgrounds': `crate::music`.)
        let music = if music == BattleMusic::Picked { self.battle_music() } else { crate::music::Music::Background };
        let sound = crate::music::sound(&self.games, ready, &music);
        let rounds = crate::music::round_music(&self.games, ready, &music);
        let preload = Preload::with(renderer, font.map(TextRenderer::new), sound, set, viewer, fit.presented());
        (preload.round_music(rounds).remixes(crate::remix::remixes(self, ready)), art)
    }

    /// The viewer of `replay`, whose set `preload` has made ready; none, and the player is told, where it can't be
    /// watched. (Its set is started again there: an engine that stops is a failure, not a crash.)
    pub(crate) fn viewer_of(&mut self, preload: Preload, replay: &Replay, side: Option<u8>) -> Option<Box<Viewer>> {
        match nettai_frontend::session::in_engine(|| preload.viewer(replay, side)) {
            Ok(Ok(viewer)) => Some(Box::new(viewer)),
            Ok(Err(refused)) => {
                self.fail(UserError::of_refusal("opening a replay", &refused));
                None
            }
            Err(panic) => {
                crate::errors::log("opening a replay", &format_args!("the engine stopped starting its set: {}", nettai_frontend::session::panic_message(panic.as_ref())));
                self.fail(UserError::Other);
                None
            }
        }
    }

    /// The players' halves of the window (`Halves`): the navi each side brings and its partners after it, whose art is
    /// there; `hidden`: the right one's aren't to be known yet.
    pub fn show_halves(&self, left: Option<Brought>, right: Option<Brought>, hidden: bool) {
        let ui = self.ui();
        let shell = ui.global::<nettai_ui::Shell>();
        let (factor, redrawn) = (self.pixels(), self.redrawn_chips().is_some());
        let key = |half: &Option<Brought>| match half {
            Some((kit, cast)) => slint::format!("{:p} {cast:?} {factor} {redrawn}", Rc::as_ptr(kit)),
            _ => Default::default(),
        };
        let [left_key, right_key] = [key(&left), key(&right)];
        let half = |of: Option<Brought>, mine| of.map(|(kit, cast)| kit.pictures.half(cast, mine, redrawn));
        self.halves.set(true, left_key.clone(), half(left, true));
        self.halves.set(false, right_key.clone(), half(right, false));
        let (halves, theme) = (self.halves.clone(), ui.as_weak());
        shell.on_half_art(move |_, _, left, width, height, by| {
            let upright = theme.upgrade().is_some_and(|ui| ui.global::<nettai_ui::Theme>().get_phone());
            halves.get(left, half_place(factor, upright, width, height, by))
        });
        shell.set_half_hidden(hidden);
        shell.set_half_left(left_key);
        shell.set_half_right(right_key);
    }

    /// Whether the halves are drawn as the window has them now, both whole (they are asked for where they aren't).
    fn halves_drawn(&self) -> bool {
        let factor = self.pixels();
        let ui = self.ui();
        let (upright, line) = (ui.global::<nettai_ui::Theme>().get_phone(), ui.global::<nettai_ui::HalfLine>());
        let size = ui.window().size().to_logical(ui.window().scale_factor());
        let (width, by) = (line.invoke_wide(upright, size.width), line.invoke_leans(upright, size.width));
        let drawn = |left| self.halves.is_drawn(left, half_place(factor, upright, width, line.invoke_tall(upright, left, size.height), by));
        // (Both are asked for.)
        let both = [true, false].map(drawn);
        both == [true; 2]
    }

    /// A frame of those halves: what was drawn is taken, and the lobby has them once both are. There, they stay as one is
    /// drawn again.
    pub(crate) fn follow_halves(&self) {
        let ui = self.ui();
        let shell = ui.global::<nettai_ui::Shell>();
        if self.halves.frame() {
            shell.set_halves_drawn(shell.get_halves_drawn() + 1);
        }
        let play = ui.global::<nettai_ui::PlayView>();
        let there = shell.get_versus() || (shell.get_screen() == nettai_ui::Screen::Play && play.get_part() == nettai_ui::PlayPart::Lobby);
        let ready = !shell.get_half_left().is_empty() && self.halves_drawn();
        shell.set_halves_ready(ready || there && shell.get_halves_ready());
    }

    /// A battle that had its cards begins: it jacks in (docs/design/app-ui.md §4, "Motion"), the set piece drawn
    /// over its first frames, the field rushing again, and the game's own encounter sound. The battle starts
    /// when it would have all the same: the set piece is the UI's alone, and nothing waits on it.
    fn jack_in(&mut self) {
        let ui = self.ui();
        let shell = ui.global::<nettai_ui::Shell>();
        shell.set_jack_in_seq(shell.get_jack_in_seq() + 1);
        shell.set_rush_seq(shell.get_rush_seq() + 1);
        self.sound.play(crate::sound::Cue::JackIn);
    }

    fn loading_failed(&mut self) {
        self.loading = None;
        self.ui().global::<nettai_ui::Shell>().set_versus(false);
        self.fail(UserError::Other);
    }

    /// Whether a battle is being made ready (the cards show).
    pub fn loading_battle(&self) -> bool {
        self.loading.is_some()
    }

    /// Whether the battle being made ready is `owner`'s.
    pub fn loading_of(&self, owner: ScreenId) -> bool {
        self.loading.as_ref().is_some_and(|l| l.start.owner == owner)
    }

    /// Give up the battle being made ready (its owner asks: an invite canceled).
    pub fn cancel_loading(&mut self) {
        if self.loading.take().is_some() {
            self.ui().global::<nettai_ui::Shell>().set_versus(false);
        }
    }

    /// The battle's owner keeps the keys from it, or gives them back ([`Battle::kept`]).
    pub fn keep_keys(&mut self, kept: bool) {
        if let Some(b) = &mut self.battle {
            b.kept = kept;
        }
    }

    /// Whether the battle's owner keeps the keys from it now (its moves are the owner's to scroll).
    pub fn keys_kept(&self) -> bool {
        self.battle.as_ref().is_some_and(|b| b.kept)
    }

    /// Whether the battle has the keys now.
    pub fn battle_has_keys(&self) -> bool {
        self.battle.as_ref().is_some_and(Battle::playing) && self.dialog.is_none()
    }

    /// Open nettai's menu over the battle. A battle that can stop (practice) is held under it from the next
    /// frame, its sound and its scenery going on (`battle/hold.rs`); an online match keeps running.
    pub fn open_menu(&mut self) {
        let Some(b) = &mut self.battle else { return };
        if b.menu || b.over {
            return;
        }
        b.menu = true;
        self.keys.release();
        self.nav.open(control::Part::Menu, Key::new(Control::MenuResume, 0));
        self.ui().global::<nettai_ui::Shell>().set_battle_menu(true);
    }

    /// Put something of the battle's owner's over it, or take it away (a match's result: its controls,
    /// `scope`, `focus` focused): while it is there the keys are its own, not the battle's.
    pub fn cover_battle(&mut self, scope: control::Part, focus: Option<Key>) {
        let Some(b) = &mut self.battle else { return };
        b.covered = focus.is_some();
        self.keys.release();
        match focus {
            Some(focus) => self.nav.open(scope, focus),
            None => self.nav.close(scope),
        }
    }

    /// Close the menu: the battle has the keys again.
    pub fn close_menu(&mut self) {
        let Some(b) = &mut self.battle else { return };
        if !b.menu {
            return;
        }
        b.menu = false;
        b.stage.hold();
        self.keys.release();
        self.nav.close(control::Part::Menu);
        self.ui().global::<nettai_ui::Shell>().set_battle_menu(false);
    }

    /// End the battle: the owner's screen shows again.
    pub fn end_battle(&mut self) {
        let Some(mut b) = self.battle.take() else { return };
        // The loading screens' check: a battle made ready loads no runtime and reads nothing while it plays.
        let late = b.stage.player.late();
        if late.runtimes > 0 || late.reads > 0 {
            crate::errors::log("a battle loaded late", &format_args!("{} runtimes, {} parts read from disk, while it played", late.runtimes, late.reads));
        }
        self.nav.close(control::Part::Menu);
        let ui = self.ui();
        let shell = ui.global::<nettai_ui::Shell>();
        // Its picture is nobody's now: taken away at once (a screen that leaves next keeps what it showed).
        self.showing.reset();
        if let Some(shown) = self.showing.tell() {
            shell.set_picture_shown(shown);
        }
        shell.set_battle(BattleKind::None);
        shell.set_battle_menu(false);
        shell.set_picture_hand(false);
        shell.set_connection_shown(false);
        shell.set_connection_open(false);
        shell.set_party(Default::default());
        shell.set_hears_mic(false);
        shell.set_breath(0);
        b.deck.hide(&ui.global::<nettai_ui::DeckView>(), &mut self.touch);
        self.keys.release();
    }

    /// A frame of the battle: the ticks due with the buttons held, its picture, its samples (into `samples`).
    /// The ticks that ran, for the menus' sound to keep time with (a battle held under the menu runs its ticks
    /// for its sound and its scenery); and what its owner should hear.
    pub(crate) fn run_battle(&mut self, now: Instant, samples: &mut Vec<[f32; 2]>) -> (Option<u32>, Option<(ScreenId, BattleEvent)>) {
        let Some(mut b) = self.battle.take() else { return (None, None) };
        b.hold.before(b.menu, &mut b.stage.player);
        let held = if b.playing() && !b.kept && self.dialog.is_none() { (self.keys.held | self.pad.held(&self.bindings)).buttons(b.on_custom()) | self.touch.held() } else { Buttons::empty() };
        // The deck round it, where it is played on one.
        let ui = self.ui();
        let deck = ui.global::<nettai_ui::DeckView>();
        let room = (self.settings.style().deck() && deck.get_width() > 0.0 && deck.get_height() > 0.0).then(|| self.deck_room(deck.get_width(), deck.get_height(), false));
        b.stage.player.set_deck(room);
        // (The window may have turned since.)
        let perspective = self.enhancements().perspective;
        if b.stage.player.renderer().enhancements().perspective != perspective {
            b.stage.set_perspective(perspective);
        }
        b.deck.keyed(self.keys.held, self.pad.held(&self.bindings));
        b.stage.player.hide_deck_focus(!b.deck.padded());
        // (The microphone's button is heard in the fight.)
        let hears = b.playing() && !b.kept && self.dialog.is_none() && !b.on_custom();
        b.stage.player.breathe(hears.then(|| held.contains(Buttons::MIC)));
        // (A party battle's switches are asked of the player; the battle's buttons alone go on.)
        let buttons = b.party.take_switches(&mut b.stage.player, b.viewer, held);
        let ran = b.stage.advance(now, buttons.keys(), &mut self.keys.pressed);
        let ticks = Some(ran);
        // START in the fight: the game's pause is nettai's menu (asked of the host: the game's own never runs).
        let asked = b.stage.player.take_pause_requests()[b.viewer.min(1) as usize] && b.playing();
        std::mem::swap(samples, &mut b.stage.samples);
        b.stage.samples.clear();
        // (A party's partners are the deck's, or in the picture itself.)
        let tabs = if self.settings.style().deck() { None } else { b.party.tabs(b.stage.player.battle(), b.viewer) };
        b.stage.player.renderer().hud_state.party = tabs;
        self.show(&mut b.stage);
        b.stage.report(now);
        if let Some(s) = b.stage.stats.as_mut() {
            s.audio_queued = s.audio_queued.max(self.sound.queued());
        }
        // The connection's corner, and the party beside the battle.
        let ui = self.ui();
        let shell = ui.global::<nettai_ui::Shell>();
        shell.set_hears_mic(b.stage.player.hears_mic());
        shell.set_breath(b.stage.player.breath().shown() as i32);
        let kit = self.games.ready(&b.game).and_then(|ready| crate::builds::kit_of(&b.game, &ready));
        let keys = [Acts::SWITCH_LEFT, Acts::SWITCH_RIGHT].map(|act| (self.bindings.key_cap(act).into(), self.bindings.pad_drawn(act, &[])));
        let picture = |n| party::picture_of(self.redrawn_chips(), kit.as_deref(), n);
        let moves = kit.as_ref().map(|kit| crate::games::Names::of(kit.content(), &kit.ready.graphics(self.i18n.code)).moves(b.stage.player.battle(), b.viewer)).unwrap_or_default();
        b.party.show(&shell, b.stage.player.battle(), b.viewer, moves, picture, keys);
        match (room, &kit) {
            (Some(room), Some(kit)) => {
                let graphics = kit.ready.graphics(self.i18n.code);
                let made = deck::Made { kit, graphics: &graphics, lang: self.i18n.code, bindings: Some(&self.bindings), party: shell.get_party(), result_follows: b.kind == BattleKind::Online, held: self.touch.held(), now: time_of_deck(now.saturating_duration_since(b.made)), motion: ui.global::<nettai_ui::Theme>().get_motion(), redrawn: self.redrawn_chips(), field: self.field_top(deck.get_width(), deck.get_height(), room) };
                b.deck.show(&deck, &mut b.stage.player, room, &mut self.touch, (deck.get_x(), deck.get_y()), made);
            }
            _ => b.deck.hide(&deck, &mut self.touch),
        }
        // The custom screen by pointer, where the settings have it on (off, its screen is the keys' and the pad's
        // alone): the picture takes it while the battle has the keys and its screen something
        // to point at (the window at rest); a phone held sideways gives its pad's keys over the window way while the
        // screen is open (docs/design/custom-screen-actions.md §5).
        let has_keys = b.playing() && !b.kept && self.dialog.is_none();
        let by_pointer = has_keys && self.settings.custom_pointer && room.is_none();
        let pointer = by_pointer && b.stage.player.takes_pointer();
        shell.set_screen_pointer(pointer);
        // (The mouse's cursor a hand over what a click there takes, as over the app's controls.)
        shell.set_picture_hand(pointer && b.stage.player.pointer_on_target());
        let sideways = cfg!(any(target_os = "ios", target_os = "android")) && !self.scale.phone;
        let local = b.stage.player.battle().setup.local_side;
        let away = if sideways && by_pointer && b.stage.player.battle().presented(local).is_some() { PAD_OVER_WINDOW } else { Buttons::empty() };
        shell.set_pad_gives_way(!away.is_empty());
        self.touch.give_way(away);
        if let Some(net) = b.stage.player.net_status() {
            // (The bars are the library's quality, from the round trip and how steady it is; while the link
            // is down, the seconds until it gives up, or those it has been down where it never does.)
            shell.set_connection_shown(true);
            shell.set_connection_level(net.quality.map_or(0, |q| q.bars() as i32));
            shell.set_connection_warns(b.link.warns(now, net.quality));
            shell.set_connection_ping(net.ping_ms.map_or(-1, |ms| ms.round() as i32));
            shell.set_connection_down(net.reconnecting.map_or(-1, |r| r.gives_up_in.unwrap_or(r.elapsed).as_secs() as i32));
            // The link panel's figures, while it is open, at each sample of the round trip.
            if b.link.sample(now, &net) && shell.get_connection_open() {
                shell.set_link(b.link.figures(&net));
            }
        }
        // How it ended, told once.
        let mut event = None;
        if !b.over {
            if b.stage.player.finished() {
                b.over = true;
                event = Some(BattleEvent::Finished(b.stage.player.result()));
            } else if let Some(why) = b.stage.player.stopped() {
                let reason = b.stage.player.stop_reason().unwrap_or(StopReason::Internal);
                crate::errors::log("the battle stopped", &format_args!("{reason:?}: {why}"));
                b.over = true;
                event = Some(if reason == StopReason::Finished { BattleEvent::Finished(b.stage.player.result()) } else { BattleEvent::Stopped(reason) });
            }
        }
        let owner = b.owner;
        self.battle = Some(b);
        if asked && event.is_none() {
            self.open_menu();
        }
        (ticks, event.map(|e| (owner, e)))
    }

    /// The pointer on the battle's picture (`Shell.picture-pointer`: its kind, its button, its place in the
    /// picture in logical pixels; the mouse's and a finger's alike), to the battle's player in the frame's pixels:
    /// the local player's custom screen's (`Player::point`), while the battle has the keys.
    pub fn picture_pointer(&mut self, kind: i32, button: i32, x: f32, y: f32) {
        let ui = self.ui();
        let shell = ui.global::<nettai_ui::Shell>();
        let (width, height) = (shell.get_picture_width(), shell.get_picture_height());
        let dialog = self.dialog.is_some();
        let Some(b) = self.battle.as_mut().filter(|b| b.playing() && !b.kept && !dialog) else { return };
        if width <= 0.0 || height <= 0.0 {
            return;
        }
        let size = b.stage.player.renderer().frame_size();
        let (kind, button) = pointer_event(kind, button);
        let (x, y) = (x / width * size.width as f32, y / height * size.height as f32);
        b.stage.player.point(PointerEvent { kind, button, x, y });
    }

    /// The pointer on the battle deck (`DeckView.pointer`), at its place in the battle's room, while the battle has the
    /// keys: a chip, a button or OK is the custom screen's; a key of the fight's is held while it is; the menu opens.
    pub fn deck_pointer(&mut self, kind: i32, button: i32, x: f32, y: f32) {
        let dialog = self.dialog.is_some();
        let Some(b) = self.battle.as_mut().filter(|b| b.playing() && !b.kept && !dialog) else { return };
        let (kind, button) = pointer_event(kind, button);
        let before = self.touch.held();
        let pressed = b.deck.point(&mut b.stage.player, &mut self.touch, kind, button, x, y);
        if self.touch.held().intersects(!before) {
            self.keys.pressed.push(Instant::now());
        }
        self.show_pad();
        if pressed == Some(deck::Press::Menu) {
            self.open_menu();
        }
    }

    /// Whether the selected game's portraits are unpacked, where the collection's art is shown; they are asked for.
    pub(crate) fn portraits_ready(&self) -> bool {
        self.redrawn_chips().is_none()
            || crate::builds::kit(self).is_none_or(|kit| {
                kit.pictures.want_portraits();
                kit.pictures.portraits_unpacked()
            })
    }

    /// The chips' pictures shown are the redrawn ones, at this many display pixels a unit; none: the game's.
    pub fn redrawn_chips(&self) -> Option<f32> {
        self.settings.enhancements().chips.then_some(self.pixels())
    }

    /// How many display pixels a unit is.
    pub fn pixels(&self) -> f32 {
        self.scale.os * self.scale.unit
    }

    /// How many display pixels wide the collection's art is that a face of `units` shows; none: the game's faces are.
    pub fn face_width(&self, units: f32) -> Option<u32> {
        self.redrawn_chips().map(|pixels| (units * pixels).round().max(2.0) as u32)
    }

    /// The battle deck's room in a battle of `width` by `height` units, in the window's layout; `watched`: nobody plays on
    /// it (a replay's), so it has a pad only on a phone upright, where there is room for one, to show what its player presses.
    fn deck_room(&self, width: f32, height: f32, watched: bool) -> nettai_frontend::deck::Room {
        let room = deck::room(width, height, self.scale.phone, self.scale.sideways, self.ui().global::<nettai_ui::Theme>().get_phone_app());
        nettai_frontend::deck::Room { touch: room.touch && (!watched || self.scale.phone), ..room }
    }

    /// The room of a watched battle's deck in the screen's (`DeckRoom`), where the battle style has one.
    pub fn watched_room(&self) -> Option<nettai_frontend::deck::Room> {
        let ui = self.ui();
        let deck = ui.global::<nettai_ui::DeckView>();
        let (width, height) = (deck.get_width(), deck.get_height());
        (self.settings.style().deck() && width > 0.0 && height > 0.0).then(|| self.deck_room(width, height, true))
    }

    /// Tell the window the other console's deck in `room`, as [`Shell::show_watched`] does the shown one's: in its small
    /// picture `inset` units wide, or beside the shown one's in the window (`None`).
    #[allow(clippy::too_many_arguments)]
    pub fn show_watched_other(&self, state: &mut deck::DeckState, party: &mut party::PartyState, of: &mut dyn nettai_frontend::deck::Decked, side: u8, kit: &crate::builds::Kit, room: nettai_frontend::deck::Room, inset: Option<f32>, now: Duration) {
        let ui = self.ui();
        let small = inset.map_or(1.0, |width| width / room.width);
        let field = match inset {
            Some(width) => room.foot().1 - stage::FIELD_PANELS * self.inset_fit(room, width * ui.window().scale_factor()).scale as f32 / (ui.window().scale_factor() * small),
            None => self.field_top(room.width, room.height, room),
        };
        let graphics = kit.ready.graphics(self.i18n.code);
        let how = Watched { redrawn: self.redrawn_chips().map(|factor| factor * small), ..self.watched(kit, &graphics, field, now) };
        show_watched_on(&ui.global::<nettai_ui::OtherDeck>(), state, party, of, side, room, (0.0, 0.0), &how);
    }

    /// How a deck of a battle watched is shown in the window at `now`, its field from `field` down.
    fn watched<'a>(&self, kit: &'a crate::builds::Kit, graphics: &'a nettai_frontend::game::Graphics, field: f32, now: Duration) -> Watched<'a> {
        Watched { kit, graphics, lang: self.i18n.code, redrawn: self.redrawn_chips(), field, motion: self.ui().global::<nettai_ui::Theme>().get_motion(), now }
    }

    /// How the small picture `width` display pixels wide fits with the deck in `room` round it.
    fn inset_fit(&self, room: nettai_frontend::deck::Room, width: f32) -> stage::Fit {
        let small = width / room.width;
        stage::deck_fit(width, room.height * small, room.foot().1 * small, room.head() * small, 0, self.scale.os, self.sharp, self.settings.enhancements())
    }

    /// Tell the window the deck of a battle watched, in `room`, at `now`. `state` and `party`: what was kept of it.
    #[allow(clippy::too_many_arguments)]
    pub fn show_watched(&mut self, state: &mut deck::DeckState, party: &mut party::PartyState, of: &mut dyn nettai_frontend::deck::Decked, side: u8, kit: &crate::builds::Kit, room: nettai_frontend::deck::Room, now: Duration) {
        let ui = self.ui();
        let (view, shell) = (ui.global::<nettai_ui::DeckView>(), ui.global::<nettai_ui::Shell>());
        let graphics = kit.ready.graphics(self.i18n.code);
        let how = self.watched(kit, &graphics, self.field_top(room.width, room.height, room), now);
        if let Some(hud) = show_watched_on(&view, state, party, of, side, room, (view.get_x(), view.get_y()), &how) {
            shell.set_party(hud);
        }
    }

    /// The deck of a battle watched is put away.
    pub fn hide_watched(&mut self, state: &mut deck::DeckState) {
        let ui = self.ui();
        let view = ui.global::<nettai_ui::DeckView>();
        if view.get_shown() {
            state.hide(&view, &mut Default::default());
            ui.global::<nettai_ui::Shell>().set_party(Default::default());
        }
    }

    /// Where the field starts in a deck's `room` of `width` by `height` units, from its top.
    fn field_top(&self, width: f32, height: f32, room: nettai_frontend::deck::Room) -> f32 {
        let factor = self.scale.os * self.scale.unit;
        let fit = self.deck_fit(width * factor, height * factor, 0.0, room);
        room.foot().1 - stage::FIELD_PANELS * fit.scale as f32 / factor
    }

    /// How the picture fits a space of `width` by `height` display pixels round which the deck is, in `room`, which
    /// starts `past` display pixels under the space's top (a phone's notch).
    fn deck_fit(&self, width: f32, height: f32, past: f32, room: nettai_frontend::deck::Room) -> stage::Fit {
        let factor = self.scale.os * self.scale.unit;
        let (top, foot) = room.foot();
        // (Upright the picture ends where the deck starts.)
        let height = if room.shape == nettai_frontend::deck::Shape::Upright { height.min(past + top * factor) } else { height };
        stage::deck_fit(width, height, past + foot * factor, past + room.head() * factor, self.settings.picture_size, self.scale.os, self.sharp, self.settings.enhancements())
    }

    /// The graphics enhancements a battle is drawn with now: the settings', but upright always in the flat view.
    pub fn enhancements(&self) -> nettai_frontend::game::Enhancements {
        let set = self.settings.enhancements();
        nettai_frontend::game::Enhancements { perspective: set.perspective && !self.scale.phone, ..set }
    }

    /// How the picture fits a room of `width` by `height` display pixels: `stage::fit`, held to the settings'
    /// picture size.
    pub fn fit(&self, width: f32, height: f32) -> stage::Fit {
        stage::fit(width, height, self.scale.os, self.sharp, self.settings.enhancements()).held(self.settings.picture_size)
    }

    /// Show `stage`'s picture in the room the screen's `Picture` has: presented if a tick ran or the room
    /// changed, or if another surface's picture was shown last.
    pub fn show(&mut self, stage: &mut Stage) {
        // (A frame the window doesn't draw shows nothing: the picture stays out of date for the next it does.)
        if !self.drawing {
            return;
        }
        let Some(fit) = self.room_fit(&mut stage.surface) else { return };
        let fit = self.round_deck(fit, stage.player.deck_room());
        let shown = stage.picture(fit);
        self.place_picture(fit, shown);
    }

    /// How the picture fits the screen's room with the deck in `room` round it; none: `fit`, as without one.
    fn round_deck(&self, fit: stage::Fit, room: Option<nettai_frontend::deck::Room>) -> stage::Fit {
        let Some(room) = room else { return fit };
        let ui = self.ui();
        let shell = ui.global::<nettai_ui::Shell>();
        let factor = ui.window().scale_factor();
        let past = ui.global::<nettai_ui::DeckView>().get_y() - shell.get_picture_room_y() - shell.get_safe_top();
        self.deck_fit(shell.get_picture_room_width() * factor, shell.get_picture_room_height() * factor, past * factor, room)
    }

    /// Show `stage`'s battle as scenery over the whole room its `Picture` has, the field in the `within` (logical pixels)
    /// in the room's middle (`stage::scene_fit`).
    pub fn show_scene(&mut self, stage: &mut Stage, within: f32) {
        if !self.drawing || self.room_fit(&mut stage.surface).is_none() {
            return;
        }
        let ui = self.ui();
        let shell = ui.global::<nettai_ui::Shell>();
        let factor = ui.window().scale_factor();
        let fit = stage::scene_fit(shell.get_picture_room_width() * factor, shell.get_picture_room_height() * factor, within * factor, self.scale.os, self.sharp, self.settings.enhancements());
        let shown = stage.picture(fit);
        self.place_picture(fit, shown);
    }

    /// Show a picture of a screen's own in the room its `Picture` has (a replay's viewer): `present` draws it
    /// into the buffer it is given, a frame as large as it is given (the original's 240 by 160 but where
    /// `large`, a battle's picture: with the window filled as large as the room), when `surface` is out of date (the
    /// screen sets `surface.stale` as its picture changes) or the room changed.
    /// `deck`: the room of the deck round it, where it has one.
    pub fn show_surface(&mut self, surface: &mut Surface, large: bool, deck: Option<nettai_frontend::deck::Room>, present: impl FnOnce(nettai_render::compose::Size, &mut [u32], usize, usize)) {
        if !self.drawing {
            return;
        }
        let Some(fit) = self.room_fit(surface) else { return };
        let fit = if large { self.round_deck(fit, deck) } else { fit.original() };
        let shown = surface.picture(fit, present);
        self.place_picture(fit, shown);
    }

    /// A second, small picture over the window's one (the replay viewer's other console): `multiple` times the
    /// frame in the display's pixels, presented at the window's density as the picture is (`stage::fit`), as an
    /// image of its own, when `surface` is out of date or its size changed; with a deck in `room` round it, the picture
    /// there. Its image when there is a new one to show, and how it is; none in a frame the window doesn't draw.
    pub fn show_inset(&mut self, surface: &mut Surface, multiple: u32, room: Option<nettai_frontend::deck::Room>, present: impl FnOnce(nettai_render::compose::Size, &mut [u32], usize, usize)) -> Option<Inset> {
        if !self.drawing {
            return None;
        }
        let factor = self.ui().window().scale_factor();
        let (width, height) = ((nettai_render::compose::WIDTH as u32 * multiple) as f32, (nettai_render::compose::HEIGHT as u32 * multiple) as f32);
        let fit = match room {
            Some(room) => self.inset_fit(room, width),
            None => stage::fit(width, height, self.scale.os, self.sharp, self.settings.enhancements()).original(),
        };
        let image = surface.picture(fit, present);
        let (w, h) = ((fit.columns * fit.scale) as f32, (fit.rows * fit.scale) as f32);
        // (In its middle, on the display's pixels.)
        let at = |room: f32, size: f32| ((room - size) / 2.0).round() / factor;
        let picture = crate::nav::Rect { x: at(width, w), y: at(height, h), w: w / factor, h: h / factor };
        Some(Inset { image, width: width / factor, height: height / factor, picture })
    }

    /// Play samples of a screen's own this frame (a replay's viewer's: 32768 Hz, stereo), which ran `ticks` of
    /// what made them. They are mixed with the menus' sounds, as a battle's are.
    pub fn play_samples(&mut self, samples: &mut Vec<[f32; 2]>, ticks: u32) {
        self.own_samples.append(samples);
        self.own_ticks = Some(self.own_ticks.unwrap_or(0) + ticks);
    }

    /// How the picture fits the room the screen's `Picture` has, if there is one; `surface` is shown this frame
    /// (`stage::Showing`), and is to be presented anew if the window's picture is another's. None
    /// while a screen leaves: the room is still the leaving one's, and its `Picture` keeps what it showed.
    fn room_fit(&mut self, surface: &mut Surface) -> Option<stage::Fit> {
        let ui = self.ui();
        let shell = ui.global::<nettai_ui::Shell>();
        let factor = ui.window().scale_factor();
        let (width, height) = (shell.get_picture_room_width() * factor, shell.get_picture_room_height() * factor);
        if width < 1.0 || height < 1.0 || self.leaving() {
            return None;
        }
        self.showing.show(surface);
        Some(self.fit(width, height))
    }

    /// The picture's image (a new one), its size and its place in its room.
    fn place_picture(&mut self, fit: stage::Fit, shown: Option<slint::Image>) {
        let ui = self.ui();
        let shell = ui.global::<nettai_ui::Shell>();
        let factor = ui.window().scale_factor();
        let (width, height) = (shell.get_picture_room_width() * factor, shell.get_picture_room_height() * factor);
        if let Some(image) = shown {
            shell.set_picture(image);
        }
        let size = (fit.columns as f32 * fit.scale as f32, fit.rows as f32 * fit.scale as f32);
        shell.set_picture_width(size.0 / factor);
        shell.set_picture_height(size.1 / factor);
        shell.set_picture_rows(fit.rows as i32);
        // In the room's middle, on the display's pixels: each of the game's pixels is one square of them. (The room
        // is placed from the safe area's corner, which is on the display's pixels: a phone's insets are whole ones.)
        let room = (shell.get_picture_room_x() * factor, shell.get_picture_room_y() * factor);
        shell.set_picture_x(((room.0 + (width - size.0) / 2.0).round() - room.0) / factor);
        shell.set_picture_y(((room.1 + (height - size.1) / 2.0).round() - room.1) / factor);
    }

    /// A recorder of an offline set to a new file in the replays folder, this player on `side`, both players'
    /// names by side. None if the file can't be made (why is in the log). (An online match is recorded from
    /// its agreement: the library's `Recorder::of_agreement`.)
    #[allow(dead_code)]
    pub fn recorder(&self, content: &std::sync::Arc<nettai_battle::Content>, m: &nettai_match::Match, seed: u32, game: &str, side: u8, names: [String; 2]) -> Option<Recorder> {
        use nettai_frontend::replay::Info;
        let dir = crate::paths::replays();
        let made = (|| -> Result<Recorder, String> {
            nettai_files::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let when = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
            let stamp = chrono::DateTime::from_timestamp(when as i64, 0).map(|t| t.with_timezone(&chrono::Local).format("%Y%m%d-%H%M%S").to_string()).unwrap_or_default();
            let path = dir.join(format!("{stamp}-{game}.{}", nettai_frontend::replay::EXTENSION));
            let file = nettai_files::File::create(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let info = Info { when, names, ..Info::of(nettai_frontend::replay::MatchKind::Offline, side) };
            let m = nettai_match::Match { seed: Some(seed), ..m.clone() };
            Recorder::new(Box::new(std::io::BufWriter::new(file)), content, &m, &info)
        })();
        made.map_err(|why| crate::errors::log("making a replay's file", &why)).ok()
    }
}

#[cfg(test)]
mod tests {
    use nettai_battle::input::Keys;
    use super::*;
    use nettai_frontend::driver::LivePlayer;
    use nettai_frontend::game::Enhancements;
    use nettai_frontend::player::Player;
    use nettai_frontend::testing::{graphics, short_set};

    /// A battle whose set was played to its end starts over (practice has no end): it has the keys again,
    /// from the set's first tick, and plays on; its owner will hear of its next end.
    #[test]
    fn a_set_that_ended_starts_over() {
        let content = nettai_match::testing::exe6_content();
        // (A set a shot decides: the dummy has 1 HP.)
        let m = short_set::of(&content, "exe6", 7);
        let driver = LivePlayer::new(Set::of(&content, &m, 7));
        let player = Player::with(graphics(&content, 0x7FFF).renderer(Enhancements::NONE, None), None, None, Box::new(driver));
        let mut b = Battle { stage: Stage::new(player), made: Instant::now(), owner: ScreenId::Practice, kind: BattleKind::Practice, game: "exe6".into(), music: BattleMusic::Picked, viewer: 0, menu: false, covered: false, over: false, kept: false, hold: Default::default(), link: Default::default(), party: Default::default(), deck: Default::default() };
        let play_out = |b: &mut Battle| {
            while {
                let input = short_set::shooter(b.stage.player.battle(), 0, b.stage.player.ticks() as u32);
                if let Some(choice) = input.choice {
                    b.stage.player.choose(choice);
                }
                b.stage.player.tick(input.held)
            } {
                assert!(b.stage.player.ticks() < 30_000, "the set doesn't end");
            }
            assert!(b.stage.player.finished());
            b.stage.player.ticks()
        };
        let ticks = play_out(&mut b);
        // (As the shell leaves it once its owner has heard.)
        b.over = true;
        assert!(!b.playing());
        assert!(b.restart());
        assert!(b.playing() && !b.stage.player.finished());
        assert_eq!((b.stage.player.ticks(), b.stage.player.stopped()), (0, None));
        // The same set again, to the same end.
        assert_eq!(play_out(&mut b), ticks);
    }

    /// A frame of the shell's, as `Shell::run_battle` runs one, a tick in it: the player's `keys` (none under
    /// the menu). Whether the menu is to open (the player's START in the fight, asked of the host).
    fn frame(b: &mut Battle, keys: Keys) -> bool {
        b.hold.before(b.menu, &mut b.stage.player);
        let buttons = if b.playing() { keys } else { Keys::empty() };
        b.stage.player.tick(buttons);
        b.stage.player.take_pause_requests()[b.viewer as usize] && b.playing()
    }

    /// [`frame`] with a whole input: its custom screen choice made first, as a pointer makes it.
    fn frame_input(b: &mut Battle, input: nettai_battle::PlayerTick) -> bool {
        if let Some(choice) = input.choice.filter(|_| b.playing()) {
            b.stage.player.choose(choice);
        }
        frame(b, input.held)
    }

    /// Whether the fight runs, START there the menu's.
    fn fighting(b: &Battle) -> bool {
        use nettai_battle::battle::{fight, mode};
        let battle = b.stage.player.battle();
        battle.round.mode == mode::FIGHTING && battle.fight.state == fight::FIGHTING && !battle.is_battle_over() && !battle.is_dimmed()
    }

    /// The clock its stage's scenery is drawn on.
    fn scenery(b: &Battle) -> nettai_render::stage::StageClock {
        b.stage.player.stage_clock()
    }

    /// The menu open over `b` for `frames` frames, the player's `keys` going to the menu: the battle stands
    /// where it is (its ticks and its digest the same: no tick, no button and no cue reaches it, and the game's
    /// own pause never runs), its sound comes every frame, and its scenery moves on a frame each, the
    /// background drawn anew. The ticks it is held at.
    fn hold_for(b: &mut Battle, frames: u32, keys: Keys) -> u64 {
        b.menu = true;
        made(b);
        let (ticks, digest, clock) = (b.stage.player.ticks(), b.stage.player.battle().digest(), scenery(b));
        let running = (b.stage.player.battle().round.top == nettai_battle::battle::top::RUNNING) as u32;
        let (mut last, mut drawn_anew) = (b.stage.player.frame().pixels, 0);
        for n in 1..=frames {
            frame(b, keys);
            assert!((548..=549).contains(&made(b)), "frame {n}: the sound goes on");
            assert_eq!((b.stage.player.ticks(), b.stage.player.battle().digest()), (ticks, digest), "frame {n}: held");
            let moved = nettai_render::stage::StageClock { background: n, field: n * running };
            assert_eq!(scenery(b), clock.ahead(moved), "frame {n}: the scenery a frame on");
            if n <= 60 {
                let now = b.stage.player.frame().pixels;
                drawn_anew += (now != last) as u32;
                last = now;
            }
        }
        assert!(b.stage.player.battle().paused_by().is_none(), "the game's own pause never runs");
        assert!(drawn_anew >= frames.min(60) / 3, "the background drawn anew ({drawn_anew} of {} frames, mode {:#x})", frames.min(60), b.stage.player.battle().round.mode);
        ticks
    }

    /// RESUME after [`hold_for`]: the battle goes on from the tick it was held at, and its background a frame
    /// on from where the hold left it, no jump back.
    fn resume(b: &mut Battle) {
        b.menu = false;
        let (ticks, clock) = (b.stage.player.ticks(), scenery(b));
        frame(b, Keys::empty());
        assert_eq!(b.stage.player.ticks(), ticks + 1, "on from the tick it was held at");
        assert_eq!(scenery(b).background, clock.background + 1, "the background on from where the hold left it");
    }

    /// The practice menu holds its battle wherever it opens. On the custom screen: no tick steps it, nothing
    /// is chosen (neither side's), its sound goes on and its scenery moves. Mid-fight the same: the player's
    /// own START (the host's, the game's own pause never running) asks for the menu, and under it nothing of the
    /// fight moves while the sound and the scenery go on; RESUME goes on where it was. Starting over leaves
    /// nothing held.
    #[test]
    fn a_battle_held_under_the_menu_on_the_custom_screen_and_mid_fight() {
        let content = nettai_match::testing::exe6_content();
        let m = nettai_match::pick::live(&content, "exe6", 11, None).unwrap();
        let opponent = nettai_frontend::driver::Opponent { in_fight: nettai_frontend::driver::InFight::AttacksAtRandom, ..Default::default() };
        use nettai_battle::battle::mode;
        let mut b = practice(&content, &m, 11, opponent);
        // Onto the custom screen, a chip picked; the menu opened there: held, both screens' cursors and choices
        // as they were (the dummy's presses held too).
        let choosing = |b: &Battle| {
            let battle = b.stage.player.battle();
            battle.round.mode == mode::CUSTOM && battle.custom.sides.iter().all(|s| s.screen.as_ref().is_some_and(|s| s.phase == nettai_battle::custom::Phase::Choosing))
        };
        while !choosing(&b) {
            assert!(!frame(&mut b, Keys::empty()) && b.stage.player.ticks() < 3000);
        }
        // (A chip picked, as the player's screen takes it, and the menu opened on the frame it shows: the dummy
        // chooses its own chip and OK a choice every other tick, so it is still choosing then.)
        let picked = |b: &Battle| b.stage.player.battle().custom.sides[0].screen.as_ref().is_some_and(|s| s.selected > 0);
        frame(&mut b, Keys::A);
        while !picked(&b) {
            assert!(!frame(&mut b, Keys::empty()) && b.stage.player.ticks() < 3000);
        }
        let chosen = |b: &Battle| {
            let (battle, layers) = (b.stage.player.battle(), b.stage.player.layers());
            [0, 1].map(|side| {
                let cursor = layers[side].map(|l| l.cursor);
                battle.custom.sides[side].screen.as_ref().map(|s| (cursor, s.selected, s.slots.iter().map(|slot| slot.state).collect::<Vec<_>>()))
            })
        };
        let before = chosen(&b);
        // (The player's buttons are the menu's.)
        hold_for(&mut b, 240, Keys::A | Keys::START);
        assert!(choosing(&b), "held on the custom screen");
        assert_eq!(chosen(&b), before, "nothing chosen, neither side");
        resume(&mut b);
        assert!(!b.stage.player.held());
        while !fighting(&b) {
            let input = nettai_frontend::driver::bot_tick(b.stage.player.battle(), 0, b.stage.player.ticks() as u32);
            assert!(!frame_input(&mut b, input) && b.stage.player.ticks() < 3000);
        }
        for _ in 0..90 {
            let keys = if b.stage.player.ticks() % 2 == 0 { Keys::B } else { Keys::empty() };
            frame(&mut b, keys);
        }
        // (A dimming chip the dummy used is let run out: START is asked for in the fight itself.)
        while !fighting(&b) {
            assert!(!frame(&mut b, Keys::empty()) && b.stage.player.ticks() < 3000);
        }
        // The player's own START asks for the menu: the host's, nothing of the game's paused.
        let fight = |b: &Battle| {
            let battle = b.stage.player.battle();
            // (The two navis as they stand, to the field.)
            let navis = [0, 1].map(|side| {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                battle.player_actor(side).map(|a| battle.actors.get(a).hash(&mut h));
                h.finish()
            });
            (battle.sides.map(|s| s.gauge), battle.round.battle_time, navis)
        };
        let asked = (0..3).map(|_| frame(&mut b, Keys::START)).any(|asked| asked);
        assert!(asked && b.stage.player.battle().paused_by().is_none() && fighting(&b));
        let held = fight(&b);
        hold_for(&mut b, 300, Keys::A);
        assert_eq!(fight(&b), held, "nothing of the fight moved");
        // RESUME: the fight goes on from where it was.
        resume(&mut b);
        for _ in 0..60 {
            frame(&mut b, Keys::empty());
        }
        assert_ne!(fight(&b), held, "the fight runs again");
        // Starting over from the menu: from its start, nothing held.
        b.menu = true;
        frame(&mut b, Keys::empty());
        assert!(b.stage.player.held());
        b.menu = false;
        assert!(b.restart());
        assert_eq!((b.stage.player.held(), b.stage.player.ticks()), (false, 0));
        assert!(!frame(&mut b, Keys::empty()) && b.stage.player.ticks() == 1);
    }

    /// A practice set put in place of the one playing (Practice's Arena or Background row changed:
    /// `LivePlayer::play_set`) starts over on its place under the open menu, as RESTART starts a set: the
    /// battle steps through the round's opening with no buttons, its sound going on, and waits on the custom
    /// screen; every round of it is on that place.
    #[test]
    fn under_the_menu_a_set_starts_over_on_another_place() {
        use nettai_battle::battle::mode;
        let content = nettai_match::testing::exe6_content();
        let mut m = short_set::of(&content, "exe6", 7);
        let mut b = practice(&content, &m, 7, Default::default());
        for _ in 0..400 {
            frame(&mut b, Keys::empty());
        }
        b.menu = true;
        frame(&mut b, Keys::empty());
        let stage = *nettai_match::link_battle_stages(&content, "exe6").last().unwrap();
        let background = nettai_match::ids::backgrounds(&content, "exe6").last().unwrap().to_string();
        let place = nettai_match::RoundSettings { stage: Some(stage), background: Some(background.clone()) };
        m.rounds.iter_mut().for_each(|r| *r = place.clone());
        let first = m.round(&content, 7);
        let folders = [0, 1].map(|side| m.sides[side].folder(&content).saved().unwrap());
        assert_ne!(b.stage.player.battle().setup.settings.stage, stage, "(another place before)");
        b.stage.player.live_mut().unwrap().play_set(Set::new(content.clone(), first, folders));
        assert!(b.restart());
        let background = nettai_match::ids::background(&content, "exe6", &background).unwrap();
        let setup = &b.stage.player.battle().setup;
        assert_eq!((setup.settings.stage, setup.settings.background, b.stage.player.ticks()), (stage, background, 0));
        assert!(setup.later_stages.iter().all(|s| (s.stage, s.background) == (stage, background)), "every round there");
        made(&mut b);
        let mut frames = 0;
        while b.stage.player.battle().round.mode != mode::CUSTOM {
            frame(&mut b, Keys::A);
            assert!((548..=549).contains(&made(&mut b)), "frame {frames}: the sound goes on");
            frames += 1;
            assert!(frames < 1000, "the custom screen never came");
        }
        held_from_its_custom_screen(&mut b);
    }

    /// Under the menu, a practice battle in its round's opening steps on to its custom screen, and is held as
    /// the screen begins: for ten seconds of frames no tick steps it (its ticks and its digest the same), while
    /// its sound comes every frame and its scenery moves. Then the menu closes, and it goes on from the tick it
    /// was held at: the screen comes in. The ticks it was held at, and the battle as it was held.
    fn held_from_its_custom_screen(b: &mut Battle) -> (u64, nettai_battle::battle::Battle) {
        use nettai_battle::battle::mode;
        let up = |b: &Battle| b.stage.player.battle().round.mode == mode::CUSTOM;
        let mut frames = 0;
        while !up(b) {
            frame(b, Keys::A);
            frames += 1;
            assert!(frames < 1000, "the custom screen never came");
        }
        // (The frame it began on, and the next, which finds it begun.)
        frame(b, Keys::empty());
        let screen = |b: &Battle| b.stage.player.battle().custom.sides[0].screen.as_ref().map(|s| s.phase.chooses());
        assert_ne!(screen(b), Some(true), "held before the screen is in");
        let was = b.stage.player.battle().clone();
        // (The player's buttons are the menu's.)
        let ticks = hold_for(b, 600, Keys::A | Keys::START);
        assert!(up(b), "on the custom screen");
        // RESUME: on from there, the screen coming in.
        resume(b);
        for _ in 0..30 {
            frame(b, Keys::empty());
        }
        assert_eq!(screen(b), Some(true), "the screen in");
        (ticks, was)
    }

    /// A practice set of `m`'s whose first round `edit` changes (a NaviCust bug given), with sound.
    fn practice_edited(content: &std::sync::Arc<nettai_battle::Content>, m: &nettai_match::Match, seed: u32, edit: impl FnOnce(&mut nettai_battle::setup::RoundSetup)) -> Battle {
        let mut first = m.round(content, seed);
        edit(&mut first);
        let folders = [0, 1].map(|side| m.sides[side].folder(content).saved().unwrap());
        let driver = LivePlayer::against(Set::new(content.clone(), first, folders), Default::default(), seed as u64);
        battle_of(content, driver)
    }

    /// The player's navi deleted, its plate stays as it was: there is no navi to ask for its emotion.
    #[test]
    fn a_deleted_navis_plate_stays_as_it_was() {
        use nettai_frontend::driver::{InFight, OnCustomScreen, Opponent};
        for content in [nettai_match::testing::exe4_content(), nettai_match::testing::exe5_content(), nettai_match::testing::exe6_content()] {
            let m = nettai_match::pick::live(&content, content.game(), 11, None).unwrap();
            let mut first = m.round(&content, 11);
            first.navi_stats[0].hp = 1;
            let folders = [0, 1].map(|side| m.sides[side].folder(&content).saved().unwrap());
            let opponent = Opponent { in_fight: InFight::AttacksAtRandom, on_custom_screen: OnCustomScreen::PicksFirst };
            let mut b = battle_of(&content, LivePlayer::against(Set::new(content.clone(), first, folders), opponent, 11));
            let mut plates = [deck::Plated::default(), deck::Plated::default()];
            while b.stage.player.battle().player(0).is_none() {
                frame(&mut b, Keys::empty());
            }
            let mut gone = 0;
            for tick in 0..20_000 {
                let battle = b.stage.player.battle();
                let now = [0, 1].map(|side| deck::plated(battle, side, 0, &plates[side as usize]));
                if battle.player(0).is_none() {
                    assert_eq!(now[0], plates[0], "{}", content.game());
                    gone += 1;
                }
                plates = now;
                if gone > 60 {
                    break;
                }
                // (The hand sent, and in the fight only stood in.)
                let choosing = battle.round.mode == nettai_battle::battle::mode::CUSTOM;
                let key = if tick % 16 < 2 { Keys::START } else if tick % 16 == 8 { Keys::A } else { Keys::empty() };
                frame(&mut b, if choosing { key } else { Keys::empty() });
            }
            assert!(gone > 0, "{}: the navi wasn't deleted: turn {}, {} HP", content.game(), b.stage.player.battle().round.turn, b.stage.player.battle().stats[0].hp);
        }
    }

    /// A practice battle of what `driver` plays, as the shell has one, with sound, drawn on a background that
    /// scrolls (`testing::scrolling_background`).
    fn battle_of(content: &std::sync::Arc<nettai_battle::Content>, driver: LivePlayer) -> Battle {
        let mut graphics = graphics(content, 0x7FFF);
        nettai_frontend::testing::scrolling_background(&mut graphics);
        let audio = nettai_frontend::testing::audio(content);
        let player = Player::with(graphics.renderer(Enhancements::NONE, None), None, Some(audio), Box::new(driver));
        Battle { stage: Stage::new(player), made: Instant::now(), owner: ScreenId::Practice, kind: BattleKind::Practice, game: content.game().into(), music: BattleMusic::Picked, viewer: 0, menu: false, covered: false, over: false, kept: false, hold: Default::default(), link: Default::default(), party: Default::default(), deck: Default::default() }
    }

    /// A practice session of Practice's own, as the editor's PRACTICE starts one: the menu open before the battle's
    /// first tick (`BattleEvent::Started`). The battle steps through its round's opening (at its first tick the
    /// field isn't drawn yet and no music plays) and is held from its custom screen: no tick steps it while the
    /// menu is open, so the custom screen's HP drain (the user: "pause at start doesn't seem to stop custom hp
    /// drain") takes nothing; RESUME goes on from there, and the drain drains again. The same after EDIT's
    /// return (a session started again, the menu open as it starts) and a Dummy's build changed under the menu
    /// (the set started over: `under_the_menu_a_set_starts_over_on_another_place` for an arena).
    #[test]
    fn a_practice_opened_with_its_menu_is_held_from_its_custom_screen() {
        let content = nettai_match::testing::exe6_content();
        let m = nettai_match::pick::live(&content, "exe6", 11, None).unwrap();
        // (The custom screen's HP bug at its quickest: a point every 2 ticks.)
        let mut b = practice_edited(&content, &m, 11, |first| first.navi_stats[0].bugs.custom_drain = 7);
        let hp = |b: &Battle| {
            let battle = b.stage.player.battle();
            battle.player(0).map(|r| battle.objects.get(r).hp)
        };
        b.menu = true;
        assert_eq!(b.stage.player.ticks(), 0);
        let (ticks, was) = held_from_its_custom_screen(&mut b);
        let full = was.player(0).map(|r| (was.objects.get(r).hp, was.objects.get(r).max_hp));
        assert!(ticks > 0 && full.is_some_and(|(hp, max)| hp == max), "(it stepped through the opening, and nothing drained there: {full:?})");
        assert!(hp(&b) < full.map(|(hp, _)| hp), "the drain drains once the menu closes: {:?} of {full:?}", hp(&b));
        // Started over under the menu (a Dummy's build changed): the same again.
        b.menu = true;
        frame(&mut b, Keys::empty());
        assert!(b.restart());
        assert_eq!(held_from_its_custom_screen(&mut b).0, ticks, "the same opening, held at the same tick");
    }

    /// Mid-fight, START opens the menu and the NaviCust's HP bug takes nothing under it, in EXE6 and in EXE4
    /// alike (EXE4's own pause drains it: the game's pause no longer holds a practice battle).
    #[test]
    fn under_the_menu_mid_fight_the_hp_bug_waits() {
        use nettai_frontend::driver::bot_tick;
        for content in [nettai_match::testing::exe6_content(), nettai_match::testing::exe4_content()] {
            let game = content.game().to_string();
            let m = nettai_match::pick::live(&content, &game, 11, None).unwrap();
            let mut b = practice_edited(&content, &m, 11, |first| first.navi_stats[0].bugs.hp_drain = 7);
            let hp = |b: &Battle| {
                let battle = b.stage.player.battle();
                battle.player(0).map(|r| battle.objects.get(r).hp)
            };
            while !fighting(&b) {
                let input = bot_tick(b.stage.player.battle(), 0, b.stage.player.ticks() as u32);
                frame_input(&mut b, input);
                assert!(b.stage.player.ticks() < 3000, "{game}");
            }
            let fought = hp(&b);
            for _ in 0..60 {
                frame(&mut b, Keys::empty());
            }
            assert!(hp(&b) < fought, "{game}: (it drains in the fight)");
            // The player's own START: the menu.
            let asked = (0..3).map(|_| frame(&mut b, Keys::START)).any(|asked| asked);
            assert!(asked, "{game}: START asks for the menu");
            let held = hp(&b);
            hold_for(&mut b, 600, Keys::A);
            assert_eq!(hp(&b), held, "{game}: nothing drained under the menu");
            resume(&mut b);
            for _ in 0..120 {
                frame(&mut b, Keys::empty());
            }
            assert!(hp(&b) < held, "{game}: and drains again after");
        }
    }

    /// A practice set put on another background (Practice's Background row changed: `Player::set_backgrounds`)
    /// goes on where it is: no start over, the arena the same, the battle drawn on the new background; and
    /// since no tick reads a round's background, it steps as the battle without the change does, its digest
    /// the same but for the background its setup says (and the rounds after on it too). The same with another
    /// game's background (the background pool's).
    #[test]
    fn on_another_background_the_battle_goes_on() {
        let content = nettai_match::testing::exe6_content();
        // (The last of the game's, and one of another game's.)
        let own = nettai_match::ids::backgrounds(&content, "exe6").last().unwrap().to_string();
        for background in [own, "exe4:acdc_area".to_string()] {
            on_another_background(&content, &background);
        }
    }

    fn on_another_background(content: &std::sync::Arc<nettai_battle::Content>, background: &str) {
        let content = content.clone();
        let m = nettai_match::pick::live(&content, "exe6", 11, None).unwrap();
        let opponent = nettai_frontend::driver::Opponent { in_fight: nettai_frontend::driver::InFight::AttacksAtRandom, ..Default::default() };
        let (mut a, mut b) = (practice(&content, &m, 11, opponent), practice(&content, &m, 11, opponent));
        let keys = |tick: u64| if tick % 37 < 3 { Keys::A } else if tick % 11 == 0 { Keys::B } else { Keys::empty() };
        let step = |x: &mut Battle| {
            let t = x.stage.player.ticks();
            x.stage.player.tick(keys(t));
        };
        for _ in 0..900 {
            step(&mut a);
            step(&mut b);
        }
        let (was, ticks) = (b.stage.player.battle().setup.clone(), b.stage.player.ticks());
        // The set on another background, named by every round.
        let mut other = m.clone();
        other.rounds.iter_mut().for_each(|r| r.background = Some(background.to_string()));
        let first = other.round(&content, 11);
        let folders = [0, 1].map(|side| other.sides[side].folder(&content).saved().unwrap());
        assert!(b.stage.player.set_backgrounds(Set::new(content.clone(), first, folders)));
        let id = nettai_match::ids::background(&content, "exe6", background).unwrap();
        let now = &b.stage.player.battle().setup;
        assert_ne!(was.settings.background, id, "(another background before)");
        assert_eq!((now.settings.stage, now.settings.background, b.stage.player.ticks()), (was.settings.stage, id, ticks), "no start over, the arena the same");
        assert!(now.later_stages.iter().zip(&was.later_stages).all(|(n, w)| n.stage == w.stage && n.background == id), "the rounds after on it");
        for _ in 0..1200 {
            step(&mut a);
            step(&mut b);
        }
        let mut seen = b.stage.player.battle().clone();
        assert_ne!(seen.digest(), a.stage.player.battle().digest(), "(the setup says the new background)");
        seen.setup.settings.background = a.stage.player.battle().setup.settings.background;
        seen.setup.later_stages.clone_from(&a.stage.player.battle().setup.later_stages);
        assert_eq!(seen.digest(), a.stage.player.battle().digest(), "stepped as the battle without the change");
    }

    /// A practice battle of `m`'s (its START the host's, as Practice's set has it), with sound, the dummy as
    /// given.
    fn practice(content: &std::sync::Arc<nettai_battle::Content>, m: &nettai_match::Match, seed: u32, opponent: nettai_frontend::driver::Opponent) -> Battle {
        let first = m.round(content, seed);
        let folders = [0, 1].map(|side| m.sides[side].folder(content).saved().unwrap());
        battle_of(content, LivePlayer::against(Set::new(content.clone(), first, folders), opponent, seed as u64))
    }

    /// The dummy that fights, plugged in as Practice plugs it (its Action Fights at Hard, its custom screen the AI's),
    /// on the weights `NETTAI_AI_WEIGHTS` names: against a player who only gets through their custom screen, it takes
    /// HP away. Not run unless asked (`--ignored`): no trained weights are committed in the repository.
    #[test]
    #[ignore]
    fn the_dummy_that_fights_takes_hp_away() {
        use nettai_battle::battle::mode;
        use nettai_frontend::driver::{InFight, OnCustomScreen, Opponent, bot_tick};
        let content = nettai_match::testing::exe6_content();
        let m = nettai_match::pick::live(&content, "exe6", 11, None).unwrap();
        let opponent = Opponent { in_fight: InFight::Ai, on_custom_screen: OnCustomScreen::Ai };
        let mut b = practice(&content, &m, 11, opponent);
        let live = b.stage.player.live_mut().expect("live play");
        let plugged = crate::screens::practice::ai::plug(live, opponent, 2, false, 1, false, 11, None, || {
            let path = std::env::var("NETTAI_AI_WEIGHTS").expect("NETTAI_AI_WEIGHTS: the weights to check");
            let net = nettai_ai::net::Network::from_safetensors(&std::fs::read(path).unwrap()).map(std::sync::Arc::new);
            nettai_ai::ai::PendingWeights::arrived(net)
        })
        .expect("plugged in");
        assert_eq!(plugged.level, 2);
        let hp = |b: &Battle| {
            let battle = b.stage.player.battle();
            battle.player(0).map(|r| (battle.objects.get(r).hp, battle.objects.get(r).max_hp))
        };
        for _ in 0..3600 {
            let battle = b.stage.player.battle();
            let input = if battle.round.mode == mode::CUSTOM { bot_tick(battle, 0, b.stage.player.ticks() as u32) } else { Default::default() };
            frame_input(&mut b, input);
            if hp(&b).is_some_and(|(hp, max)| hp < max) {
                return;
            }
        }
        panic!("in 60 seconds the dummy took no HP away: {:?}", hp(&b));
    }

    /// The samples a frame made.
    fn made(b: &mut Battle) -> usize {
        let mut samples = Vec::new();
        b.stage.player.take_samples(&mut samples);
        samples.len()
    }

    /// The menu opened in a dimming: the battle is held where it stands as anywhere, nothing of it changing
    /// while its sound comes every frame and its scenery moves, and goes on from there as the menu closes; the
    /// same at a round's end, after which the next round's custom screen comes.
    #[test]
    fn held_in_a_dimming_and_at_a_rounds_end() {
        use nettai_battle::battle::{fight, mode};
        use nettai_frontend::driver::{InFight, OnCustomScreen, Opponent, bot_tick};
        let content = nettai_match::testing::exe6_content();
        let opponent = Opponent { in_fight: InFight::AttacksAtRandom, on_custom_screen: OnCustomScreen::PicksFirst };
        // A dimming: play until one begins (the player shooting and using a chip now and then, the dummy at
        // random).
        let m = nettai_match::pick::live(&content, "exe6", 11, None).unwrap();
        let mut b = practice(&content, &m, 11, opponent);
        let pressed = |tick: u32| match tick % 41 {
            0 | 1 => Keys::A,
            n if n % 9 < 2 => Keys::B,
            _ => Keys::empty(),
        };
        let dimmed = |b: &Battle| {
            let battle = b.stage.player.battle();
            battle.round.mode == mode::FIGHTING && battle.fight.state == fight::FIGHTING && battle.is_dimmed()
        };
        while !dimmed(&b) {
            let battle = b.stage.player.battle();
            let tick = b.stage.player.ticks() as u32;
            let input = if battle.round.mode == mode::CUSTOM { bot_tick(battle, 0, tick) } else { nettai_battle::PlayerTick::buttons(pressed(tick)) };
            assert!(!frame_input(&mut b, input) && tick < 30_000, "no dimming came");
        }
        hold_for(&mut b, 300, Keys::A);
        assert!(dimmed(&b), "held in the dimming");
        resume(&mut b);
        let ticks = b.stage.player.ticks();
        let mut frames = 0;
        while dimmed(&b) {
            frame(&mut b, Keys::empty());
            frames += 1;
            assert!(frames < 1500, "the dimming never ended");
        }
        assert_eq!(b.stage.player.ticks(), ticks + frames, "on from where it was held");

        // A round's end: a set a shot decides, the menu opened as the round is decided.
        let m = nettai_frontend::testing::short_set::of(&content, "exe6", 7);
        let mut b = practice(&content, &m, 7, Opponent::default());
        let decided = |b: &Battle| {
            let battle = b.stage.player.battle();
            battle.round.mode == mode::FIGHTING && battle.is_battle_over()
        };
        while !decided(&b) {
            let input = nettai_frontend::testing::short_set::shooter(b.stage.player.battle(), 0, b.stage.player.ticks() as u32);
            assert!(!frame_input(&mut b, input) && b.stage.player.ticks() < 5000, "the round wasn't decided");
        }
        hold_for(&mut b, 300, Keys::START);
        resume(&mut b);
        let mut frames = 0;
        while b.stage.player.battle().round.mode != mode::CUSTOM {
            frame(&mut b, Keys::empty());
            frames += 1;
            let battle = b.stage.player.battle();
            assert!(frames < 2000, "the next round's custom screen never came: mode {:#x} fight {:#x} round {} top {:#x} ticks {} stopped {:?}", battle.round.mode, battle.fight.state, battle.round.round, battle.round.top, b.stage.player.ticks(), b.stage.player.stopped());
        }
        assert_eq!(b.stage.player.battle().round.round, 2, "the next round's");
    }
}
