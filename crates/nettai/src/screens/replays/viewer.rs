//! Watching a replay: the library's `Viewer` on screen, with its transport (docs/app.md §16).
//!
//! Each frame runs the ticks due at the speed set, presents the picture if one ran, and hands the sound on. So
//! that no seek stalls the window, the replay is indexed ahead on threads of their own from its first frame
//! ([`Indexing`]: a second viewer of it plays the battle through on one, each console's sound is made on one beside
//! it, and they send the states it keeps, which the viewer takes in each frame), and no seek goes past what is
//! indexed: one asked for further stops at its edge, which the bar shows (a fill from the start to it, under the
//! part played, as a video player shows what it has loaded). Playing is never past it: what plays is indexed as it
//! plays. A drag of the bar moves the picture in
//! steps of the states the viewer keeps (which cost no playing), stopping at the index's edge while it is there,
//! and lands where it is let go. The window's thread never indexes: where the threads don't start or end short of
//! the replay's end (each logged), the index stays where it got, and what plays is indexed as it plays.
//!
//! Both builds may be shown over it, where the match's setups were open: the narrow sheets a match shows its
//! players' builds in, the console shown's player's at the left; the sides of a match whose setups weren't open
//! aren't kept.
//!
//! Two things more may be on over the picture, each off at first and toggled by its row of the transport's ⋯
//! menu ([`MenuItem`], which has the sides, the playback speed and the export too) or a key
//! ([`Overlays`]): the input display, both players' buttons as the tick shown holds them (Practice's display,
//! the console shown's player's row over the other's); and the other console's picture, small in the picture's
//! corner, presented from the same tick as the one shown (the library's `Viewer::present_view`: the replay is
//! played once) as an image of its own (`Shell::show_inset`). Each follows the replay wherever it goes,
//! playing, paused, stepped or sought, since each is drawn from the tick the picture is.
//!
//! Its sound is at the levels Settings has (the shell's `battle_levels`: Music is the replay's music too). And
//! it stands still while the window isn't drawn (minimized, hidden, covered: the frames the shell's timer runs
//! then): nothing of a replay has to go on unseen, and the player finds it where they left it.
//!
//! While the pointer is over the bar, a preview of the battle at the time under it shows above it
//! ([`Thumbnails`]: a silent viewer of the same replay on a thread of its own, started at the first hover).

use nettai_ui::Control;
use crate::control::Part;
use super::export::game_for_thread;
use super::indexing::{Indexing, Taken};
use super::thumbnails::{Bucket, Thumbnails, WithDeck};
use super::{clock, name, played};
use crate::builds::posters::Posters;
use crate::battle::deck::DeckState;
use crate::battle::party::PartyState;
use crate::battle::pictured::Style;
use crate::nav::Key;
use crate::shell::Shell;
use crate::sound::Cue;
use crate::stage::Surface;
use nettai_match::Side;
use nettai_frontend::deck::{Room, Seat, Shape};
use nettai_frontend::player::{FRAME_RATE, TICK_SECONDS, tick_at, time_of};
use nettai_frontend::viewer::{KEYFRAME_EVERY, ROUND_START_GRACE, Speed, Viewer};
use nettai_ui::{OtherDeck, PickMark, ReplaysView};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::path::{Path, PathBuf};
use std::time::Duration;
use web_time::Instant;

/// How long the window goes without drawing before the time isn't the replay's (`Watching::frame`): the most
/// time one frame catches up (the player's own cap).
const STILL_AFTER: Duration = Duration::from_millis(250);

/// Both builds' scope: each sheet is a control of it (`BuildsSheet`).
const BUILDS: Part = Part::Builds;

/// The samples a tick's sound is, at the device's rate: 4389/8.
const TICK_SAMPLES: f64 = 548.625;

/// What is on over the picture, besides the builds: the input display, and the other console's picture in the
/// corner. Off at first; the screen keeps them from one replay to the next while the app runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Overlays {
    pub inputs: bool,
    pub inset: bool,
}

/// What the transport's ⋯ menu holds, in its order (docs/design/app-ui.md §2.95, §2.96, §2.97): the side shown (the
/// console's, P1 or P2 at the row's right; it opens the two sides' own menu, [`Watching::side_menu`]), what may be over the picture (each checked while it is on), the playback speed (the
/// speed set at the row's right; it opens the speeds' own menu, [`Watching::speed_menu`]), and the export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuItem {
    Side,
    Builds,
    Inputs,
    Inset,
    Speed,
    Export,
}

pub const MENU: [MenuItem; 6] = [MenuItem::Side, MenuItem::Builds, MenuItem::Inputs, MenuItem::Inset, MenuItem::Speed, MenuItem::Export];

/// The speeds as the menus and the badge say them.
const SPEED_WORDS: [&str; 4] = ["½×", "1×", "2×", "4×"];

/// The other console's picture is a whole multiple of the frame about this part of the shown one's width (a
/// third), at least the frame itself, in the display's pixels.
const INSET_PART: f32 = 3.0;

/// The room of the deck in the other console's picture, in its own units: the frame's shape.
const INSET_ROOM: Room = Room { shape: Shape::Wide, width: 1200.0, height: 800.0, touch: false, seat: Seat::Alone };

/// How far the other console's picture is in from the shown one's bottom right corner, in the game's pixels.
const INSET_MARGIN: f32 = 4.0;

/// What the view was last told, so that it is told only what changed.
#[derive(Default, PartialEq)]
struct Told {
    position: f32,
    indexed: f32,
    second: u64,
    round: u32,
    playing: bool,
}

/// What the viewer costs (`NETTAI_PLAY_STATS`): said every two seconds.
#[derive(Default)]
struct Stats {
    since: Option<Instant>,
    /// The time between each two frames.
    gaps: Vec<Duration>,
    ticks: u32,
    ticking: (Duration, u32, Duration),
    pictures: (Duration, u32, Duration),
    /// The viewer's own sound over a stretch of the replay (the samples as it gives them, before the device's
    /// level): the stretch, the sum of their squares, how many, and the loudest.
    sound: (u32, f64, u64, f32),
}

/// The ticks of a stretch whose sound is said (`NETTAI_PLAY_STATS`): two seconds of the replay, by its own
/// ticks, so that two runs of one replay say the same stretches.
const SOUND_STRETCH: u32 = 120;

/// `NETTAI_VIEWER_PROBE`: the viewer driven as a player would, for its figures (docs/app.md §5): steps
/// `<seconds>:<what>`, comma-separated, each that long after the replay first shows. `click:<part>` presses the
/// bar `part` of the way along and lets go there; `drag:<from>:<to>` presses it at `from`, moves to `to` over a
/// second and lets go there; `speed:<half|1|2|4>` sets the speed. The pointer's are the window's own events,
/// put to it as the system puts them (from a timer, outside the frame).
struct Probe {
    steps: Vec<(f64, ProbeStep)>,
    began: Option<Instant>,
}

#[derive(Clone, Copy)]
enum ProbeStep {
    Click(f32),
    Drag(f32, f32),
    Speed(usize),
}

impl Probe {
    fn of_env() -> Option<Probe> {
        let text = std::env::var("NETTAI_VIEWER_PROBE").ok()?;
        let mut steps = Vec::new();
        for step in text.split(',').filter(|s| !s.trim().is_empty()) {
            let parts: Vec<&str> = step.trim().split(':').collect();
            let num = |at: usize| parts.get(at).and_then(|p| p.parse::<f32>().ok());
            let what = match (parts.get(1).copied(), num(2), num(3)) {
                (Some("click"), Some(part), _) => ProbeStep::Click(part),
                (Some("drag"), Some(from), Some(to)) => ProbeStep::Drag(from, to),
                (Some("speed"), ..) => match ["half", "1", "2", "4"].iter().position(|n| parts.get(2) == Some(n)) {
                    Some(at) => ProbeStep::Speed(at),
                    None => continue,
                },
                _ => {
                    eprintln!("viewer probe: {step:?} is no step");
                    continue;
                }
            };
            if let Some(at) = num(0) {
                steps.push((at as f64, what));
            }
        }
        steps.sort_by(|a, b| a.0.total_cmp(&b.0));
        Some(Probe { steps, began: None })
    }
}

fn add(to: &mut (Duration, u32, Duration), took: Duration) {
    to.0 += took;
    to.1 += 1;
    to.2 = to.2.max(took);
}

/// The index's threads: not started (the first frame starts them), their parts taken in each frame, or done with
/// (the replay indexed whole, or the threads didn't start or ended short of its end: the index then stays where it
/// got).
enum IndexThread {
    Unstarted,
    Going(Indexing),
    Done,
}

/// A replay being watched.
pub struct Watching {
    viewer: Box<Viewer>,
    surface: Surface,
    path: PathBuf,
    last: Option<Instant>,
    /// The sound made and not yet handed to the device.
    queue: Vec<[f32; 2]>,
    /// The silence owed to the device while nothing plays, in ticks.
    quiet: f64,
    /// Where the bar is held, while it is dragged (it may be past the index: the picture and the bar stop at its
    /// edge, and follow it as it goes on).
    drag: Option<u32>,
    /// The index's threads, and whether the whole replay is indexed.
    indexing: IndexThread,
    whole: bool,
    told: Option<Told>,
    stats: Option<Stats>,
    probe: Option<Probe>,
    /// The match's two sides, where its builds may be shown; and whether they are.
    sides: Option<Box<[Side; 2]>>,
    builds: bool,
    /// Their key is held, and they show while it is.
    builds_held: bool,
    peeking: bool,
    /// What else is on over the picture; the other console's picture (its own image); and the buttons the
    /// input display was last told each side holds.
    overlays: Overlays,
    inset: Surface,
    held: Option<[nettai_battle::input::Keys; 2]>,
    /// When it played to its end, while it is still there (a seek or a step to the end isn't playing to it): the
    /// play queue's next starts then (`Replays::follow_viewer`).
    ended: Option<Instant>,
    /// The bar's previews, from the first hover over it.
    thumbs: Option<Thumbnails>,
    /// The battle deck round the picture, where the battle style has one: what the window keeps of it and of the party on
    /// it, and what its pictures are of.
    deck: DeckState,
    party: PartyState,
    /// The other console's, in its small picture.
    other_deck: DeckState,
    other_party: PartyState,
    kit: Option<std::rc::Rc<crate::builds::Kit>>,
    /// The decks are to be made of the ticks before this one: the replay was sought through, or they weren't followed.
    landed: bool,
    posters: Posters,
    /// The game as the replay plays it, where it isn't the game's own: other content of it (the revision the
    /// replay was made on, `Games::other_ready`).
    ready: Option<std::rc::Rc<crate::games::Ready>>,
}

/// Tell the window the decks of the tick `viewer` is at: the shown side's in `room`, and the other's, in its small picture or
/// beside the first, where it has one.
fn show_decks_of(shell: &mut Shell, viewer: &mut Viewer, (deck, party): (&mut DeckState, &mut PartyState), (other_deck, other_party): (&mut DeckState, &mut PartyState), kit: &crate::builds::Kit, room: Room) {
    let (side, now) = (viewer.view(), crate::battle::time_of_deck(viewer.time_shown()));
    shell.show_watched(deck, party, viewer, side, kit, room, now);
    if let Some(other) = viewer.other_deck_room() {
        let inset = (other.seat != Seat::Right).then(|| shell.ui().global::<ReplaysView>().get_inset_width());
        viewer.from_other_side(|viewer| shell.show_watched_other(other_deck, other_party, viewer, side ^ 1, kit, other, inset, now));
    }
}

impl Watching {
    /// A viewer made ready, of the replay at `path`: playing from its start (the screenshot pass holds it
    /// still, a little way into its second round where it has one), with `overlays` on over its picture.
    pub fn new(mut viewer: Box<Viewer>, path: PathBuf, sides: Option<Box<[Side; 2]>>, overlays: Overlays, ready: Option<std::rc::Rc<crate::games::Ready>>) -> Watching {
        if let Some(speed) = std::env::var("NETTAI_REPLAY_SPEED").ok().and_then(|s| ["half", "1", "2", "4"].iter().position(|name| *name == s)) {
            viewer.set_speed(Speed::ALL[speed]);
        }
        // (A party's partners are in the game's own picture; with the deck, they are the deck's.)
        viewer.set_partners(true);
        Watching { viewer, surface: Surface::new(), path, last: None, queue: Vec::new(), quiet: 0.0, drag: None, indexing: IndexThread::Unstarted, whole: false, told: None, stats: std::env::var_os("NETTAI_PLAY_STATS").map(|_| Stats::default()), probe: Probe::of_env(), sides, builds: false, builds_held: false, peeking: false, overlays, inset: Surface::new(), held: None, ended: None, thumbs: None, deck: DeckState::default(), party: PartyState::default(), other_deck: DeckState::default(), other_party: PartyState::default(), kit: None, landed: true, posters: Posters::default(), ready }
    }

    /// The game as the replay plays it, where it isn't the game's own (other content of it).
    pub fn ready_of_replay(&self) -> Option<std::rc::Rc<crate::games::Ready>> {
        self.ready.clone()
    }

    /// The game as the replay plays it: other content of it, else the game's own, loaded.
    fn ready_in(&self, shell: &Shell) -> Option<std::rc::Rc<crate::games::Ready>> {
        self.ready.clone().or_else(|| shell.ready().map(|(_, ready)| ready))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What is on over the picture besides the builds.
    pub fn overlays(&self) -> Overlays {
        self.overlays
    }

    /// The side whose console is shown (with both on one screen, the left's).
    pub fn side(&self) -> u8 {
        self.viewer.view()
    }

    /// Whether both consoles are shown on one screen.
    pub fn both(&self) -> bool {
        self.viewer.both()
    }

    /// The replay's length in ticks.
    pub fn length(&self) -> u32 {
        self.viewer.length()
    }

    /// The speed, as its place among the four.
    pub fn speed(&self) -> i32 {
        Speed::ALL.iter().position(|s| *s == self.viewer.speed()).unwrap_or(1) as i32
    }

    /// Why the replay can't go on from where it is shown: the engine stopped there, short of its end.
    pub fn stopped(&self) -> Option<&str> {
        self.viewer.stopped()
    }

    /// Whether ticks run: it isn't paused, held by a drag, at its end, or stopped.
    pub fn playing(&self) -> bool {
        !self.viewer.paused() && self.drag.is_none() && !self.viewer.at_end() && self.viewer.stopped().is_none()
    }

    /// It played to its end, and is still there.
    pub fn ended(&self) -> bool {
        self.ended.is_some()
    }

    /// The whole replay is indexed: its threads are done.
    pub fn indexed(&self) -> bool {
        self.whole || matches!(self.indexing, IndexThread::Done)
    }

    /// Both builds are shown over the picture.
    pub fn builds_shown(&self) -> bool {
        self.builds
    }

    /// The tick the bar shows: where a drag holds it (up to the index's edge), else where the viewer is (the
    /// export's SET START HERE and SET END HERE take it).
    pub fn shown(&self) -> u32 {
        self.drag.map_or(self.viewer.position(), |held| held.min(self.viewer.indexed()))
    }

    /// Set the view from the viewer: everything of it (it is shown, or the language changed under it).
    pub fn show(&mut self, shell: &mut Shell) {
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        if let Some(ready) = self.ready_in(shell) {
            self.viewer.set_language(&ready.graphics(shell.i18n.code));
        }
        // (Settings' Music and Sound effects: the difference between the two is the viewer's, as a battle's.)
        let (music, effects) = shell.sound.battle_levels();
        self.viewer.set_sound_levels(music, effects);
        if shell.still && self.told.is_none() {
            // (The screenshot pass: one picture, the same each time. A seek lands where it is asked for, at once:
            // the replay indexed whole first, as here.)
            self.viewer.set_paused(true);
            while !self.viewer.index(u32::MAX) {}
            self.whole = true;
            let rounds = self.viewer.rounds();
            let at = rounds.get(1).map_or(self.viewer.length() / 2, |start| start + 420);
            self.viewer.seek(at);
        }
        self.surface.refresh();
        self.inset.refresh();
        self.held = None;
        // (The previews are drawn anew: the language or the graphics may have changed under them.)
        self.thumbs = None;
        view.set_thumb_shown(false);
        self.show_overlays(&view);
        self.show_speed(&view);
        let length = self.viewer.length().max(1) as f32;
        let marks: Vec<f32> = self.viewer.rounds().iter().skip(1).map(|&start| start as f32 / length).collect();
        view.set_marks(ModelRc::new(VecModel::from(marks)));
        view.set_rounds(self.viewer.rounds().len() as i32);
        view.set_total(clock(self.viewer.duration(), true).into());
        let when = played(&shell.i18n, self.viewer.info().when);
        view.set_when(format!("{} · {}", when.full, when.time).into());
        view.set_builds_open(self.sides.is_some());
        view.set_builds_key(shell.bindings.key_cap(crate::input::Acts::BUILDS).into());
        view.set_builds_pad(shell.bindings.pad_face(crate::input::Acts::BUILDS));
        if self.builds {
            self.show_builds(shell);
        }
        view.set_builds_shown(self.builds);
        self.show_side(&view);
        self.told = None;
        self.tell(&view);
        view.set_watching(true);
    }

    /// Who is playing, the console shown first (its side is at the picture's left).
    fn show_side(&self, view: &ReplaysView) {
        let (info, side) = (self.viewer.info(), self.viewer.view());
        view.set_title(view.invoke_versus(name(view, info, side).into(), name(view, info, side ^ 1).into()));
    }

    /// Tell the view where the replay is, where that changed.
    fn tell(&mut self, view: &ReplaysView) {
        let tick = self.shown();
        let length = self.viewer.length().max(1) as f32;
        let indexed = self.viewer.indexed() as f32 / length;
        let now = Told { position: tick as f32 / length, indexed, second: time_of(tick as u64).as_secs(), round: self.viewer.round_at(tick), playing: self.playing() };
        let was = self.told.as_ref();
        if was.is_none_or(|t| t.position != now.position) {
            view.set_position(now.position);
        }
        if was.is_none_or(|t| t.indexed != now.indexed) {
            view.set_indexed(now.indexed);
        }
        if was.is_none_or(|t| t.second != now.second) {
            view.set_time(clock(Duration::from_secs(now.second), true).into());
        }
        if was.is_none_or(|t| t.round != now.round) {
            view.set_round(now.round as i32);
        }
        if was.is_none_or(|t| t.playing != now.playing) {
            view.set_playing(now.playing);
        }
        self.told = Some(now);
    }

    // ---- The transport ----------------------------------------------------------------------------------

    /// Go to `tick` and pause there (a handle's place, or a nudge of it: the picture shows the frame it is at).
    pub fn go_to(&mut self, tick: u32) {
        self.viewer.set_paused(true);
        self.drag = None;
        self.go(tick);
    }

    /// Go to `tick`, or as far as the replay is indexed where that is short of it: at once, either way (it plays
    /// under [`KEYFRAME_EVERY`] ticks).
    fn go(&mut self, tick: u32) {
        let to = tick.min(self.viewer.length()).min(self.viewer.indexed());
        self.viewer.seek(to);
        self.landed();
        if self.stats.is_some() {
            eprintln!("viewer seek: to tick {tick}, indexed to {} of {} ticks: landed at tick {}", self.viewer.indexed(), self.viewer.length(), self.viewer.position());
        }
    }

    /// The viewer is somewhere else: what was left of the sound is of where it was.
    fn landed(&mut self) {
        self.queue.clear();
        self.surface.stale = true;
        self.landed = true;
    }

    /// Whether the battle deck is round the picture, which the controls are over.
    pub fn decked(&self) -> bool {
        self.viewer.deck_room().is_some()
    }

    /// The deck's room, where the side shown is shown with its deck (with both on one screen, the left one's of the two):
    /// not on an upright phone whose page has the export's options under the picture.
    fn deck_room(&self, shell: &Shell) -> Option<Room> {
        let ui = shell.ui();
        let exporting = shell.scale.phone && ui.global::<ReplaysView>().get_exporting();
        let seat = if self.viewer.both() { Seat::Left } else { Seat::Alone };
        shell.watched_room().filter(|_| !exporting).map(|room| Room { seat, ..room })
    }

    /// What the decks' pictures are of.
    fn kit(&mut self, shell: &Shell) -> Option<std::rc::Rc<crate::builds::Kit>> {
        if self.kit.is_none() {
            self.kit = self.ready_in(shell).zip(shell.game()).and_then(|(ready, game)| crate::builds::kit_of(game, &ready));
        }
        self.kit.clone()
    }

    /// The decks as the tick shown has them, or put away. One landed on is made of the ticks before it, played again: what it
    /// shows is then what playing there shows, whatever was shown before.
    fn show_decks(&mut self, shell: &mut Shell) {
        let Some(room) = self.viewer.deck_room() else { return self.hide_deck(shell) };
        let Some(kit) = self.kit(shell) else { return };
        if room.seat == Seat::Left {
            self.landed |= self.viewer.other_deck_room().is_none();
            self.viewer.set_other_deck(Some(Room { seat: Seat::Right, ..room }));
        }
        if std::mem::take(&mut self.landed) {
            let ui = shell.ui();
            self.deck.forget(&ui.global::<nettai_ui::DeckView>());
            self.other_deck.forget(&ui.global::<OtherDeck>());
            (self.party, self.other_party) = Default::default();
            let Watching { viewer, deck, party, other_deck, other_party, .. } = self;
            viewer.once_more(crate::battle::LEAD, |viewer| show_decks_of(shell, viewer, (deck, party), (other_deck, other_party), &kit, room));
        }
        let Watching { viewer, deck, party, other_deck, other_party, .. } = self;
        show_decks_of(shell, viewer, (deck, party), (other_deck, other_party), &kit, room);
    }

    /// The deck is put away: the viewer goes, or shows the game's own picture.
    pub fn hide_deck(&mut self, shell: &mut Shell) {
        shell.hide_watched(&mut self.deck);
        self.party = PartyState::default();
        self.hide_other_deck(shell);
    }

    /// The other console's deck is put away.
    fn hide_other_deck(&mut self, shell: &Shell) {
        self.viewer.set_other_deck(None);
        self.other_deck.hide(&shell.ui().global::<OtherDeck>(), &mut Default::default());
        self.other_party = PartyState::default();
    }

    /// Play, or pause; from the end, play again from the start.
    pub fn toggle(&mut self) {
        if self.drag.is_some() {
            return;
        }
        if self.viewer.at_end() {
            self.go(0);
            self.viewer.set_paused(false);
        } else {
            self.viewer.set_paused(!self.viewer.paused());
        }
    }

    pub fn pause(&mut self) {
        self.viewer.set_paused(true);
    }

    /// `seconds` on (as far as the replay is indexed, at most), or back.
    pub fn skip(&mut self, seconds: i32) {
        let ticks = tick_at(Duration::from_secs(seconds.unsigned_abs() as u64)) as u32;
        let from = self.viewer.position();
        self.go(if seconds < 0 { from.saturating_sub(ticks) } else { from.saturating_add(ticks) });
    }

    /// A frame on (with its sound) or back, paused. (A frame on is played, as playing plays it: where the index
    /// ends, it goes on by that frame.)
    pub fn step(&mut self, by: i32) {
        self.viewer.set_paused(true);
        if self.drag.is_some() {
            return;
        }
        if by > 0 {
            self.viewer.step_forward();
            self.surface.stale = true;
        } else {
            self.viewer.step_back();
            self.landed();
        }
    }

    /// To the next round's start (where the replay isn't indexed that far: as far as it is); or to this round's,
    /// and from there (while it plays, from its first second) to the round before's.
    pub fn round(&mut self, by: i32) {
        let from = self.viewer.position();
        let at = self.viewer.round_at(from) as usize - 1;
        let rounds = self.viewer.rounds();
        if by > 0 {
            if let Some(&next) = rounds.get(at + 1) {
                self.go(next);
            }
        } else {
            let start = rounds[at];
            let grace = if self.viewer.paused() { 0 } else { ROUND_START_GRACE };
            let to = if at > 0 && from - start <= grace { rounds[at - 1] } else { start };
            self.go(to);
        }
    }

    /// The speed at `at` of the four (past either end: that end).
    pub fn set_speed(&mut self, at: i32) {
        self.viewer.set_speed(Speed::ALL[at.clamp(0, 3) as usize]);
        self.queue.clear();
    }

    /// The speed's badge by the play buttons: its sign while it isn't 1×, else nothing.
    pub fn show_speed(&self, view: &ReplaysView) {
        let at = self.speed() as usize;
        view.set_speed(if at == 1 { Default::default() } else { SPEED_WORDS[at].into() });
    }

    /// Show `side`'s console (with both on one screen, at the left).
    pub fn set_view(&mut self, shell: &mut Shell, side: i32) {
        if self.viewer.set_view(side.clamp(0, 1) as u8) {
            self.landed();
            self.show_side(&shell.ui().global::<ReplaysView>());
            if self.builds {
                self.show_builds(shell);
            }
        }
    }

    /// The side menu's choice: P1's or P2's console alone (0, 1), or both on one screen (2: the side shown's at the
    /// left).
    pub fn choose_side(&mut self, shell: &mut Shell, choice: i32) {
        let both = choice >= 2;
        if both != self.viewer.both() {
            self.viewer.set_both(both);
            self.landed();
        }
        if !both {
            self.set_view(shell, choice);
        }
    }

    /// The input display on, or off.
    pub fn toggle_inputs(&mut self, shell: &mut Shell) {
        self.overlays.inputs = !self.overlays.inputs;
        self.held = None;
        self.show_overlays(&shell.ui().global::<ReplaysView>());
    }

    /// The other console's picture in the corner on, or off.
    pub fn toggle_inset(&mut self, shell: &mut Shell) {
        self.overlays.inset = !self.overlays.inset;
        self.inset.refresh();
        self.show_overlays(&shell.ui().global::<ReplaysView>());
    }

    /// The ⋯ menu's rows ([`MENU`]): each one's words and marks. A group's first has a line over it; BUILDS is dim
    /// where the match's setups weren't open (`toggle_builds` refuses it), EXPORT VIDEO in the export mode; PLAYBACK
    /// SPEED says the speed set at its right.
    pub fn menu(&self, view: &ReplaysView, exporting: bool) -> Vec<(String, PickMark)> {
        MENU.iter()
            .map(|&item| {
                let (word, check, dim) = match item {
                    MenuItem::Side => (view.get_side_word().to_string(), false, false),
                    MenuItem::Builds => (view.get_builds_word().to_string(), self.builds, self.sides.is_none()),
                    MenuItem::Inputs => (view.get_inputs_word().to_string(), self.overlays.inputs, false),
                    MenuItem::Inset => (view.get_inset_word().to_string(), self.overlays.inset, false),
                    MenuItem::Speed => (view.get_speed_word().to_string(), false, false),
                    MenuItem::Export => (view.get_export_word().to_string(), false, exporting),
                };
                let value = match item {
                    MenuItem::Speed => SPEED_WORDS[self.speed() as usize].into(),
                    MenuItem::Side => match (self.both(), self.side()) {
                        (true, _) => view.get_both(),
                        (false, 0) => view.get_p1(),
                        (false, _) => view.get_p2(),
                    }
                    .to_string()
                    .into(),
                    _ => Default::default(),
                };
                (word, PickMark { check, dim, line: matches!(item, MenuItem::Builds | MenuItem::Speed | MenuItem::Export), value })
            })
            .collect()
    }

    /// The side's own menu, which its row of the ⋯ menu opens in its place: P1, P2 and Both (both on one screen, the
    /// side shown's at the left), the one shown checked.
    pub fn side_menu(&self, view: &ReplaysView) -> Vec<(String, PickMark)> {
        let shown = if self.both() { 2 } else { self.side() as usize };
        [view.get_p1(), view.get_p2(), view.get_both()].iter().enumerate().map(|(at, word)| (word.to_string(), PickMark { check: shown == at, ..Default::default() })).collect()
    }

    /// The playback speed's own menu, which its row of the ⋯ menu opens in its place: the four, the one set checked.
    pub fn speed_menu(&self) -> Vec<(String, PickMark)> {
        SPEED_WORDS.iter().enumerate().map(|(at, word)| (word.to_string(), PickMark { check: self.speed() == at as i32, ..Default::default() })).collect()
    }

    /// A row of the ⋯ menu chosen: as its key does (the side: as the side chosen). The speed and the export are the
    /// screen's (`Replays::choose`): the speeds' menu, the export mode.
    pub fn choose(&mut self, shell: &mut Shell, item: MenuItem) {
        match item {
            MenuItem::Side => {}
            MenuItem::Builds => self.toggle_builds(shell),
            MenuItem::Inputs => self.toggle_inputs(shell),
            MenuItem::Inset => self.toggle_inset(shell),
            MenuItem::Speed | MenuItem::Export => {}
        }
    }

    /// The speed chosen in its menu, at `at` of the four.
    pub fn choose_speed(&mut self, shell: &Shell, at: i32) {
        self.set_speed(at);
        self.show_speed(&shell.ui().global::<ReplaysView>());
    }

    /// The pointer over the bar at `part` of 10,000 of the replay, or (none) off it: the time there is said, and the
    /// preview of its second asked for (the thread started at the first).
    pub fn hover(&mut self, shell: &Shell, part: Option<i32>) {
        let Some(part) = part else {
            if let Some(thumbs) = &mut self.thumbs {
                thumbs.hover(None);
            }
            return;
        };
        let tick = (self.viewer.length() as u64 * part.clamp(0, 10_000) as u64 / 10_000) as u32;
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        view.set_thumb_time(clock(time_of(tick as u64), true).into());
        // (At the window's density, as the picture is: a whole multiple of the frame.)
        let density = ui.window().scale_factor().round().max(1.0) as u32;
        // (In the battle's style, as the picture is: another's are another thread's.)
        let deck = self.viewer.deck_room().map(|_| (self.viewer.both(), density));
        if self.thumbs.as_ref().is_none_or(|thumbs| !thumbs.has_deck(deck)) {
            let (Some(ready), Some(id)) = (self.ready_in(shell), shell.game()) else { return };
            let game = || game_for_thread(shell, &ready, false);
            let with = deck.map(|(both, density)| WithDeck { style: Style::of(shell, id), game: game(), both, density });
            self.thumbs = Some(Thumbnails::start(game(), self.path.clone(), with));
            view.set_thumb_wide(deck.is_some());
        }
        let bucket = Bucket::of(tick, self.viewer.view(), density).shown_both(self.viewer.both());
        if let Some(thumbs) = &mut self.thumbs {
            thumbs.hover(Some(bucket));
            view.set_thumb_shown(thumbs.has(&bucket));
        }
    }

    fn show_overlays(&self, view: &ReplaysView) {
        view.set_inputs(self.overlays.inputs);
    }

    /// Show both builds, or put them away (a match whose setups weren't open: refused).
    pub fn toggle_builds(&mut self, shell: &mut Shell) {
        if self.sides.is_none() {
            return shell.sound.play(Cue::Refused);
        }
        self.builds = !self.builds;
        self.peeking = false;
        if self.builds {
            self.show_builds(shell);
            Posters::to_top(shell);
            shell.nav.open(BUILDS, Key::new(Control::BuildsSheet, 0));
        } else {
            shell.nav.close(BUILDS);
        }
        shell.ui().global::<ReplaysView>().set_builds_shown(self.builds);
    }

    /// Both builds' key is `held`, as in a match (Tab, Select on a pad): they show while it is. Shown already, they stay.
    pub fn hold_builds(&mut self, shell: &mut Shell, held: bool) {
        if held == std::mem::replace(&mut self.builds_held, held) {
            return;
        }
        if held && !self.builds {
            self.toggle_builds(shell);
            self.peeking = self.builds;
        } else if !held && self.peeking {
            self.hide_builds(shell);
        }
    }

    /// Put both builds away. True if they were shown.
    pub fn hide_builds(&mut self, shell: &mut Shell) -> bool {
        let was = std::mem::take(&mut self.builds);
        self.peeking = false;
        if was {
            shell.nav.close(BUILDS);
            shell.ui().global::<ReplaysView>().set_builds_shown(false);
        }
        was
    }

    /// Both builds' sheets, in the language shown: the console shown's player's at the left. Over each name,
    /// YOU for the side that recorded it, else OPPONENT; the name is the player's (a replay has no build's).
    fn show_builds(&mut self, shell: &Shell) {
        let kit = self.kit(shell);
        let (Some(sides), Some(kit)) = (&self.sides, kit) else { return };
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        let info = self.viewer.info();
        let left = self.viewer.view();
        let player = |of: u8| {
            let label = if of == info.side { view.get_you() } else { view.get_opponent() };
            (label, name(&view, info, of), &sides[of as usize])
        };
        let (mine, theirs) = (player(left), player(left ^ 1));
        self.posters.show(shell, &kit, (&mine.0, &mine.1, mine.2), Some((&theirs.0, &theirs.1, theirs.2)));
    }

    /// The builds shown scrolled by `by`: whether they moved; none, they aren't shown.
    pub fn scroll_builds(&self, shell: &Shell, by: crate::input::Scroll) -> Option<bool> {
        self.builds.then(|| Posters::scroll(shell, by))
    }

    /// The bar held at `part` of 10,000 of the replay, or (`done`) let go there.
    pub fn drag(&mut self, part: i32, done: bool) {
        self.drag_to((self.viewer.length() as u64 * part.clamp(0, 10_000) as u64 / 10_000) as u32, done);
    }

    /// The bar (or a handle of the export's range) held at `target`, or (`done`) let go there (as far as the replay
    /// is indexed, at most). While it is held the picture follows in steps: the state the viewer keeps at or before
    /// it, which costs no playing; past the index's edge, the one at or before the edge, as the edge goes on.
    pub fn drag_to(&mut self, target: u32, done: bool) {
        let target = target.min(self.viewer.length());
        if done {
            self.drag = None;
            return self.go(target);
        }
        self.drag = Some(target);
        self.hold();
    }

    /// The picture at the step where the bar is held (`drag_to`), where that moved.
    fn hold(&mut self) {
        let Some(target) = self.drag else { return };
        let step = target.min(self.viewer.indexed()) / KEYFRAME_EVERY * KEYFRAME_EVERY;
        if step != self.viewer.position() {
            self.viewer.seek(step);
            self.landed();
            if self.stats.is_some() {
                eprintln!("viewer drag: held at tick {target}: the picture at tick {}", self.viewer.position());
            }
        }
    }

    /// `NETTAI_VIEWER_PROBE`'s steps that are due.
    fn probe(&mut self, shell: &Shell, now: Instant) {
        let Some(probe) = &mut self.probe else { return };
        let since = now.duration_since(*probe.began.get_or_insert(now)).as_secs_f64();
        let due = probe.steps.iter().take_while(|(at, _)| *at <= since).count();
        let steps: Vec<ProbeStep> = probe.steps.drain(..due).map(|(_, step)| step).collect();
        for step in steps {
            let (from, to) = match step {
                ProbeStep::Speed(at) => {
                    self.set_speed(at as i32);
                    eprintln!("viewer probe: at {since:.1} s, the speed set to {}", ["half", "1", "2", "4"][at]);
                    continue;
                }
                ProbeStep::Click(part) => (part, part),
                ProbeStep::Drag(from, to) => (from, to),
            };
            let Some(bar) = shell.nav.registry().borrow().rect(&crate::nav::Key::new(Control::Seek, 0)) else {
                eprintln!("viewer probe: the bar isn't laid out");
                continue;
            };
            eprintln!("viewer probe: at {since:.1} s, the bar pressed at {from} and let go at {to} (at tick {})", self.viewer.position());
            let at = move |part: f32| slint::LogicalPosition::new(bar.x + bar.w * part, bar.y + bar.h / 2.0);
            use slint::platform::{PointerEventButton, WindowEvent};
            let button = PointerEventButton::Left;
            let moves = if from == to { 0 } else { 20 };
            let mut events = vec![(0, WindowEvent::PointerPressed { position: at(from), button })];
            events.extend((1..=moves).map(|n| (n * 50, WindowEvent::PointerMoved { position: at(from + (to - from) * n as f32 / moves as f32) })));
            events.push((moves * 50 + 50, WindowEvent::PointerReleased { position: at(to), button }));
            for (ms, event) in events {
                let ui = shell.ui().as_weak();
                slint::Timer::single_shot(Duration::from_millis(ms as u64), move || {
                    if let Some(ui) = ui.upgrade() {
                        ui.window().dispatch_event(event);
                    }
                });
            }
        }
    }

    // ---- The frame --------------------------------------------------------------------------------------

    /// The index goes on, and the bar held past its edge follows it: the parts its threads made since are taken in
    /// (the threads started at the first frame). The window's thread never indexes (the user: "why would the thread
    /// fail? don't fallback just get rid of that path"): where the threads don't start or end short of the replay's
    /// end (each logged where it happens), the index stays where it got, and what plays is indexed as it plays.
    fn index(&mut self, shell: &Shell) {
        if matches!(self.indexing, IndexThread::Unstarted)
            && let Some(ready) = self.ready_in(shell)
        {
            let game = game_for_thread(shell, &ready, true);
            let music = crate::music::round_music(&shell.games, &ready, &crate::music::Music::Background);
            let remixes = crate::remix::remixes(shell, &ready);
            self.indexing = Indexing::start(game, music, remixes, self.path.clone()).map_or(IndexThread::Done, IndexThread::Going);
        }
        self.index_on();
    }

    /// The index goes on once started (`index`).
    fn index_on(&mut self) {
        if let IndexThread::Going(indexing) = &mut self.indexing {
            match indexing.take(&mut self.viewer) {
                Taken::Going => {}
                Taken::Whole => {
                    self.whole = true;
                    if self.stats.is_some() {
                        let (took, length) = (indexing.began.elapsed(), self.viewer.length());
                        eprintln!("viewer index: {length} ticks indexed on its threads in {took:.2?}, {:.0} ticks a second", length as f64 / took.as_secs_f64());
                    }
                    self.indexing = IndexThread::Done;
                }
                Taken::Ended => self.indexing = IndexThread::Done,
            }
        }
        self.hold();
    }

    /// A frame at `now`: the index goes on (`index`), the ticks due, the sound, the picture.
    pub fn frame(&mut self, shell: &mut Shell, now: Instant) {
        // (A gap of [`STILL_AFTER`] or more since the last drawn frame isn't the replay's time: the window wasn't
        // drawn. A shorter one, frames the system was late with, is made up, so the replay and its bar don't
        // lose it.)
        let elapsed = self.last.map_or(Duration::ZERO, |last| now.saturating_duration_since(last));
        let elapsed = if elapsed >= STILL_AFTER { Duration::ZERO } else { elapsed };
        self.last = Some(now);
        self.probe(shell, now);
        self.posters.follow(shell);
        if !self.whole {
            self.index(shell);
        }
        let playing = self.playing();
        let began = Instant::now();
        let ran = if playing { self.viewer.advance(elapsed) } else { 0 };
        self.ended = match (self.viewer.at_end(), self.ended) {
            (false, _) => None,
            (true, Some(at)) => Some(at),
            (true, None) => (ran > 0).then_some(now),
        };
        if ran > 0 {
            self.surface.stale = true;
            if let Some(s) = &mut self.stats {
                s.ticks += ran;
                add(&mut s.ticking, began.elapsed());
            }
        }
        let had = self.queue.len();
        self.viewer.take_samples(&mut self.queue);
        self.measure_sound(had);
        self.hand_sound(shell, elapsed, playing);
        let room = self.deck_room(shell);
        if room != self.viewer.deck_room() {
            self.landed |= self.viewer.deck_room().is_none();
            self.viewer.set_deck(room);
            self.surface.stale = true;
        }
        let Watching { viewer, surface, inset, .. } = self;
        let (stale, began) = (surface.stale, Instant::now());
        // (The other console's picture is of the same tick: out of date when this one is.)
        inset.stale |= stale;
        shell.show_surface(surface, true, room, |size, buffer, width, height| {
            viewer.renderer().size = size;
            viewer.present(buffer, width, height)
        });
        // (With both consoles' decks on one screen there is nothing more to see in the other's own picture.)
        let beside = room.is_some_and(|room| room.seat == Seat::Left);
        let ui = shell.ui();
        ui.global::<ReplaysView>().set_inset_on(self.overlays.inset && !beside);
        ui.global::<ReplaysView>().set_beside(beside);
        if self.overlays.inset && !beside {
            self.show_inset(shell);
        } else if !beside {
            self.hide_other_deck(shell);
        }
        if let (Some(s), true) = (self.stats.as_mut(), stale) {
            add(&mut s.pictures, began.elapsed());
        }
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        if shell.drawing {
            self.show_decks(shell);
        }
        self.show_held(&view);
        self.tell(&view);
        if let Some(image) = self.thumbs.as_mut().and_then(|t| t.frame(now)) {
            view.set_thumb(image);
            view.set_thumb_shown(true);
        }
        self.report(now, elapsed);
    }

    /// The other console's picture, small in the shown one's bottom right corner: a whole multiple of the frame
    /// about a third of its width, a few of the game's pixels in from its corner, on the display's pixels.
    fn show_inset(&mut self, shell: &mut Shell) {
        let Some(fit) = self.surface.fit() else { return };
        let multiple = ((fit.scale as f32 / INSET_PART).round() as u32).max(1);
        let other = self.viewer.view() ^ 1;
        // (In the battle's style, as the shown one is.)
        let room = shell.settings.style().deck().then_some(INSET_ROOM);
        if room != self.viewer.other_deck_room() {
            self.landed |= self.viewer.other_deck_room().is_none();
            self.viewer.set_other_deck(room);
            self.inset.stale = true;
        }
        let viewer = &mut self.viewer;
        // (Its own columns and rows: the shown console's frame is drawn as large again after it.)
        let Some(crate::battle::Inset { image, width, height, picture: at, unit }) = shell.show_inset(&mut self.inset, multiple, room, |size, buffer, w, h| {
            let shown = std::mem::replace(&mut viewer.renderer().size, size);
            viewer.present_view(other, buffer, w, h);
            viewer.renderer().size = shown;
        }) else {
            return;
        };
        let ui = shell.ui();
        let (view, picture) = (ui.global::<ReplaysView>(), ui.global::<nettai_ui::Shell>());
        if let Some(image) = image {
            view.set_inset(image);
        }
        let margin = INSET_MARGIN * fit.scale as f32 / ui.window().scale_factor();
        let (right, foot) = match self.viewer.deck_room() {
            // (Over the deck's cards.)
            Some(room) => {
                let deck = ui.global::<nettai_ui::DeckView>();
                (deck.get_x() - picture.get_picture_room_x() + room.width - room.corner().0, deck.get_y() - picture.get_picture_room_y() + room.foot().0)
            }
            None => (picture.get_picture_x() + picture.get_picture_width() - margin, picture.get_picture_y() + picture.get_picture_height()),
        };
        view.set_inset_x(right - width);
        view.set_inset_y(foot - margin - height);
        view.set_inset_width(width);
        view.set_inset_height(height);
        view.set_inset_picture_x(at.x);
        view.set_inset_picture_y(at.y);
        view.set_inset_picture_width(at.w);
        view.set_inset_picture_height(at.h);
        view.set_inset_unit(unit);
        let Some(room) = room else { return self.hide_other_deck(shell) };
        let deck = ui.global::<OtherDeck>();
        deck.set_width(room.width);
        deck.set_height(room.height);
    }

    /// The input display's buttons: each side's as the tick shown holds them (the battle's own, as Practice's
    /// are), the console shown's player's first. Told where they changed.
    fn show_held(&mut self, view: &ReplaysView) {
        if !self.overlays.inputs {
            return;
        }
        let shown = self.viewer.view() as usize;
        let inputs = &self.viewer.battle().inputs;
        use nettai_battle::input::Keys;
        let held = [inputs[shown].held & Keys::BUTTONS, inputs[shown ^ 1].held & Keys::BUTTONS];
        if self.held != Some(held) {
            self.held = Some(held);
            // (The UI draws them by bit.)
            view.set_held_shown(held[0].bits() as i32);
            view.set_held_other(held[1].bits() as i32);
        }
    }

    /// A frame the window doesn't draw (the shell's timer runs it: the window is minimized, hidden or covered):
    /// the replay stands where it is. (The next drawn frame makes up a gap shorter than [`STILL_AFTER`]: `frame`.)
    pub fn rest(&mut self, shell: &mut Shell) {
        // (Nothing sounds; and nothing of the menus' music starts under a replay.)
        shell.play_samples(&mut Vec::new(), 0);
    }

    /// `NETTAI_PLAY_STATS`: how loud the viewer's own sound was over each stretch of the replay, from the
    /// samples added to the queue since it held `had`.
    fn measure_sound(&mut self, had: usize) {
        let Some(s) = &mut self.stats else { return };
        let stretch = self.viewer.position() / SOUND_STRETCH;
        if stretch != s.sound.0 {
            let (of, squares, count, peak) = s.sound;
            eprintln!("viewer sound: ticks {} to {}: rms {:.5}, peak {:.4}, {count} samples", of * SOUND_STRETCH, (of + 1) * SOUND_STRETCH, (squares / count.max(1) as f64).sqrt(), peak);
            s.sound = (stretch, 0.0, 0, 0.0);
        }
        for sample in &self.queue[had.min(self.queue.len())..] {
            s.sound.1 += (sample[0] as f64).powi(2) + (sample[1] as f64).powi(2);
            s.sound.2 += 2;
            s.sound.3 = s.sound.3.max(sample[0].abs()).max(sample[1].abs());
        }
    }

    /// Hand the device this frame's sound. The menus' sounds are ticked with what is handed over (as with a
    /// battle's: `Shell::play_samples`), so it goes in whole ticks' worth: the viewer's own while it plays, at
    /// whatever speed; and while it doesn't, silence at the original's rate (with what was left of its sound),
    /// so that a move of the cursor is heard and the title music isn't.
    fn hand_sound(&mut self, shell: &mut Shell, elapsed: Duration, playing: bool) {
        let (ticks, samples) = if playing {
            let ticks = self.queue.len() / TICK_SAMPLES as usize;
            (ticks, self.queue.len().min((ticks as f64 * TICK_SAMPLES).ceil() as usize))
        } else {
            self.quiet += elapsed.min(Duration::from_millis(250)).as_secs_f64() * FRAME_RATE;
            let ticks = self.quiet.floor();
            self.quiet -= ticks;
            (ticks as usize, (ticks * TICK_SAMPLES).round() as usize)
        };
        let mut out: Vec<[f32; 2]> = self.queue.drain(..samples.min(self.queue.len())).collect();
        out.resize(samples, [0.0; 2]);
        shell.play_samples(&mut out, ticks as u32);
    }

    /// `NETTAI_PLAY_STATS`: every two seconds, what the viewer held and what it cost.
    fn report(&mut self, now: Instant, elapsed: Duration) {
        let Some(s) = &mut self.stats else { return };
        if elapsed > Duration::ZERO {
            s.gaps.push(elapsed);
        }
        let since = *s.since.get_or_insert(now);
        let seconds = now.duration_since(since).as_secs_f64();
        if seconds < 2.0 {
            return;
        }
        s.gaps.sort();
        let at = |q: f64| s.gaps.get(((s.gaps.len() as f64 - 1.0) * q).round() as usize).copied().unwrap_or_default();
        // (A frame that took half again the usual: a refresh missed.)
        let long = s.gaps.iter().filter(|g| g.as_secs_f64() > at(0.5).as_secs_f64() * 1.5).count();
        let mean = |of: &(Duration, u32, Duration)| of.0 / of.1.max(1);
        let size = self.surface.fit().map_or((0, 0), |fit| fit.presented());
        eprintln!(
            "viewer stats: {:.1} frames/s (frame time p50 {:.2?} p95 {:.2?} p99 {:.2?} max {:.2?}, {long} long), {:.2} ticks/s at {}x ({:.2?} a frame that ran them, worst {:.2?}); \
             {} pictures ({}x{}): {:.2?} each (worst {:.2?}); index: {} of {} ticks",
            s.gaps.len() as f64 / seconds,
            at(0.5),
            at(0.95),
            at(0.99),
            at(1.0),
            s.ticks as f64 / seconds,
            self.viewer.speed().factor(),
            mean(&s.ticking),
            s.ticking.2,
            s.pictures.1,
            size.0,
            size.1,
            mean(&s.pictures),
            s.pictures.2,
            self.viewer.indexed(),
            self.viewer.length(),
        );
        // (The sound's stretch is the replay's own, and goes on across the two seconds.)
        *s = Stats { since: Some(now), sound: s.sound, ..Stats::default() };
    }
}

// (A tick's sound is 4389/8 samples by the library's clock.)
const _: () = assert!(TICK_SECONDS.0 == 4389 && nettai_audio::SAMPLE_RATE == 32768);

#[cfg(test)]
mod tests {
    use super::*;
    use nettai_frontend::game::Enhancements;
    use nettai_frontend::testing::{graphics, recorded};

    /// No seek the player asks for goes past what is indexed: a click, five seconds on, the next round and a drag
    /// let go each stop at the index's edge; the bar held past it shows the edge, the picture at the kept state
    /// before it, and both follow it as it goes on. Once the whole replay is indexed, each goes where it is asked.
    #[test]
    fn no_seek_goes_past_the_index() {
        let content = nettai_match::testing::exe6_content();
        let (replay, _) = recorded(&content, "exe6", 7);
        let renderer = graphics(&content, 0x001F).renderer(Enhancements::NONE, None);
        let viewer = Viewer::with(&content, &replay, None, renderer, None, None).unwrap();
        let mut w = Watching::new(Box::new(viewer), PathBuf::new(), None, Overlays::default(), None);
        let length = w.length();
        assert!(length > 3 * KEYFRAME_EVERY, "a set of {length} ticks");
        // (Nothing is indexed yet but the start.)
        w.go_to(length / 2);
        assert_eq!((w.viewer.position(), w.shown()), (0, 0));
        w.viewer.index(KEYFRAME_EVERY + 20);
        let edge = w.viewer.indexed();
        assert_eq!(edge, KEYFRAME_EVERY + 20);
        w.go_to(length);
        assert_eq!((w.viewer.position(), w.shown()), (edge, edge));
        w.skip(5);
        assert_eq!(w.viewer.position(), edge);
        w.skip(-1);
        assert_eq!(w.viewer.position(), edge - tick_at(Duration::from_secs(1)) as u32);
        w.go_to(0);
        w.round(1);
        assert_eq!(w.viewer.position(), w.viewer.rounds().get(1).map_or(0, |&next| next.min(edge)));
        // Held past the edge: the bar at the edge, the picture at the kept state before it; the edge goes on, and
        // they follow.
        w.drag_to(length, false);
        assert_eq!((w.viewer.position(), w.shown()), (KEYFRAME_EVERY, edge));
        w.viewer.index(KEYFRAME_EVERY);
        let edge = w.viewer.indexed();
        w.hold();
        assert_eq!((w.viewer.position(), w.shown()), (2 * KEYFRAME_EVERY, edge));
        w.drag_to(length, true);
        assert_eq!((w.viewer.position(), w.shown()), (edge, edge));
        // Indexed whole: to the end.
        while !w.viewer.index(u32::MAX) {}
        assert_eq!(w.viewer.indexed(), length);
        w.go_to(length);
        assert!(w.viewer.at_end());
        assert_eq!(w.shown(), length);
    }

    /// The deck's time is the replay's: it goes on as it plays, at its speed, stands still while it is paused, and a frame
    /// on is a tick of it.
    #[test]
    fn the_deck_stands_still_while_it_is_paused() {
        let content = nettai_match::testing::exe6_content();
        let (replay, _) = recorded(&content, "exe6", 7);
        let renderer = graphics(&content, 0x001F).renderer(Enhancements::NONE, None);
        let mut w = Watching::new(Box::new(Viewer::with(&content, &replay, None, renderer, None, None).unwrap()), PathBuf::new(), None, Overlays::default(), None);
        let frame = Duration::from_millis(5);
        let on = |w: &mut Watching| {
            let was = w.viewer.time_shown();
            w.viewer.advance(frame);
            (w.viewer.time_shown() - was).as_micros()
        };
        let near = |a: u128, b: u128| a.abs_diff(b) < 50;
        let (one, two) = (on(&mut w), on(&mut w));
        assert!(near(one, 5000) && near(two, 5000), "{one} {two}: by the frame, not by the tick");
        w.set_speed(3);
        let four = on(&mut w);
        assert!(near(four, 20_000), "{four}");
        w.viewer.set_paused(true);
        let was = w.viewer.time_shown();
        assert_eq!((on(&mut w), was), (0, time_of(w.viewer.position() as u64)));
        w.step(1);
        assert_eq!(w.viewer.time_shown(), time_of(w.viewer.position() as u64));
        assert!(w.viewer.time_shown() > was);
    }

    /// The index comes from its thread: each frame takes in the parts made since, the edge going on with them and
    /// the bar held past it following; with the last the replay is indexed whole and nothing more is done. A thread
    /// that ends short of the end leaves the index where it got: the window's thread doesn't index.
    #[test]
    fn the_index_comes_from_its_thread() {
        let content = nettai_match::testing::exe6_content();
        let (replay, _) = recorded(&content, "exe6", 7);
        let open = || {
            let renderer = graphics(&content, 0x001F).renderer(Enhancements::NONE, None);
            Viewer::with(&content, &replay, None, renderer, None, None).unwrap()
        };
        let mut w = Watching::new(Box::new(open()), PathBuf::new(), None, Overlays::default(), None);
        let length = w.length();
        let (send, parts) = std::sync::mpsc::channel();
        w.indexing = IndexThread::Going(Indexing::of(parts));
        let mut other = open();
        w.drag_to(length, false);
        w.index_on();
        assert_eq!((w.viewer.indexed(), w.viewer.position()), (0, 0), "nothing is indexed before a part comes");
        send.send(other.index_part(KEYFRAME_EVERY + 20)).unwrap();
        w.index_on();
        assert_eq!(w.viewer.indexed(), KEYFRAME_EVERY + 20);
        assert_eq!((w.viewer.position(), w.shown()), (KEYFRAME_EVERY, KEYFRAME_EVERY + 20), "the bar held past the edge follows it");
        // (Two parts in a frame: both are taken.)
        send.send(other.index_part(KEYFRAME_EVERY)).unwrap();
        send.send(other.index_part(KEYFRAME_EVERY)).unwrap();
        w.index_on();
        assert_eq!(w.viewer.indexed(), 3 * KEYFRAME_EVERY + 20);
        assert_eq!(w.viewer.position(), 3 * KEYFRAME_EVERY);
        loop {
            let part = other.index_part(KEYFRAME_EVERY);
            let whole = part.whole();
            send.send(part).unwrap();
            if whole {
                break;
            }
        }
        w.index_on();
        assert!(w.whole && matches!(w.indexing, IndexThread::Done), "whole, from the thread alone");
        assert_eq!(w.viewer.indexed(), length);
        w.drag_to(length, true);
        assert!(w.viewer.at_end());
        // A thread that ends short: the index stays where it got.
        let mut w = Watching::new(Box::new(open()), PathBuf::new(), None, Overlays::default(), None);
        let (send, parts) = std::sync::mpsc::channel();
        w.indexing = IndexThread::Going(Indexing::of(parts));
        send.send(open().index_part(KEYFRAME_EVERY + 20)).unwrap();
        drop(send);
        w.index_on();
        assert!(matches!(w.indexing, IndexThread::Done) && !w.whole);
        assert_eq!(w.viewer.indexed(), KEYFRAME_EVERY + 20, "what the thread made is kept");
        w.index_on();
        assert_eq!(w.viewer.indexed(), KEYFRAME_EVERY + 20, "and nothing more is indexed");
    }
}
