//! Replays (docs/design/app-ui.md §6; docs/app.md §16): the selected game's replays, newest first, a tile
//! each ([`tiles`]), with what can be done with one over its picture; the viewer; and the export.
//!
//! The list is read off the window's thread (`crate::replays`): the folder is listed again each time the screen
//! shows, each replay of the game is played out there for its score, and the tiles' stills and faces are
//! made there. A file that doesn't read, or a replay that isn't played here, is a row with its reason
//! ([`UserError`]'s sentence), never a failure of the list. No build's name is anywhere: a replay has none.
//!
//! The viewer is the library's `Viewer` ([`viewer::Watching`]): the shell makes it ready behind the two cards
//! and hands it over, and this screen shows its picture, plays its sound and has its transport. EXPORT
//! VIDEO asks what is wanted in a dialog over the list ([`exports::Asking`], docs/design/app-ui.md §2.125) and the
//! videos are made behind whatever is shown ([`exports::Exports`]), said on their tiles and in a line under them; in
//! the viewer it cuts a clip first ([`export::Clip`]), between two handles on the transport's bar. Several replays are
//! selected together by the boxes on their tiles, and exported, queued or deleted at once.
//!
//! The picture fills the window, and the viewer's controls are over it while they are wanted ([`HUD_IDLE`]).
//! A click on a tile (Enter, the pad's A) watches the one replay; the + over its picture (Q) adds it to the play queue
//! ([`Queue`], docs/design/app-ui.md §2.91, §2.92), and the ⋯ (M, the pad's north, a right click) has the rest
//! (§2.123). The queue is beside the replays while it holds something, on a phone in a sheet its button opens; it is
//! reordered there, entries are taken out of it, it is cleared, and watched from its start
//! or from an entry. The queue is what is still to watch: while it plays its head is the replay watched, which
//! leaves it once played to its end or skipped. The viewer's transport then has the queue's button with the count
//! up next, which opens a small popup of them with the queue's next (skip; N) and Autoplay next (the settings
//! remember it: [`AUTOPLAY`]), which starts the next as one ends, behind the two cards as the first was (§2.90) and
//! in the viewer still ([`next`]). A queue is the selected game's, kept while the app runs and never saved.
//!
//! The transport keeps few buttons (§2.94, §2.95): to the round's start, play or pause, the next round, and ⋯, whose
//! menu (`Shell::pick_marked`, [`viewer::MenuItem`]) has the side watched from, the builds, the
//! other side's picture (each also a key's), the playback speed (its own menu of the four; a badge by the buttons
//! says a speed other than 1×) and the export. The bar previews the battle under the pointer
//! ([`thumbnails::Thumbnails`]).

pub(crate) mod export;
mod exports;
mod next;
mod indexing;
mod queue;
mod thumbnails;
mod tiles;
mod viewer;

use nettai_ui::Control;
use super::builds::editor;
use crate::control::{ControlExt, Part};
use crate::battle::{BattleEvent, BattleStart, Play};
use crate::errors::UserError;
use crate::input::{Action, Acts, KeyPress};
use crate::lang::I18n;
use crate::nav::{Key, Rect};
use crate::builds::cast::Artist;
use crate::battle::shots::Shown;
use crate::replays::{Entry, Found, Library, Seen, Stamp};
use crate::screens::{Screen, ScreenId};
use crate::shell::{Dialog, Shell, button};
use crate::sound::Cue;
use export::Clip;
use exports::{Asking, Exports, State};
use queue::Queue;
use tiles::Tiles;
use nettai_battle::BattleResult;
use nettai_frontend::player::time_of;
use nettai_frontend::replay::{ENGINE, Info, MatchKind, Outcome};
use nettai_ui::{BattleKind, ButtonKind, DialogButton, ReplayRow, ReplaysView, VersusCard};
use i_slint_backend_winit::winit::keyboard::KeyCode;
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use crate::games::{Games, Ready};
use nettai_content_api::{ContentSeries, ContentVersion};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;
use web_time::Instant;
use viewer::{MENU, MenuItem, Watching};

/// The viewer's view: its focus is remembered apart from the list's.
const VIEWER: &str = "replays.viewer";

/// The most a search is.
const SEARCH_LENGTH: usize = 24;

/// How long the viewer's controls stay over a replay playing after the last thing the player did (a key, a pad's
/// button, the pointer moved): then they fade.
const HUD_IDLE: Duration = Duration::from_millis(2500);

/// How far Left and Right seek in the viewer, in seconds (Shift: one).
const SKIP: i32 = 5;

/// The settings' key Autoplay next is remembered by (`Settings::remembered`): "off", else it is on.
const AUTOPLAY: &str = "replays.autoplay";

/// Whether the queue's next replay starts by itself at the end of one.
fn autoplay(shell: &Shell) -> bool {
    shell.settings.remembered.get(AUTOPLAY).is_none_or(|v| v != "off")
}

/// Autoplay next on or off, remembered.
fn set_autoplay(shell: &mut Shell, on: bool) {
    if on {
        shell.settings.remembered.remove(AUTOPLAY);
    } else {
        shell.settings.remembered.insert(AUTOPLAY.into(), "off".into());
    }
    shell.save_settings();
    shell.ui().global::<ReplaysView>().set_autoplay(on);
}

/// The viewer's popup of what is up next in the queue: its scope (`Nav::open`), its rows, its width on a desktop,
/// the most entries it shows at once (more scroll), how far apart they are, and the room over and under them (the
/// heading; NEXT and Autoplay next).
const UP_NEXT: Part = Part::Upnext;
const UP_NEXT_ROW: Control = Control::UpnextRow;
const UP_NEXT_WIDTH: f32 = 312.0;
const UP_NEXT_ROWS: usize = 5;
const UP_NEXT_PITCH: f32 = 62.0;
const UP_NEXT_ROOM: f32 = 110.0;

/// How large the buttons over a tile's picture are on a desktop (replays.slint's `TileButton`).
const TILE_BUTTON: f32 = 36.0;

/// What replays chosen in the system's dialog are for, as the screen hears them (`Screen::chosen`).
const REPLAY_FILES: &str = "replays";

/// EXPORT REPLAY is apart from SHOW FILE: on the desktop, whose files are the player's to see. (On a phone and in a
/// browser the one button hands the file over.)
const SHOWS_FILES: bool = !cfg!(any(target_arch = "wasm32", target_os = "ios", target_os = "android"));

/// What a replay's menu (a right click on its row) does, and what a queue entry's does: each in its order, DELETE
/// and REMOVE last, set apart.
#[derive(Clone, Copy, PartialEq)]
enum MenuAction {
    Watch,
    AddToQueue,
    AddToStart,
    Select,
    Export,
    ShowFile,
    ExportReplay,
    Delete,
    WatchFromHere,
    MoveUp,
    MoveDown,
    Remove,
}

/// A length of time as minutes and seconds (`5:31`; with `padded`, `05:31`).
fn clock(time: Duration, padded: bool) -> String {
    let seconds = time.as_secs();
    if padded { format!("{:02}:{:02}", seconds / 60, seconds % 60) } else { format!("{}:{:02}", seconds / 60, seconds % 60) }
}

/// When a replay was played, in the player's own time: the day (`Oct 11`), the day with its year, the time of
/// day (`21:42`), the day as a file's name says it (`2026-10-11`), and what the day's replays are headed with (the day, but
/// for today and yesterday).
struct Played {
    day: String,
    full: String,
    time: String,
    file: String,
    heading: String,
}

fn played(i18n: &I18n, when: u64) -> Played {
    let Some(at) = chrono::DateTime::from_timestamp(when as i64, 0).map(|t| t.with_timezone(&chrono::Local)) else {
        return Played { day: String::new(), full: String::new(), time: String::new(), file: String::new(), heading: String::new() };
    };
    let date = at.date_naive();
    let day = i18n.day(date);
    let ago = chrono::Local::now().date_naive().signed_duration_since(date).num_days();
    Played {
        heading: if let 0 | 1 = ago { i18n.days_ago(ago as u32) } else { day.clone() },
        day,
        full: i18n.full_day(date),
        time: at.format("%H:%M").to_string(),
        file: at.format("%Y-%m-%d").to_string(),
    }
}

/// A side's player as shown: their name, or which player they were where the replay has none.
fn name(view: &ReplaysView, info: &Info, side: u8) -> String {
    match info.names[side.min(1) as usize].trim() {
        "" if side == 0 => view.get_p1().into(),
        "" => view.get_p2().into(),
        name => name.to_string(),
    }
}

/// How a set went for `side`: 1 won, 2 lost, 3 drawn, 0 not finished; and the rounds it won and lost.
fn score(outcome: &Outcome, side: u8) -> (i32, i32, i32) {
    let rounds = |of: u8| outcome.rounds.iter().filter(|w| **w == Some(of)).count() as i32;
    // (The set's result is side 0's.)
    let tone = match (outcome.result, side) {
        (Some(BattleResult::Won), 0) | (Some(BattleResult::Lost), 1) => 1,
        (Some(BattleResult::Lost), 0) | (Some(BattleResult::Won), 1) => 2,
        (Some(BattleResult::Drawn), _) => 3,
        _ => 0,
    };
    (tone, rounds(side), rounds(side ^ 1))
}

/// What the UI asks for a replay's pictures by.
fn key_of(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// A file's name, as a replay that says nothing else of itself is shown by.
fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Where a replay of the selected game plays, by its content's series (docs/design/content-deployment.md §5,
/// "Replays"): on the content the game plays; on a bundle of the store (a version the game played before, or one
/// downloaded for a replay); on a bundle the game's index lists, to be downloaded; or on none the app has or knows
/// of.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Plays {
    Here,
    Stored(PathBuf),
    Listed,
    Nowhere,
}

/// The series of the content a replay of game `game` was made on, by its head; none for one of another game or engine
/// line, or whose content's version doesn't read.
fn made_on(game: &str, head: &nettai_replay::Head) -> Option<ContentSeries> {
    head.require(ENGINE, game, &head.content).ok()?;
    Some(head.content.parse::<ContentVersion>().ok()?.series())
}

/// What came of the downloads and the indexes read again for the replays (on the window's loop), since the screen
/// last looked: that what the store or the indexes hold changed, and the series that couldn't be had.
#[derive(Default)]
struct Arrivals {
    changed: bool,
    failed: HashSet<ContentSeries>,
}

/// The other content the selected game's replays play on: where each series is, as found (kept until the store or
/// the indexes change: [`Arrivals`]); the series being downloaded and the games whose index was read again, once a
/// visit; the content asked for last (the selected replay's, made ready while it is selected); and the replay to
/// watch once that is ready.
#[derive(Default)]
struct Elsewhere {
    found: HashMap<(String, ContentSeries), Plays>,
    arrivals: Rc<RefCell<Arrivals>>,
    downloading: HashSet<ContentSeries>,
    reread: HashSet<String>,
    wanted: Option<(String, PathBuf)>,
    was_ready: bool,
    pending: Option<(PathBuf, Option<u8>)>,
}

/// A replay read, and what it plays on: its set, the side it is seen from, the match's two sides where its builds may be
/// shown, and the game as it plays it where that isn't the game's own.
struct Opened {
    game: String,
    replay: Box<nettai_frontend::replay::Replay>,
    set: nettai_match::Set,
    side: u8,
    sides: Option<Box<[nettai_match::Side; 2]>>,
    other: Option<Rc<Ready>>,
}

/// The two cards of a replay seen from `side`, whose side is at the left. (A card says who played, and nothing of what
/// they brought.)
fn cards(shell: &Shell, info: &Info, side: u8) -> [VersusCard; 2] {
    let ui = shell.ui();
    let view = ui.global::<ReplaysView>();
    [side, side ^ 1].map(|of| VersusCard { role: if of == 0 { view.get_p1() } else { view.get_p2() }, name: info.names[of as usize].as_str().into(), ..VersusCard::default() })
}

/// Why a replay can't be watched now: its content (a bundle of the store, of a game) is to be read, or to be downloaded;
/// or it can't be at all.
enum Unopened {
    Waits(String, PathBuf),
    Listed(String, ContentSeries),
    Failed(UserError),
    NoGame,
}

#[derive(Default)]
pub struct Replays {
    library: Library,
    /// The other content replays play on.
    elsewhere: Elsewhere,
    /// The game as the replay being made ready plays it, where it isn't the game's own (other content of it).
    opening_ready: Option<Rc<Ready>>,
    /// The files listed, as places in the library's entries, in the list's order.
    rows: Vec<usize>,
    model: Rc<VecModel<ReplayRow>>,
    online_only: bool,
    search: String,
    /// The replay shown beside the list.
    selected: Option<PathBuf>,
    /// The replay just imported: selected once the folder is found to hold it; and what was wrong with a file that came
    /// with it, said once the focus is on it (a dialog open before would have it go back to where it was).
    imported: Option<PathBuf>,
    refused: Option<UserError>,
    /// It was found, and the list is to show it.
    arrived: bool,
    /// Why each file that isn't played isn't: found (and written to the log) once.
    reasons: HashMap<(PathBuf, Stamp), UserError>,
    tiles: Rc<RefCell<Tiles>>,
    watching: Option<Watching>,
    /// Whether the other console's picture was on over the last replay's: the next one watched has it too, while the
    /// app runs. Off at first.
    inset_on: bool,
    /// The replay being made ready to watch (the two cards show), and its two sides where its builds may be
    /// shown (the match's setups were open).
    opening: Option<PathBuf>,
    sides: Option<Box<[nettai_match::Side; 2]>>,
    /// The viewer's clip mode, while it is in it.
    clip: Option<Clip>,
    /// A phone: the queue's sheet is open.
    sheet: bool,
    /// The export's dialog is open, set so; and the videos being made, and those made since the list was last left.
    asking: Option<Asking>,
    exports: Exports,
    /// The replays selected together; and one a finger is held on, which selected it (letting go isn't a tap on it).
    picks: HashSet<PathBuf>,
    held: bool,
    /// `NETTAI_REPLAY` was answered; its game was selected for it.
    started: bool,
    env_game_asked: bool,
    /// The app is kept awake for this screen (`Shell::stay_awake`): a replay plays, or a video is being made.
    awake: bool,
    /// The focus is in the queue: the keys are for it.
    in_queue: bool,
    /// Each game's play queue, while the app runs; the selected game's rows (each entry's: a missing one's says
    /// so), and the entry chosen.
    queues: HashMap<String, Queue>,
    queue_rows: Vec<ReplayRow>,
    queue_model: Rc<VecModel<ReplayRow>>,
    queue_chosen: usize,
    /// The viewer plays the queue: it has the queue's next, its count and Autoplay next.
    queued: bool,
    /// The replay watched is still the queue's head: it hasn't been played to its end (when it leaves the queue).
    current: bool,
    /// The viewer's popup of what is up next is open.
    up_next: bool,
    /// The queue's next, made ready beside the replay watched; and whether that one is done with, the next to take its
    /// place as soon as it is ready.
    next: Option<next::Next>,
    moving: bool,
    /// The speed the queue's next replay starts at, the last one's, and whether its controls are hidden, as the last
    /// one's were.
    carried: Option<(i32, bool)>,
    /// Whether the viewer's controls are shown, as the view was last told; and when a replay began, which shows
    /// them as an input does.
    hud: Option<bool>,
    woke: Option<Instant>,
}

/// The queue is beside the replays (a phone has it in a sheet).
fn docked(shell: &Shell) -> bool {
    !shell.scale.phone && !shell.scale.sideways
}

impl Replays {
    /// The selected replay.
    fn selected(&self) -> Option<&Entry> {
        let path = self.selected.as_ref()?;
        self.library.entries.iter().find(|e| e.path == *path)
    }

    /// The row of the replay at `path`.
    fn row_of(&self, path: &Path) -> Option<usize> {
        self.rows.iter().position(|&i| self.library.entries[i].path == *path)
    }

    /// The selected replay's row, and what it says.
    fn selected_row(&self) -> Option<(usize, ReplayRow)> {
        let at = self.row_of(self.selected.as_ref()?)?;
        Some((at, self.model.row_data(at)?))
    }

    /// Whether the selected replay plays: its row says no reason it doesn't. (Content it needs that isn't ready is
    /// waited for once it is asked to be watched.)
    fn playable(&self) -> bool {
        self.selected_row().is_some_and(|(_, row)| row.reason.is_empty())
    }

    fn set_in_queue(&mut self, shell: &Shell, on: bool) {
        self.in_queue = on;
        shell.ui().global::<ReplaysView>().set_in_queue(on);
    }

    /// Whether each entry of the queue plays (its row says no reason it doesn't).
    fn plays(&self) -> Vec<bool> {
        self.queue_rows.iter().map(|r| r.reason.is_empty()).collect()
    }

    /// The selected game's queue, made where it has none, to be changed.
    fn queue_mut(&mut self, shell: &Shell) -> Option<&mut Queue> {
        let game = shell.game()?.to_string();
        Some(self.queues.entry(game).or_default())
    }

    /// The selected game's queue, if it has one.
    fn queue(&self, shell: &Shell) -> Option<&Queue> {
        self.queues.get(shell.game()?)
    }

    /// Where a replay of game `game` made on content of series `made` plays, the game's own content being of series `here`.
    /// One the app has nowhere and its index as last read doesn't list has the index read again, once a visit.
    fn plays_on(&mut self, games: &Games, game: &str, here: ContentSeries, made: ContentSeries) -> Plays {
        if made == here {
            return Plays::Here;
        }
        if let Some(found) = self.elsewhere.found.get(&(game.to_string(), made)) {
            return match found {
                Plays::Stored(dir) if games.other_failed(dir) => Plays::Nowhere,
                found => found.clone(),
            };
        }
        let found = if self.elsewhere.arrivals.borrow().failed.contains(&made) {
            Plays::Nowhere
        } else if let Some(stored) = crate::contents::find(game, made) {
            Plays::Stored(stored.dir)
        } else if crate::contents::published(game, made).is_some() {
            Plays::Listed
        } else {
            self.reread(game);
            Plays::Nowhere
        };
        self.elsewhere.found.insert((game.to_string(), made), found.clone());
        found
    }

    /// Read game `game`'s index again (once a visit), on the window's loop: it may list content its index as last
    /// read didn't.
    fn reread(&mut self, game: &str) {
        if !self.elsewhere.reread.insert(game.to_string()) {
            return;
        }
        let (arrivals, game) = (self.elsewhere.arrivals.clone(), game.to_string());
        let started = slint::spawn_local(async move {
            match crate::contents::fetch_catalog().await.and(Ok(())) {
                Ok(()) => match crate::contents::fetch_index(&game).await {
                    Ok(_) => arrivals.borrow_mut().changed = true,
                    Err(why) => crate::errors::log(&format!("reading {game}'s index for a replay's content"), &why),
                },
                Err(why) => crate::errors::log(&format!("reading the catalog for {game}'s replays"), &why),
            }
        });
        if let Err(why) = started {
            crate::errors::log("reading an index for a replay's content", &why);
        }
    }

    /// Download game `game`'s content of series `made` (listed by its index), once, on the window's loop.
    fn download(&mut self, game: &str, made: ContentSeries) {
        if !self.elsewhere.downloading.insert(made) {
            return;
        }
        let (arrivals, game) = (self.elsewhere.arrivals.clone(), game.to_string());
        let started = slint::spawn_local(async move {
            let doing = format!("downloading {game}'s content for a replay");
            match crate::contents::fetch_series(&game, made).await {
                Ok(Some(_)) => arrivals.borrow_mut().changed = true,
                Ok(None) => {
                    crate::errors::log(&doing, &format_args!("no bundle of the line is {made}.x"));
                    arrivals.borrow_mut().failed.insert(made);
                }
                Err(why) => {
                    crate::errors::log(&doing, &why);
                    arrivals.borrow_mut().failed.insert(made);
                }
            }
            arrivals.borrow_mut().changed = true;
        });
        if let Err(why) = started {
            crate::errors::log("downloading a replay's content", &why);
            self.elsewhere.arrivals.borrow_mut().failed.insert(made);
        }
    }

    /// The game as replay `entry` plays it: the game's own (`ready`, whose content is of series `here`), or content
    /// of the series it was made on, once that is ready. None: it isn't, or doesn't play here.
    fn ready_for(&mut self, games: &Games, game: &str, ready: &Rc<Ready>, here: ContentSeries, entry: &Entry) -> Option<Rc<Ready>> {
        let made = made_on(game, &entry.read.as_ref().ok()?.head)?;
        match self.plays_on(games, game, here, made) {
            Plays::Here => Some(ready.clone()),
            Plays::Stored(dir) => games.other_ready(&dir),
            Plays::Listed | Plays::Nowhere => None,
        }
    }

    /// The content replay `entry` was made on is asked for while it is selected, where it isn't the game's own:
    /// downloaded (where its index lists it), then made ready ([`Replays::follow_elsewhere`]).
    fn ask_for_content(&mut self, games: &Games, game: &str, here: ContentSeries, entry: &Entry) {
        let Some(made) = entry.read.as_ref().ok().and_then(|s| made_on(game, &s.head)) else {
            return;
        };
        match self.plays_on(games, game, here, made) {
            Plays::Stored(dir) => {
                if self.elsewhere.wanted.as_ref().is_none_or(|(_, wanted)| *wanted != dir) {
                    self.elsewhere.was_ready = games.other_ready(&dir).is_some();
                }
                self.elsewhere.wanted = Some((game.to_string(), dir));
            }
            Plays::Listed => self.download(game, made),
            Plays::Here | Plays::Nowhere => {}
        }
    }

    /// Each frame: what the downloads and indexes read again brought (the list made again with it); the content
    /// asked for made ready a stretch at a time, and, once it is, the selected replay shown with it and the replay
    /// waiting to be watched watched.
    fn follow_elsewhere(&mut self, shell: &mut Shell, listing: bool) {
        if std::mem::take(&mut self.elsewhere.arrivals.borrow_mut().changed) {
            self.elsewhere.found.clear();
            self.reasons.retain(|_, why| *why != UserError::ReplayContentMissing);
            if listing {
                self.fill(shell);
            }
        }
        let Some((game, dir)) = self.elsewhere.wanted.clone() else { return };
        let lang = shell.i18n.code;
        shell.games.want_other(&game, &dir, lang);
        let ready = shell.games.other_ready(&dir).is_some() || shell.games.other_failed(&dir);
        if ready && !self.elsewhere.was_ready {
            if listing {
                self.fill(shell);
            }
            if let Some((path, side)) = self.elsewhere.pending.take() {
                self.watch(shell, &path, side);
            }
        }
        self.elsewhere.was_ready = ready;
    }

    /// Why `entry` isn't played on game `game`, whose content is of series `here`, if it isn't, as far as is known.
    fn reason(&mut self, games: &Games, game: &str, entry: &Entry, here: ContentSeries) -> Option<UserError> {
        let key = (entry.path.clone(), entry.stamp);
        if let Some(known) = self.reasons.get(&key) {
            return Some(known.clone());
        }
        let doing = format!("listing {}", entry.path.display());
        let why = match &entry.read {
            Err(e) => UserError::of_replay_read(&doing, e),
            // (The game and the engine's line are the replay's to match; the content is the one it was made on,
            // wherever that is.)
            Ok(s) => match s.head.require(ENGINE, game, &s.head.content) {
                Err(differs) => {
                    crate::errors::log(&doing, &differs);
                    UserError::ReplayVersion
                }
                Ok(()) => {
                    // (Content not to be had now may be later: not kept.)
                    if made_on(game, &s.head).is_none_or(|made| self.plays_on(games, game, here, made) == Plays::Nowhere) {
                        return Some(UserError::ReplayContentMissing);
                    }
                    match self.library.played(entry) {
                        Some(Err(refused)) => UserError::of_refusal(&doing, refused),
                        // (One that plays another battle than it recorded was made by another build of this version.)
                        Some(Ok(Seen { outcome: Outcome { diverged: Some(differs), .. }, .. })) => {
                            crate::errors::log(&doing, differs);
                            UserError::ReplayVersion
                        }
                        _ => return None,
                    }
                }
            },
        };
        self.reasons.insert(key, why.clone());
        Some(why)
    }

    /// A row of the list.
    fn row(&mut self, shell: &Shell, game: &str, entry: &Entry, here: ContentSeries) -> ReplayRow {
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        let when = played(&shell.i18n, entry.when);
        let file = key_of(&entry.path);
        let mut row = ReplayRow { day: when.day.into(), time: when.time.into(), file: file.as_str().into(), ..ReplayRow::default() };
        if let Some(why) = self.reason(&shell.games, game, entry, here) {
            row.reason = why.line(&ui).into();
            return row;
        }
        let Ok(s) = &entry.read else { return row };
        row.opponent = name(&view, &s.info, s.info.side ^ 1).into();
        row.length = clock(time_of(s.ticks as u64), false).into();
        if let Some(Ok(seen)) = self.library.played(entry) {
            self.tiles.borrow_mut().played(&file, seen, s.info.side);
            let (tone, won, lost) = score(&seen.outcome, s.info.side);
            row.tone = tone;
            row.rounds = format!("{won}–{lost}").into();
            row.score = if tone == 0 { row.rounds.clone() } else { view.invoke_score(tone, won, lost) };
        }
        row
    }

    /// The list, from what the folder was last found to hold: the selected game's replays, filtered, with the
    /// selected one marked. Each is played out for its score, if it wasn't.
    fn fill(&mut self, shell: &mut Shell) {
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        let ready = shell.ready();
        view.set_listed(self.library.listed && ready.is_some());
        let entries = std::mem::take(&mut self.library.entries);
        self.rows.clear();
        let mut rows = Vec::new();
        if let Some((game, ready)) = &ready {
            let here = ready.content().series();
            // The game's replays: those whose head names it. (A file whose head doesn't read names no game: it is
            // listed with every one.)
            let of_game: Vec<usize> = (0..entries.len()).filter(|&i| entries[i].game.as_ref().is_none_or(|g| g == game)).collect();
            let kind = |i: usize| entries[i].read.as_ref().ok().map(|s| s.info.kind);
            let kinds = of_game.iter().any(|&i| kind(i) == Some(MatchKind::Online)) && of_game.iter().any(|&i| kind(i) == Some(MatchKind::Offline));
            self.online_only &= kinds;
            view.set_kinds(kinds);
            view.set_kind(self.online_only as i32);
            view.set_count(of_game.len() as i32);
            let needle = self.search.trim().to_lowercase();
            let mut headed: Option<String> = None;
            for i in of_game {
                let entry = &entries[i];
                let shown = match &entry.read {
                    Ok(s) => (!self.online_only || s.info.kind == MatchKind::Online) && (needle.is_empty() || name(&view, &s.info, s.info.side ^ 1).to_lowercase().contains(&needle)),
                    Err(_) => !self.online_only && needle.is_empty(),
                };
                if !shown {
                    continue;
                }
                if let Some(on) = self.ready_for(&shell.games, game, ready, here, entry) {
                    self.library.play(entry, on.content(), on.content().hash().0);
                }
                let mut row = self.row(shell, game, entry, here);
                let heading = played(&shell.i18n, entry.when).heading;
                if headed.as_ref() != Some(&heading) {
                    row.heading = heading.as_str().into();
                    headed = Some(heading);
                }
                rows.push(row);
                self.rows.push(i);
            }
        } else {
            view.set_kinds(false);
            view.set_count(0);
        }
        self.library.entries = entries;
        self.model.set_vec(rows);
        view.set_rows(ModelRc::from(self.model.clone()));
        // (One just imported, once it is listed.)
        let arrived = self.imported.take_if(|path| self.rows.iter().any(|&i| self.library.entries[i].path == *path));
        let came = arrived.is_some();
        self.arrived |= came;
        self.selected = arrived.or(self.selected.take());
        // The selected replay: the one it was, if it is still listed, else the first.
        let chosen = self.selected.as_ref().and_then(|path| self.rows.iter().position(|&i| self.library.entries[i].path == *path)).or((!self.rows.is_empty()).then_some(0));
        self.selected = chosen.map(|at| self.library.entries[self.rows[at]].path.clone());
        view.set_chosen(chosen.map_or(-1, |at| at as i32));
        // (The cursor stays on it, wherever its row went.)
        if let (Some(at), Some(focus)) = (chosen, shell.nav.focused())
            && (came || focus.id == Control::List)
            && (focus.id, focus.index) != (Control::List, at as i32)
        {
            shell.nav.focus(Control::List, at as i32);
        }
        self.picks.retain(|path| self.rows.iter().any(|&i| self.library.entries[i].path == *path));
        self.show_picks(shell);
        self.show_exports(shell);
        self.fill_queue(shell);
        self.show_selected(shell);
    }

    /// The selected game's queue, from what the folder was last found to hold: a row for each entry (one whose
    /// file is gone says it is missing), the one chosen kept where it is. Each is played out for its score, if it
    /// wasn't.
    fn fill_queue(&mut self, shell: &mut Shell) {
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        let ready = shell.ready();
        let paths = self.queue(shell).map(|q| q.paths.clone()).unwrap_or_default();
        let mut rows = Vec::new();
        if let Some((game, ready)) = &ready {
            let here = ready.content().series();
            for path in &paths {
                match self.library.entries.iter().find(|e| e.path == *path).cloned() {
                    Some(entry) => {
                        if let Some(on) = self.ready_for(&shell.games, game, ready, here, &entry) {
                            self.library.play(&entry, on.content(), on.content().hash().0);
                        }
                        rows.push(self.row(shell, game, &entry, here));
                    }
                    None => rows.push(ReplayRow { reason: view.invoke_missing(file_name(path).into()), ..ReplayRow::default() }),
                }
            }
        }
        // (How long those of it that play are together.)
        view.set_queue_total(self.long(&paths).into());
        self.queue_rows = rows.clone();
        self.queue_model.set_vec(rows);
        view.set_queue(ModelRc::from(self.queue_model.clone()));
        self.queue_chosen = self.queue_chosen.min(paths.len().saturating_sub(1));
        view.set_queue_chosen(if paths.is_empty() { -1 } else { self.queue_chosen as i32 });
    }

    /// How long the replays at `paths` that play are together.
    fn long(&self, paths: &[PathBuf]) -> String {
        let ticks = paths.iter().filter_map(|path| self.library.entries.iter().find(|e| e.path == *path)?.read.as_ref().ok()).map(|s| s.ticks as u64).sum();
        clock(time_of(ticks), false)
    }

    /// The focus on the replays' tiles, on the selected one.
    fn to_list(&mut self, shell: &mut Shell) {
        self.set_in_queue(shell, false);
        let at = self.selected.as_ref().and_then(|path| self.row_of(path)).unwrap_or(0);
        shell.nav.focus(Control::List, at as i32);
    }

    /// The selected replay is another: its still is waited for, and the content it was made on, where it isn't the
    /// game's own, is made ready while it is selected.
    fn show_selected(&mut self, shell: &mut Shell) {
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        let (Some(entry), Some((game, ready))) = (self.selected().cloned(), shell.ready()) else { return view.set_file(Default::default()) };
        let here = ready.content().series();
        let plays = self.reason(&shell.games, &game, &entry, here).is_none();
        if plays {
            self.ask_for_content(&shell.games, &game, here, &entry);
        }
        view.set_file(if plays { key_of(&entry.path).into() } else { Default::default() });
    }

    /// The pictures the tiles in view asked for since the last frame, asked of the thread: a still once its replay was
    /// played out (it asks again then).
    fn ask_pictures(&mut self, shell: &Shell) {
        let Some((game, ready)) = shell.ready() else { return };
        let look = format!("{game} {} {:?}", shell.i18n.code, shell.settings.style());
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        if self.tiles.borrow_mut().look(look, shell.redrawn_chips()) {
            // (Whose faces they are, said again.)
            for entry in &self.library.entries {
                if let (Ok(s), Some(Ok(seen))) = (&entry.read, self.library.played(entry)) {
                    self.tiles.borrow_mut().played(&key_of(&entry.path), seen, s.info.side);
                }
            }
            self.pictures_changed(&view);
        }
        view.set_still(self.tiles.borrow().has(&view.get_file()));
        let (stills, faces) = self.tiles.borrow_mut().wanted();
        if stills.is_empty() && faces.is_empty() {
            return;
        }
        let here = ready.content().series();
        let find = |entries: &[Entry], file: &str| entries.iter().find(|e| key_of(&e.path) == *file).cloned();
        for file in stills {
            let Some(entry) = find(&self.library.entries, &file) else { continue };
            let (Ok(s), Some(Ok(seen))) = (&entry.read, self.library.played(&entry)) else { continue };
            let moment = seen.moment;
            let Some(on) = self.ready_for(&shell.games, &game, &ready, here, &entry) else { continue };
            self.library.still(&entry, s.info.side, moment, Shown::of(shell, &game, &on), shell.i18n.code);
            self.tiles.borrow_mut().asked(file);
        }
        let Some(kit) = crate::builds::kit_of(&game, &ready) else { return };
        for (of, file) in faces {
            let Some(entry) = find(&self.library.entries, &file) else { continue };
            let Some(on) = self.ready_for(&shell.games, &game, &ready, here, &entry) else { continue };
            let with = Artist { portraits: kit.pictures.artist().portraits.clone(), graphics: std::sync::Arc::new(on.loaded.graphics.game_graphics()), content: on.content().clone() };
            self.library.face(of.clone(), with);
            self.tiles.borrow_mut().asked_face(of);
        }
    }

    /// The tiles ask for their pictures again.
    fn pictures_changed(&self, view: &ReplaysView) {
        let turn = self.tiles.borrow_mut().next();
        view.set_pictures(turn);
    }

    /// What the thread found since the last frame.
    fn take_found(&mut self, shell: &mut Shell, shown: bool) {
        let found = self.library.poll();
        if found.is_empty() {
            return;
        }
        let listing = shown && self.watching.is_none();
        let (mut refill, mut pictures, mut played) = (false, false, Vec::new());
        for found in found {
            match found {
                Found::Listed => refill = true,
                Found::Played(path) => played.push(path),
                Found::Still(path, picture) => {
                    self.tiles.borrow_mut().made(key_of(&path), picture);
                    pictures = true;
                }
                Found::Face(of, picture) => {
                    self.tiles.borrow_mut().made_face(of, picture);
                    pictures = true;
                }
            }
        }
        if refill && listing {
            self.fill(shell);
        } else if listing {
            for path in &played {
                self.fill_row(shell, path);
            }
            // (The queue's rows of those played out too.)
            if played.iter().any(|path| self.queue(shell).is_some_and(|q| q.paths.contains(path))) {
                self.fill_queue(shell);
            }
        }
        if pictures || !played.is_empty() {
            self.pictures_changed(&shell.ui().global::<ReplaysView>());
        }
    }

    /// The row of the replay at `path` again (it was played out).
    fn fill_row(&mut self, shell: &mut Shell, path: &Path) {
        let Some((game, ready)) = shell.ready() else { return };
        let Some(at) = self.row_of(path) else { return };
        let entry = self.library.entries[self.rows[at]].clone();
        let here = ready.content().series();
        let mut row = self.row(shell, &game, &entry, here);
        row.heading = self.model.row_data(at).unwrap_or_default().heading;
        row.picked = self.picks.contains(path);
        self.model.set_row_data(at, row);
        self.show_exports(shell);
        if self.selected.as_deref() == Some(path) {
            self.show_selected(shell);
        }
    }

    /// Watch the replay at `path` from `side`'s console (none: its recorder's): the two cards while it is made
    /// ready, then the viewer (`BattleEvent::Watching`).
    fn watch(&mut self, shell: &mut Shell, path: &Path, side: Option<u8>) {
        let Opened { game, replay, set, side, sides, other } = match self.open(shell, path, side) {
            Ok(opened) => opened,
            Err(Unopened::Waits(game, dir)) => {
                self.elsewhere.wanted = Some((game, dir));
                self.elsewhere.was_ready = false;
                self.elsewhere.pending = Some((path.to_path_buf(), side));
                return;
            }
            Err(Unopened::Listed(game, made)) => {
                self.download(&game, made);
                self.elsewhere.pending = Some((path.to_path_buf(), side));
                return;
            }
            Err(Unopened::Failed(error)) => return shell.fail(error),
            Err(Unopened::NoGame) => return,
        };
        self.sides = sides;
        let cards = cards(shell, &replay.info, side);
        self.close_sheet(shell);
        self.opening = Some(path.to_path_buf());
        self.opening_ready = other.clone();
        shell.start_battle(BattleStart {
            owner: ScreenId::Replays,
            kind: BattleKind::Replay,
            game,
            ready: other,
            set,
            play: Play::Watch(replay, Some(side)),
            viewer: side,
            recorder: None,
            cards: Some(cards),
            music: crate::battle::BattleMusic::Background,
            gate: None,
        });
    }

    /// The replay at `path` read, on what it plays on: the game's own content, else the content it was made on, once that
    /// is ready. Seen from `side`; none: the side that recorded it.
    fn open(&mut self, shell: &Shell, path: &Path, side: Option<u8>) -> Result<Opened, Unopened> {
        let (game, ready) = shell.ready().ok_or(Unopened::NoGame)?;
        let doing = format!("opening {}", path.display());
        let replay = crate::replays::read(path).map_err(|why| Unopened::Failed(UserError::of_replay_read(&doing, &why)))?;
        let here = ready.content().series();
        let made = made_on(&game, &replay.head).ok_or(Unopened::Failed(UserError::ReplayContentMissing))?;
        let (ready, other) = match self.plays_on(&shell.games, &game, here, made) {
            Plays::Here => (ready, None),
            Plays::Stored(dir) => match shell.games.other_ready(&dir) {
                Some(other) => (other.clone(), Some(other)),
                None => return Err(Unopened::Waits(game, dir)),
            },
            Plays::Listed => return Err(Unopened::Listed(game, made)),
            Plays::Nowhere => return Err(Unopened::Failed(UserError::ReplayContentMissing)),
        };
        // (Its set is started to be checked: an engine that stops there is a failure, not a crash.)
        let set = match nettai_frontend::session::in_engine(|| nettai_frontend::replay::set_of(ready.content(), &replay)) {
            Ok(Ok(set)) => set,
            Ok(Err(refused)) => return Err(Unopened::Failed(UserError::of_refusal(&doing, &refused))),
            Err(panic) => {
                crate::errors::log(&doing, &format_args!("the engine stopped starting its set: {}", nettai_frontend::session::panic_message(panic.as_ref())));
                return Err(Unopened::Failed(UserError::Other));
            }
        };
        let side = side.unwrap_or(replay.info.side).min(1);
        // (The sides of a match whose setups weren't open aren't kept at all.)
        let sides = replay.info.open_setups.then(|| nettai_match::binary::read_match(ready.content(), &replay.match_bytes).ok()).flatten().map(|m| Box::new(m.sides));
        Ok(Opened { game, replay: Box::new(replay), set, side, sides, other })
    }

    /// The replay at `path` watched from the list, the viewer left: behind the two cards.
    fn watch_anew(&mut self, shell: &mut Shell, path: &Path) {
        self.stop_watching(shell);
        self.watch(shell, path, None);
    }

    /// The replay `watching` is of in the viewer, from its start.
    fn begin(&mut self, shell: &mut Shell, mut watching: Watching) {
        self.moving = false;
        let (speed, hidden) = self.carried.take().unzip();
        if let Some(speed) = speed {
            watching.set_speed(speed);
        }
        if let Some(mut before) = self.watching.replace(watching) {
            before.hide_deck(shell);
        }
        self.woke = (hidden != Some(true)).then(Instant::now);
        // (`show` sets the viewer's view.)
        shell.refresh();
    }

    /// Leave the viewer for the list.
    fn stop_watching(&mut self, shell: &mut Shell) {
        let Some(mut w) = self.watching.take() else { return };
        w.hide_deck(shell);
        if std::mem::take(&mut self.moving) {
            shell.drop_cards(false);
        }
        self.next = None;
        let played = w.path().to_path_buf();
        self.leave_clip(shell);
        self.close_up_next(shell);
        self.inset_on = w.inset_on();
        shell.lock_game(false);
        viewer::unwatch(shell);
        shell.ui().global::<ReplaysView>().set_builds_shown(false);
        shell.nav.enter(ScreenId::Replays.name(), self.main());
        // (The replay played is the one selected, the cursor on its row, where it is listed: the user, "when exiting
        // a replay, it should highlight the replay that was played instead of moving the cursor to the start".)
        self.selected = Some(played);
        self.fill(shell);
        if let Some(at) = self.selected.as_ref().and_then(|path| self.row_of(path)) {
            shell.nav.focus(Control::List, at as i32);
        }
    }

    /// Watch the queue from its entry `from` on: the first of them that plays (none: refused), the ones before it
    /// passed and out of the queue. The queue's rows are as the list last made them.
    fn watch_queue(&mut self, shell: &mut Shell, from: usize) {
        let plays = self.plays();
        let Some(path) = self.queue_mut(shell).and_then(|q| q.start(from, &plays)) else { return shell.sound.play(Cue::Refused) };
        self.queue_chosen = 0;
        self.fill_queue(shell);
        self.queued = true;
        self.current = true;
        self.watch(shell, &path, None);
    }

    /// While the queue plays: its entry `from` (counted from its head, the replay watched while it is still there)
    /// on, the first that plays, the ones before it out of the queue (the replay watched among them: it is done);
    /// none that plays: refused. The replay watched is left (its speed and what is on over its picture go on to the
    /// next), and the next is made ready behind the two cards. Back while they show goes to the list.
    fn play_from(&mut self, shell: &mut Shell, from: usize) {
        let plays = self.plays();
        let queued = self.queued;
        let Some(path) = self.queue_mut(shell).filter(|_| queued).and_then(|q| q.start(from, &plays)) else { return shell.sound.play(Cue::Refused) };
        self.close_up_next(shell);
        let hidden = !shell.ui().global::<ReplaysView>().get_hud();
        self.carried = self.watching.as_ref().map(|w| (w.speed(), hidden));
        self.leave_clip(shell);
        self.queue_chosen = 0;
        self.current = true;
        self.fill_queue(shell);
        self.make_next(shell, &path);
        if self.next.as_ref().is_some_and(next::Next::comes) {
            // (The one before it stands where it is until the cards are up.)
            self.moving = true;
            if let Some(w) = &mut self.watching {
                w.pause();
            }
        } else {
            self.watch_anew(shell, &path);
        }
    }

    /// The queue's next (the replay watched skipped, if it is still the head): refused where none plays after it,
    /// or where the queue isn't playing.
    fn next_in_queue(&mut self, shell: &mut Shell) {
        self.play_from(shell, self.current as usize);
    }

    /// The replay watched was played to its end: it leaves the queue (once).
    fn played_out(&mut self, shell: &mut Shell) {
        if !std::mem::take(&mut self.current) {
            return;
        }
        if let Some(queue) = self.queue_mut(shell) {
            queue.done();
        }
        self.fill_queue(shell);
        self.show_queue(shell);
    }

    /// The queue, in the viewer, while it plays: the entries up next (after the replay watched while it is the
    /// head), whether one of them plays, and Autoplay next.
    fn show_queue(&mut self, shell: &mut Shell) {
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        let skip = self.current as usize;
        let rows = if self.queued { self.queue_rows.get(skip..).unwrap_or_default().to_vec() } else { Vec::new() };
        view.set_queued(self.queued);
        view.set_has_next(self.queued && Queue::first_from(skip, &self.plays()).is_some());
        view.set_up_next(ModelRc::new(VecModel::from(rows)));
        let total = self.queue(shell).map(|q| self.long(q.paths.get(skip..).unwrap_or_default()));
        view.set_up_next_total(total.unwrap_or_default().into());
        view.set_autoplay(autoplay(shell));
        self.hud = None;
    }

    /// Open the popup of what is up next by the queue's button, or close it (the button again).
    fn toggle_up_next(&mut self, shell: &mut Shell) {
        if self.up_next {
            return self.close_up_next(shell);
        }
        if !self.queued {
            return shell.sound.play(Cue::Refused);
        }
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        let count = view.get_up_next().row_count();
        // (Above the button where there is room, else under it; at its right edge on a desktop, across a phone.)
        // (In the room the screens have, as the list is laid out in it.)
        let room = shell.room();
        let (by, window) = (shell.rect_of(&Key::new(Control::UpNext, 0)).within(&room), slint::LogicalSize::new(room.w, room.h));
        let width = if shell.scale.phone { window.width - 32.0 } else { UP_NEXT_WIDTH };
        // (A phone held sideways is short: as many rows as there is room for over the button.)
        let most = if shell.scale.sideways { (((by.y - 14.0 - UP_NEXT_ROOM) / UP_NEXT_PITCH).floor().max(1.0) as usize).min(UP_NEXT_ROWS) } else { UP_NEXT_ROWS };
        let rows = count.clamp(1, most);
        let height = UP_NEXT_ROOM + rows as f32 * UP_NEXT_PITCH;
        let y = if by.y - 6.0 - height >= 8.0 { by.y - 6.0 - height } else { by.bottom() + 6.0 };
        let x = if shell.scale.phone { 16.0 } else { (by.right() - width).clamp(8.0, (window.width - width - 8.0).max(8.0)) };
        view.set_up_next_x(x);
        view.set_up_next_y(y);
        view.set_up_next_width(width);
        view.set_up_next_rows(rows as i32);
        view.set_up_next_open(true);
        self.up_next = true;
        // (On its first row; with none, on NEXT, or where no replay plays after this one, on Autoplay next.)
        let first = if count > 0 {
            UP_NEXT_ROW
        } else if view.get_has_next() {
            Control::UpnextNext
        } else {
            Control::UpnextAutoplay
        };
        shell.nav.open(UP_NEXT, Key::new(first, 0));
    }

    fn close_up_next(&mut self, shell: &mut Shell) {
        if std::mem::take(&mut self.up_next) {
            shell.nav.close(UP_NEXT);
            shell.ui().global::<ReplaysView>().set_up_next_open(false);
        }
    }

    /// The selected replay added to the queue: at its end, or (`first`) at its start, what plays next. Its
    /// opponent's name flies from `from` (its row) to its place in the queue, or on a phone to the queue's button.
    fn enqueue(&mut self, shell: &mut Shell, first: bool) {
        let Some((at, row)) = self.selected_row().filter(|(_, row)| row.reason.is_empty()) else { return shell.sound.play(Cue::Refused) };
        let path = self.library.entries[self.rows[at]].path.clone();
        let Some(queue) = self.queue_mut(shell) else { return };
        if first {
            queue.add_first(&path);
        } else {
            queue.add(&path);
        }
        self.fill_queue(shell);
        shell.sound.play(Cue::Pick);
        let to = match docked(shell) {
            // (One past those in view: to the last of them.)
            true => (Control::Queue, if first { 0 } else { self.queue_rows.len().clamp(1, 8) as i32 - 1 }),
            false => (Control::QueueOpen, 0),
        };
        shell.fly((Control::List, at as i32), to, slint::Image::default(), &row.opponent);
    }

    /// The queue's chosen entry moved up (`by` -1) or down (refused at an end); the cursor goes with it where it
    /// was on the queue.
    fn move_entry(&mut self, shell: &mut Shell, by: i32) {
        let chosen = self.queue_chosen;
        match self.queue_mut(shell).and_then(|q| q.shift(chosen, by)) {
            Some(to) => {
                self.queue_chosen = to;
                self.fill_queue(shell);
                if shell.nav.focused().is_some_and(|k| k.id == Control::Queue) {
                    shell.nav.focus(Control::Queue, to as i32);
                }
            }
            None => shell.sound.play(Cue::Refused),
        }
    }

    /// Entry `from` of the queue let go at `at` (as `Drag` says it): moved to the place under it.
    fn drop_entry(&mut self, shell: &mut Shell, from: usize, at: i32) {
        let to = self.landing(shell, at).filter(|&to| to != from);
        if let Some(to) = to
            && self.queue_mut(shell).is_some_and(|q| q.shift_to(from, to))
        {
            self.queue_chosen = to;
            self.fill_queue(shell);
            shell.sound.play(Cue::Pick);
            shell.nav.focus(Control::Queue, to as i32);
        }
    }

    /// The queue's place under a dragged entry; past the last, the last.
    fn landing(&self, shell: &Shell, at: i32) -> Option<usize> {
        let last = self.queue_rows.len().checked_sub(1)?;
        shell.nav.registry().borrow().row_under(Control::Queue, editor::pointer_at(at)).map(|row| row.min(last))
    }

    /// The queue's chosen entry taken out: the one after it takes its place.
    fn remove_entry(&mut self, shell: &mut Shell) {
        let chosen = self.queue_chosen;
        let Some(queue) = self.queue_mut(shell).filter(|q| chosen < q.paths.len()) else { return shell.sound.play(Cue::Refused) };
        queue.remove(chosen);
        let empty = queue.paths.is_empty();
        self.fill_queue(shell);
        if empty {
            self.close_sheet(shell);
            self.to_list(shell);
        } else if shell.nav.focused().is_some_and(|k| k.id == Control::Queue) {
            shell.nav.focus(Control::Queue, self.queue_chosen as i32);
        }
    }

    /// Ask whether to clear the queue: once, Cancel focused.
    fn ask_clear(&mut self, shell: &mut Shell) {
        let count = self.queue(shell).map_or(0, |q| q.paths.len());
        if count == 0 {
            return shell.sound.play(Cue::Refused);
        }
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        shell.ask(Dialog {
            tag: "clear",
            title: view.get_clear_title().into(),
            message: view.invoke_replay_count(count as i32).into(),
            buttons: vec![button(&view.get_cancel(), ButtonKind::Plain), DialogButton { text: view.get_clear(), kind: ButtonKind::Plain, danger: true }],
            focus: 0,
            cancel: 0,
        });
    }

    /// What the menu of the selected replay offers (WATCH, PLAY NEXT, ADD TO QUEUE, EXPORT VIDEO where it plays; SELECT,
    /// SHOW FILE, EXPORT REPLAY, DELETE), or the chosen queue entry's (WATCH FROM HERE where it plays; MOVE UP, MOVE DOWN,
    /// REMOVE).
    fn menu_actions(&self) -> Vec<MenuAction> {
        use MenuAction::*;
        let plays = if self.in_queue { self.plays().get(self.queue_chosen) == Some(&true) } else { self.playable() };
        let mut actions = match (self.in_queue, plays) {
            (false, true) => vec![Watch, AddToStart, AddToQueue, Select, Export, ShowFile, ExportReplay, Delete],
            (false, false) => vec![Select, ShowFile, ExportReplay, Delete],
            (true, true) => vec![WatchFromHere, MoveUp, MoveDown, Remove],
            (true, false) => vec![MoveUp, MoveDown, Remove],
        };
        actions.retain(|a| SHOWS_FILES || *a != ExportReplay);
        actions
    }

    /// The menu of the selected replay, by the ⋯ over its picture, or of the chosen queue entry: its choice is heard
    /// as `replay-menu`'s. On a phone, under who it was against, when, how long and how it went.
    fn open_menu(&mut self, shell: &mut Shell) {
        let (key, path, row) = if self.in_queue {
            let Some(row) = self.queue_rows.get(self.queue_chosen).cloned() else { return shell.sound.play(Cue::Refused) };
            (Key::new(Control::Queue, self.queue_chosen as i32), self.queue(shell).and_then(|q| q.paths.get(self.queue_chosen).cloned()), row)
        } else {
            let Some((at, row)) = self.selected_row() else { return shell.sound.play(Cue::Refused) };
            (Key::new(Control::List, at as i32), self.selected.clone(), row)
        };
        let actions = self.menu_actions();
        let words = Replays::words(shell, &actions);
        let apart = actions.iter().position(|a| matches!(a, MenuAction::Delete | MenuAction::Remove));
        let mut by = shell.rect_of(&key);
        if !self.in_queue {
            by = Rect { x: by.right() - TILE_BUTTON - 8.0, y: by.y + 8.0, w: TILE_BUTTON, h: TILE_BUTTON };
        }
        shell.pick_menu_at(Control::ReplayMenu, 0, by, words, apart);
        shell.sound.play(Cue::Pick);
        if shell.scale.handheld() {
            let when = path.and_then(|path| self.library.entries.iter().find(|e| e.path == path)).map(|e| played(&shell.i18n, e.when));
            let when = when.map(|w| format!("{}, {}", w.day, w.time)).unwrap_or_default();
            let note = [when.as_str(), &row.length, &row.rounds].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
            let title = if row.opponent.is_empty() { &row.reason } else { &row.opponent };
            shell.head_menu(title, &note);
        }
    }

    fn words(shell: &Shell, actions: &[MenuAction]) -> Vec<String> {
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        actions
            .iter()
            .map(|a| match a {
                MenuAction::Watch => view.get_watch_word(),
                MenuAction::AddToQueue => view.get_add_word(),
                MenuAction::AddToStart => view.get_start_word(),
                MenuAction::Select => view.get_select_word(),
                MenuAction::Export => view.get_export_word(),
                MenuAction::ShowFile => view.get_file_word(),
                MenuAction::ExportReplay => view.get_replay_word(),
                MenuAction::Delete => view.get_delete(),
                MenuAction::WatchFromHere => view.get_from_here_word(),
                MenuAction::MoveUp => view.get_up_word(),
                MenuAction::MoveDown => view.get_down_word(),
                MenuAction::Remove => view.get_remove_word(),
            })
            .map(|w| w.to_string())
            .collect()
    }

    /// A choice of the menu, by its place in it.
    fn menu_chosen(&mut self, shell: &mut Shell, choice: i32) {
        let Some(action) = usize::try_from(choice).ok().and_then(|at| self.menu_actions().get(at).copied()) else { return };
        match action {
            MenuAction::AddToQueue => return self.enqueue(shell, false),
            MenuAction::AddToStart => return self.enqueue(shell, true),
            MenuAction::WatchFromHere => return self.watch_queue(shell, self.queue_chosen),
            MenuAction::MoveUp => return self.move_entry(shell, -1),
            MenuAction::MoveDown => return self.move_entry(shell, 1),
            MenuAction::Remove => return self.remove_entry(shell),
            _ => {}
        }
        let Some(path) = self.selected.clone() else { return };
        match action {
            MenuAction::Watch => self.watch_selected(shell),
            MenuAction::Select => self.pick(shell, &path),
            MenuAction::Export => self.ask_export(shell, &[path]),
            MenuAction::ShowFile => {
                if let Err(why) = crate::given::show(&path) {
                    crate::errors::log(&format!("showing {}", path.display()), &why);
                }
            }
            // (A copy of its file, saved where the player says, to be imported elsewhere.)
            MenuAction::ExportReplay => match nettai_files::read(&path) {
                Ok(bytes) => {
                    let kind = shell.ui().global::<ReplaysView>().get_replay_files().to_string();
                    shell.save_file(&kind, &[nettai_frontend::replay::EXTENSION], &file_name(&path), bytes);
                }
                Err(why) => {
                    crate::errors::log(&format!("exporting {}", path.display()), &why);
                    shell.fail(UserError::Other);
                }
            },
            _ => self.ask_delete(shell),
        }
    }

    /// The selected replay watched, alone.
    fn watch_selected(&mut self, shell: &mut Shell) {
        let Some(path) = self.selected.clone().filter(|_| self.playable()) else { return shell.sound.play(Cue::Refused) };
        self.queued = false;
        self.watch(shell, &path, None);
    }

    // ---- Several replays selected together -----------------------------------------------------------------

    /// The replay at `path` selected with the others, or no longer.
    fn pick(&mut self, shell: &mut Shell, path: &Path) {
        if !self.picks.remove(path) {
            self.picks.insert(path.to_path_buf());
        }
        shell.sound.play(Cue::Pick);
        self.show_picks(shell);
    }

    /// The replay on row `index` selected with the others, or no longer.
    fn pick_row(&mut self, shell: &mut Shell, index: i32) {
        self.set_in_queue(shell, false);
        self.select(shell, index);
        if let Some(path) = self.selected.clone() {
            self.pick(shell, &path);
        }
    }

    /// Every replay listed selected, or none.
    fn pick_all(&mut self, shell: &mut Shell, all: bool) {
        self.picks = if all { self.rows.iter().map(|&i| self.library.entries[i].path.clone()).collect() } else { HashSet::new() };
        self.show_picks(shell);
        // (With none, what is done with them is gone, and the focus with it.)
        if !all {
            self.to_list(shell);
        }
    }

    /// Those selected together, in the list's order.
    fn picked(&self) -> Vec<PathBuf> {
        self.rows.iter().map(|&i| &self.library.entries[i].path).filter(|path| self.picks.contains(*path)).cloned().collect()
    }

    /// Those of `paths` that play.
    fn that_play(&self, paths: &[PathBuf]) -> Vec<PathBuf> {
        paths.iter().filter(|path| self.row_of(path).and_then(|at| self.model.row_data(at)).is_some_and(|row| row.reason.is_empty())).cloned().collect()
    }

    /// The marks of those selected together, how many they are, and how long those of them that play.
    fn show_picks(&mut self, shell: &Shell) {
        for at in 0..self.rows.len() {
            let picked = self.picks.contains(&self.library.entries[self.rows[at]].path);
            if let Some(mut row) = self.model.row_data(at).filter(|row| row.picked != picked) {
                row.picked = picked;
                self.model.set_row_data(at, row);
            }
        }
        let play = self.that_play(&self.picked());
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        view.set_picks(self.picks.len() as i32);
        view.set_picks_play(play.len() as i32);
        view.set_picks_total(self.long(&play).into());
    }

    /// Those selected together that play added to the queue, at its end.
    fn enqueue_picked(&mut self, shell: &mut Shell) {
        let play = self.that_play(&self.picked());
        let Some(queue) = self.queue_mut(shell).filter(|_| !play.is_empty()) else { return shell.sound.play(Cue::Refused) };
        for path in &play {
            queue.add(path);
        }
        self.fill_queue(shell);
        self.pick_all(shell, false);
        shell.sound.play(Cue::Pick);
    }

    /// Ask whether to delete those selected together: once, Cancel focused.
    fn ask_delete_picked(&mut self, shell: &mut Shell) {
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        shell.ask(Dialog {
            tag: "delete-picked",
            title: view.invoke_delete_several(self.picks.len() as i32).into(),
            message: String::new(),
            buttons: vec![button(&view.get_cancel(), ButtonKind::Plain), DialogButton { text: view.get_delete(), kind: ButtonKind::Plain, danger: true }],
            focus: 0,
            cancel: 0,
        });
    }

    fn delete_picked(&mut self, shell: &mut Shell) {
        let mut failed = false;
        for path in self.picked() {
            match nettai_files::remove_file(&path) {
                Ok(()) => self.library.entries.retain(|e| e.path != path),
                Err(why) => {
                    crate::errors::log(&format!("deleting {}", path.display()), &why);
                    failed = true;
                }
            }
        }
        self.picks.clear();
        self.fill(shell);
        self.to_list(shell);
        self.library.list(&crate::replays::folder());
        if failed {
            shell.fail(UserError::Other);
        }
    }

    // ---- The exports (`exports`) ----------------------------------------------------------------------------

    /// EXPORT VIDEO of the replays at `paths`: its dialog, for those that play.
    fn ask_export(&mut self, shell: &mut Shell, paths: &[PathBuf]) {
        let summary = |path: &PathBuf| self.library.entries.iter().find(|e| e.path == *path)?.read.as_ref().ok().cloned();
        let of: Vec<_> = self.that_play(paths).into_iter().filter_map(|path| Some((path.clone(), summary(&path)?))).collect();
        if of.is_empty() {
            return shell.sound.play(Cue::Refused);
        }
        let asking = Asking::new(shell, of);
        self.open_asking(shell, asking);
    }

    fn open_asking(&mut self, shell: &mut Shell, asking: Asking) {
        self.asking = Some(asking);
        self.show_asking(shell);
        shell.ui().global::<ReplaysView>().set_ask_open(true);
        shell.nav.open(Part::Ask, Key::new(Control::AskGo, 0));
    }

    fn show_asking(&self, shell: &Shell) {
        let Some(asking) = &self.asking else { return };
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        let one = if let [(_, summary)] = &asking.of[..] { name(&view, &summary.info, summary.info.side ^ 1) } else { String::new() };
        view.set_ask_opponent(one.into());
        view.set_ask_count(asking.of.len() as i32);
        view.set_ask_range(asking.ranges(shell).swap_remove(asking.part()).into());
        view.set_ask_size(asking.sizes(shell).swap_remove(asking.size()).into());
        view.set_ask_view(view.get_ask_views().row_data(asking.view()).unwrap_or_default());
        view.set_ask_folder(export::shown(&asking.folder, false).into());
    }

    fn close_asking(&mut self, shell: &mut Shell) -> Option<Asking> {
        let asking = self.asking.take()?;
        shell.ui().global::<ReplaysView>().set_ask_open(false);
        shell.nav.close(Part::Ask);
        Some(asking)
    }

    /// Enter or a click on one of the dialog's controls.
    fn asked(&mut self, shell: &mut Shell, what: Control) {
        let Some(asking) = &self.asking else { return };
        match what {
            Control::AskRange => shell.pick(what, 0, asking.ranges(shell), asking.part()),
            Control::AskSize => shell.pick(what, 0, asking.sizes(shell), asking.size()),
            Control::AskView => {
                let views = shell.ui().global::<ReplaysView>().get_ask_views();
                shell.pick(what, 0, views.iter().map(|v| v.to_string()).collect(), asking.view());
            }
            Control::AskFolder => {
                #[cfg(not(any(target_arch = "wasm32", target_os = "ios", target_os = "android")))]
                shell.choose_folder(&asking.folder, exports::FOLDER);
            }
            Control::AskGo => self.start_export(shell),
            _ => drop(self.close_asking(shell)),
        }
    }

    /// One of the dialog's settings made `to` of what it was (a step), or outright.
    fn set_asked(&mut self, shell: &Shell, what: Control, to: impl Fn(usize) -> i32) {
        let Some(asking) = &mut self.asking else { return };
        match what {
            Control::AskRange => asking.set_part(to(asking.part())),
            Control::AskSize => asking.set_size(to(asking.size())),
            Control::AskView => asking.set_view(to(asking.view())),
            _ => {}
        }
        self.show_asking(shell);
    }

    /// EXPORT: the videos asked for follow those being made. What they were asked of is done with: the replays
    /// selected together, the viewer's clip.
    fn start_export(&mut self, shell: &mut Shell) {
        let (Some(asking), Some((game, ready))) = (self.close_asking(shell), shell.ready()) else { return };
        asking.remember(shell);
        self.exports.add(&game, &ready, asking);
        self.leave_clip(shell);
        if self.watching.is_none() && !self.picks.is_empty() {
            self.pick_all(shell, false);
        }
        self.show_exports(shell);
    }

    /// STOP, or CLOSE of what is said of one that failed.
    fn stop_exports(&mut self, shell: &mut Shell) {
        if self.exports.over() {
            self.exports.clear();
        } else {
            self.exports.stop();
        }
        self.show_exports(shell);
        self.to_list(shell);
    }

    /// The content a replay of `game` to be exported is played on: none yet while it is on its way, an error where there
    /// is none to be had.
    fn export_content(&mut self, shell: &mut Shell, path: &Path, game: &str, ready: Rc<Ready>) -> Option<Result<Rc<Ready>, UserError>> {
        let missing = Some(Err(UserError::ReplayContentMissing));
        let head = match crate::replays::read(path) {
            Ok(replay) => replay.head,
            Err(why) => return Some(Err(UserError::of_replay_read(&format!("exporting {}", path.display()), &why))),
        };
        let Some(made) = made_on(game, &head) else { return missing };
        match self.plays_on(&shell.games, game, ready.content().series(), made) {
            Plays::Here => Some(Ok(ready)),
            Plays::Stored(dir) => {
                shell.games.want_other(game, &dir, shell.i18n.code);
                match shell.games.other_ready(&dir) {
                    Some(other) => Some(Ok(other)),
                    None if shell.games.other_failed(&dir) => missing,
                    None => None,
                }
            }
            Plays::Listed => {
                self.download(game, made);
                None
            }
            Plays::Nowhere => missing,
        }
    }

    /// A frame of the exports: the one being made followed, the next begun.
    fn follow_exports(&mut self, shell: &mut Shell) {
        if self.exports.over() {
            return;
        }
        let mut changed = self.exports.frame();
        if let Some((path, game, ready)) = self.exports.due()
            && let Some(content) = self.export_content(shell, &path, &game, ready)
        {
            match content {
                Ok(on) => self.exports.begin(shell, on),
                Err(why) => self.exports.end(State::Failed(why)),
            }
            changed = true;
        }
        if changed {
            self.exports_changed(shell);
        }
    }

    fn exports_changed(&mut self, shell: &mut Shell) {
        self.show_exports(shell);
        if self.exports.over() {
            let failed = self.exports.failure().is_some();
            shell.sound.play(if failed { Cue::Refused } else { Cue::Pick });
            // (The line went, and STOP with it.)
            if !failed && shell.nav.focused().is_some_and(|k| k.id == Control::ExportsStop) {
                self.to_list(shell);
            }
        }
    }

    /// How the videos are: on their replays' tiles, and in the line under them while one is made, or where one failed.
    fn show_exports(&mut self, shell: &Shell) {
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        for at in 0..self.rows.len() {
            let (making, made, outcome) = match self.exports.state(&self.library.entries[self.rows[at]].path) {
                Some(State::Waiting) => (view.get_waiting_word(), 0.0, 0),
                Some(State::Making(part)) => (format!("{} · {}%", view.get_exporting_word(), (part * 100.0).round()).into(), *part, 0),
                Some(State::Saved) => (view.get_saved_word(), 1.0, 1),
                Some(State::Failed(_)) => (view.get_failed_word(), 1.0, 2),
                None => (Default::default(), 0.0, 0),
            };
            let Some(mut row) = self.model.row_data(at) else { continue };
            if (&row.making, row.made, row.outcome) != (&making, made, outcome) {
                (row.making, row.made, row.outcome) = (making, made, outcome);
                self.model.set_row_data(at, row);
            }
        }
        let who = |summary: &crate::replays::Summary| name(&view, &summary.info, summary.info.side ^ 1);
        let (line, made, failed) = match (self.exports.making(), self.exports.failure()) {
            (Some((at, of, summary, part)), _) => {
                let doing = if of > 1 { view.invoke_exporting_place(at as i32, of as i32) } else { view.get_exporting_word() };
                (format!("{doing} · {} · {}%", who(summary), (part * 100.0).round()), part, false)
            }
            (None, Some((summary, why))) => (format!("{} · {}", who(summary), why.line(&ui)), 0.0, true),
            (None, None) => (String::new(), 0.0, false),
        };
        view.set_exports_line(line.into());
        view.set_exports_made(made);
        view.set_exports_failed(failed);
    }

    /// A frame of the viewer: its controls shown or hidden, and the queue's next started where it is due.
    ///
    /// The controls show while the player has done anything in the last [`HUD_IDLE`] (or the replay has just
    /// begun), while the replay doesn't play (paused, at its end, held by a drag), while a setting is taken,
    /// while the builds, the clip mode, the ⋯ menu or the popup of what is up next are open; the pointer
    /// resting on the transport holds them too (the UI's own). Hidden, the cursor goes with them. Hidden as a replay
    /// ends that the queue's next follows by itself, they stay hidden, and into the next.
    ///
    /// A replay of the queue played to its end leaves the queue at once; with Autoplay next on, the next that plays
    /// takes its place.
    fn follow_viewer(&mut self, shell: &mut Shell, now: Instant) {
        let Some(w) = &self.watching else { return };
        let lately = [shell.last_input, self.woke].into_iter().flatten().any(|at| now.saturating_duration_since(at) < HUD_IDLE);
        let open = w.builds_shown() || self.clip.is_some() || self.asking.is_some() || self.up_next || shell.picker_open();
        let ended = w.ended();
        let follows = self.moving || self.queued && ended && autoplay(shell) && Queue::first_from(self.current as usize, &self.plays()).is_some();
        // (Paused, the deck's cards are to be seen: the controls are over them.)
        let watched = w.playing() || follows || w.decked() && !ended;
        let shown = lately || !watched || shell.nav.grabbed() || open;
        if self.hud != Some(shown) {
            self.hud = Some(shown);
            shell.ui().global::<ReplaysView>().set_hud(shown);
        }
        let held = open || shell.dialog.is_some();
        if !self.queued || !ended || self.moving {
            return;
        }
        self.played_out(shell);
        if autoplay(shell) && !held && Queue::first_from(0, &self.plays()).is_some() {
            self.play_from(shell, 0);
        }
    }

    /// The viewer into its clip mode (docs/design/app-ui.md §2.125): the whole match between the handles, its row over the
    /// transport, its controls the keys' (`Clip::open`). The replay goes on as it was (the builds are put away).
    fn enter_clip(&mut self, shell: &mut Shell) {
        let Some(w) = &mut self.watching else { return };
        if self.clip.is_some() {
            return;
        }
        let Some(entry) = self.library.entries.iter().find(|e| e.path.as_path() == w.path()) else { return shell.sound.play(Cue::Refused) };
        let Ok(summary) = &entry.read else { return shell.sound.play(Cue::Refused) };
        w.hide_builds(shell);
        self.clip = Some(Clip::open(shell, w.path(), summary));
        self.hud = None;
    }

    fn leave_clip(&mut self, shell: &mut Shell) {
        if let Some(clip) = self.clip.take() {
            clip.close(shell);
        }
    }

    /// EXPORT CLIP: the export's dialog, for the part between the handles, seen as the viewer shows it.
    fn ask_clip(&mut self, shell: &mut Shell) {
        let (Some(w), Some(clip)) = (&self.watching, &self.clip) else { return };
        let asking = Asking::of_viewer(shell, clip.of(), clip.part(), w.side(), w.both());
        self.open_asking(shell, asking);
    }

    /// The transport's ⋯ menu (its button, M, the pad's START).
    fn open_more(&mut self, shell: &mut Shell) {
        let Some(w) = &self.watching else { return };
        let rows = w.menu(&shell.ui().global::<ReplaysView>(), self.clip.is_some());
        shell.pick_marked(Control::More, 0, &Key::new(Control::More, 0), rows);
        // (Its key sounds as its button does.)
        shell.sound.play(Cue::Pick);
    }

    /// The clip's start (or its `end`) set where the viewer is: SET START HERE, SET END HERE, the brackets and the
    /// shoulders in the clip mode.
    fn set_here(&mut self, shell: &mut Shell, end: bool) {
        if let (Some(w), Some(clip)) = (&self.watching, &mut self.clip) {
            clip.here(shell, end, w.shown());
        }
    }

    /// A handle of the clip (its start's, or its `end`'s) held at `part` of 10,000 of the replay, or let go there. The
    /// picture follows it, in steps while it is held, exactly where it is let go.
    fn drag_handle(&mut self, shell: &mut Shell, end: bool, part: i32, held: bool) {
        let (Some(w), Some(clip)) = (&mut self.watching, &mut self.clip) else { return };
        let tick = (w.length() as u64 * part.clamp(0, 10_000) as u64 / 10_000) as u32;
        let to = clip.drag(shell, end, tick);
        w.pause();
        w.drag_to(to, !held);
    }

    /// A phone: the queue's sheet, the focus on its entry chosen.
    fn open_sheet(&mut self, shell: &mut Shell) {
        if self.queue_rows.is_empty() || docked(shell) || std::mem::replace(&mut self.sheet, true) {
            return;
        }
        shell.ui().global::<ReplaysView>().set_queue_open(true);
        self.set_in_queue(shell, true);
        shell.nav.open(Part::Queue, Key::new(Control::Queue, self.queue_chosen as i32));
    }

    /// The replay on row `index` is the selected one.
    fn select(&mut self, shell: &mut Shell, index: i32) {
        let Some(&at) = self.rows.get(index.max(0) as usize) else { return };
        let path = self.library.entries[at].path.clone();
        if self.selected.as_ref() != Some(&path) {
            self.selected = Some(path);
            shell.ui().global::<ReplaysView>().set_chosen(index);
            self.show_selected(shell);
        }
    }

    fn close_sheet(&mut self, shell: &mut Shell) {
        if std::mem::take(&mut self.sheet) {
            shell.nav.close(Part::Queue);
            shell.ui().global::<ReplaysView>().set_queue_open(false);
            self.set_in_queue(shell, false);
        }
    }

    /// Ask whether to delete the selected replay: once, Cancel focused.
    fn ask_delete(&mut self, shell: &mut Shell) {
        let Some(entry) = self.selected().cloned() else { return };
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        let when = played(&shell.i18n, entry.when);
        let who = match &entry.read {
            Ok(s) => view.invoke_versus(name(&view, &s.info, s.info.side).into(), name(&view, &s.info, s.info.side ^ 1).into()).to_string(),
            Err(_) => entry.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        };
        shell.ask(Dialog {
            tag: "delete",
            title: view.get_delete_title().into(),
            message: format!("{who} · {} · {}", when.full, when.time),
            buttons: vec![button(&view.get_cancel(), ButtonKind::Plain), DialogButton { text: view.get_delete(), kind: ButtonKind::Plain, danger: true }],
            focus: 0,
            cancel: 0,
        });
    }

    /// Replays at `paths` kept with the player's own (`crate::replays::import`), the last selected once the folder is
    /// listed again: in its game, selected for it where it is another's, with nothing searched or left out. A file
    /// that isn't a replay doesn't stop the others: the first such is said once they are in.
    fn import(&mut self, shell: &mut Shell, paths: &[PathBuf]) {
        let folder = crate::replays::folder();
        let (mut last, mut refused) = (None, None);
        for path in paths {
            let doing = format!("importing the replay {}", path.display());
            let kept = crate::replays::read_bytes(path).and_then(|bytes| crate::replays::import(&bytes, &file_name(path), &folder, &self.library.entries));
            match kept {
                Ok(kept) => last = Some(kept),
                Err(crate::replays::ImportError::Read(why)) => {
                    refused.get_or_insert(UserError::of_replay_read(&doing, &why));
                }
                Err(crate::replays::ImportError::Write(why)) => {
                    crate::errors::log(&doing, &why);
                    refused.get_or_insert(UserError::Other);
                }
            }
        }
        if let Some((path, game)) = last {
            self.imported = Some(path);
            self.refused = refused.take();
            self.online_only = false;
            self.search.clear();
            shell.ui().global::<ReplaysView>().set_search(Default::default());
            self.close_sheet(shell);
            self.to_list(shell);
            self.library.list(&folder);
            if shell.game() != Some(game.as_str()) {
                if shell.games.playable().contains(&game) {
                    shell.select_game(&game);
                } else {
                    // (It isn't listed here to come.)
                    self.refused = None;
                    refused = Some(UserError::ReplayOtherGame { game: Shell::game_name(&game) });
                }
            }
        }
        if let Some(error) = refused {
            shell.fail(error);
        }
    }

    /// `NETTAI_REPLAY=<file>`: straight into watching it, once its game is ready (`NETTAI_REPLAY_SPEED`: at
    /// that speed, `half`, `1`, `2` or `4`).
    fn answer_env(&mut self, shell: &mut Shell) {
        let Some(path) = std::env::var_os("NETTAI_REPLAY").map(PathBuf::from) else { return self.started = true };
        let game = match crate::replays::read(&path) {
            Ok(replay) => replay.head.game,
            Err(why) => {
                crate::errors::log(&format!("opening {}", path.display()), &why);
                return self.started = true;
            }
        };
        if shell.game() != Some(game.as_str()) {
            // (Its game is selected once: one that can't be played here, the shell says why and selects another.)
            if std::mem::replace(&mut self.env_game_asked, true) {
                crate::errors::log(&format!("opening {}", path.display()), &format_args!("its game, {game}, can't be played here"));
                return self.started = true;
            }
            shell.select_game(&game);
        } else if shell.ready().is_some() {
            self.started = true;
            shell.go(ScreenId::Replays);
            self.queued = false;
            self.watch(shell, &path, None);
        }
    }
}

impl Screen for Replays {
    fn dropped(&mut self, shell: &mut Shell, paths: &[PathBuf]) {
        if self.watching.is_none() && self.opening.is_none() {
            self.import(shell, paths);
        }
    }

    /// Replays chosen to import; a video's file, made to be written; or the folder chosen for videos.
    fn chosen(&mut self, shell: &mut Shell, purpose: &str, paths: &[std::path::PathBuf]) {
        match (purpose, paths, &mut self.asking) {
            (REPLAY_FILES, ..) => self.import(shell, paths),
            (exports::FILE, ..) => {
                self.exports.file_made(shell);
                self.exports_changed(shell);
            }
            (exports::FOLDER, [folder], Some(asking)) => {
                asking.folder = folder.clone();
                self.show_asking(shell);
            }
            _ => {}
        }
    }

    fn main(&self) -> Control {
        Control::List
    }

    fn show(&mut self, shell: &mut Shell) {
        Tiles::connect(&self.tiles, &shell.ui().global::<ReplaysView>());
        if let Some(w) = &mut self.watching {
            // (The viewer's keys are its own, `claim`'s: it shows no cursor but over its clip mode and what opens
            // over it.)
            shell.nav.enter(VIEWER, Control::Seek);
            shell.nav.bare();
            shell.lock_game(true);
            w.show(shell);
            if let Some(clip) = &self.clip {
                clip.show(shell);
            }
            self.show_queue(shell);
            return;
        }
        viewer::unwatch(shell);
        if docked(shell) {
            self.close_sheet(shell);
        }
        // The folder, listed again: a match just recorded is there. (What playing out gave is kept between runs.)
        self.library.cache.get_or_insert_with(crate::replays::cache_file);
        self.library.list(&crate::replays::folder());
        self.fill(shell);
    }

    fn hide(&mut self, shell: &mut Shell) {
        self.leave_clip(shell);
        self.close_asking(shell);
        self.close_sheet(shell);
        self.close_up_next(shell);
        self.picks.clear();
        self.exports.clear();
        if let Some(w) = self.watching.take() {
            self.inset_on = w.inset_on();
            viewer::unwatch(shell);
        }
        self.opening = None;
    }

    fn activate(&mut self, shell: &mut Shell, id: Control, index: i32) {
        match (id.part(), id) {
            (Some(Part::Ask), _) => return self.asked(shell, id),
            (_, Control::ClipStartHere | Control::ClipEndHere) => return self.set_here(shell, id == Control::ClipEndHere),
            (_, Control::ClipGo) => return self.ask_clip(shell),
            (_, Control::ClipCancel) => return self.leave_clip(shell),
            _ => {}
        }
        if self.watching.is_some() {
            match id {
                Control::UpNext => return self.toggle_up_next(shell),
                Control::UpnextClose => return self.close_up_next(shell),
                Control::UpnextNext => return self.next_in_queue(shell),
                Control::UpnextAutoplay => return set_autoplay(shell, !autoplay(shell)),
                Control::More => return self.open_more(shell),
                // (A row up next: its replay, the ones before it passed; one that is missing is refused.)
                UP_NEXT_ROW => {
                    let at = index.max(0) as usize + self.current as usize;
                    return if self.plays().get(at) == Some(&true) { self.play_from(shell, at) } else { shell.sound.play(Cue::Refused) };
                }
                _ => {}
            }
        }
        if let Some(w) = &mut self.watching {
            match id {
                Control::Seek | Control::Play => w.toggle(),
                Control::RoundStart => w.round(-1),
                Control::NextRound => w.round(1),
                Control::BuildsSheet => w.toggle_builds(shell),
                _ => {}
            }
            return;
        }
        match id {
            Control::Kind => {
                self.online_only = !self.online_only;
                self.fill(shell);
            }
            // (Letting go of a tile held, which selected it.)
            Control::List if std::mem::take(&mut self.held) => {}
            Control::List if !self.picks.is_empty() => self.pick_row(shell, index),
            Control::List => {
                self.select(shell, index);
                self.watch_selected(shell);
            }
            Control::PicksAll | Control::PicksNone => self.pick_all(shell, id == Control::PicksAll),
            Control::PicksDelete => self.ask_delete_picked(shell),
            Control::PicksQueue => self.enqueue_picked(shell),
            Control::PicksExport => self.ask_export(shell, &self.picked()),
            Control::ExportsStop => self.stop_exports(shell),
            Control::ReplayImport => {
                let kind = shell.ui().global::<ReplaysView>().get_replay_files().to_string();
                shell.choose_files(&kind, &[nettai_frontend::replay::EXTENSION], REPLAY_FILES);
            }
            Control::WatchQueue => self.watch_queue(shell, 0),
            Control::QueueClear => self.ask_clear(shell),
            Control::QueueOpen => self.open_sheet(shell),
            Control::QueueClose => self.close_sheet(shell),
            // (An entry of the queue: a click chooses it, Enter watches the queue from it, and a tap opens its menu.)
            Control::Queue => {
                self.queue_chosen = index.max(0) as usize;
                self.fill_queue(shell);
                if !shell.nav.pointing() {
                    self.watch_queue(shell, self.queue_chosen);
                } else if self.sheet {
                    self.open_menu(shell);
                }
            }
            _ => {}
        }
    }

    fn step(&mut self, shell: &mut Shell, id: Control, _index: i32, by: i32) {
        if self.asking.is_some() {
            return self.set_asked(shell, id, |was| was as i32 + by);
        }
        match (&mut self.watching, id) {
            (Some(w), Control::Seek) => w.skip(SKIP * by),
            (None, Control::Kind) => {
                self.online_only = by > 0;
                self.fill(shell);
            }
            _ => {}
        }
    }

    fn choose(&mut self, shell: &mut Shell, id: Control, index: i32, choice: i32) {
        match id {
            // (A handle held at `choice` of 10,000 of the replay, `index` 0 the start and 1 the end; its `-done`: let
            // go there.)
            Control::ClipHandle | Control::ClipHandleDone => return self.drag_handle(shell, index == 1, choice, id == Control::ClipHandle),
            Control::AskRange | Control::AskSize | Control::AskView => return self.set_asked(shell, id, |_| choice),
            _ => {}
        }
        match (&mut self.watching, id) {
            // (The bar: held at `choice` of 10,000, or with `index` 1 let go there.)
            (Some(w), Control::Seek) => w.drag(choice, index == 1),
            // (The pointer over the bar, `index` 1, at `choice` of 10,000; 0, off it: the preview.)
            (Some(w), Control::SeekHover) => w.hover(shell, (index == 1).then_some(choice)),
            // (The transport's ⋯ menu: `Watching::menu`'s rows. PLAYBACK SPEED opens the speeds' menu in its place;
            // EXPORT VIDEO the clip mode.)
            (Some(w), Control::More) => match MENU.get(choice.max(0) as usize) {
                Some(MenuItem::Export) => self.enter_clip(shell),
                Some(MenuItem::Side) => {
                    let rows = w.side_menu(&shell.ui().global::<ReplaysView>());
                    shell.nav.focus(Control::More, 0);
                    shell.pick_marked(Control::ReplaySide, 0, &Key::new(Control::More, 0), rows);
                }
                Some(MenuItem::Speed) => {
                    let rows = w.speed_menu();
                    // (The focus is put back on ⋯ first, for the speeds' menu to give it back to.)
                    shell.nav.focus(Control::More, 0);
                    shell.pick_marked(Control::ReplaySpeed, 0, &Key::new(Control::More, 0), rows);
                }
                Some(&item) => w.choose(shell, item),
                None => {}
            },
            (Some(w), Control::ReplaySpeed) => w.choose_speed(shell, choice),
            (Some(w), Control::ReplaySide) => w.choose_side(shell, choice),
            (None, Control::Kind) => {
                self.online_only = choice == 1;
                self.fill(shell);
            }
            // A tile's box.
            (None, Control::Picks) => self.pick_row(shell, index),
            // A finger held on a tile selects it (`choice` 1), then is let go.
            (None, Control::Hold) => {
                self.held = choice == 1;
                if self.held {
                    self.pick_row(shell, index);
                }
            }
            // The + and the ⋯ over a replay's picture.
            (None, Control::AddQueue | Control::ReplayMenuOpen) => {
                self.set_in_queue(shell, false);
                self.select(shell, index);
                if id == Control::AddQueue { self.enqueue(shell, false) } else { self.open_menu(shell) }
            }
            // An entry of the queue beside the replays: dragged to another place, or its ✕.
            (None, Control::DragOver) => editor::show_drop(shell, self.landing(shell, choice), false),
            (None, Control::DragDrop) => {
                editor::show_drop(shell, None, false);
                if let Ok(from) = usize::try_from(index) {
                    self.drop_entry(shell, from, choice);
                }
            }
            (None, Control::Remove) => {
                self.queue_chosen = index.max(0) as usize;
                self.remove_entry(shell);
            }
            // The menu of a replay or a queue entry, by a right click on it (the press chose it first).
            (None, Control::ReplayMenu) => self.menu_chosen(shell, choice),
            (None, Control::RowMenu) => self.open_menu(shell),
            _ => {}
        }
    }

    fn edit(&mut self, shell: &mut Shell, id: Control, _index: i32, text: &str, _done: bool) {
        if id != Control::Search {
            return;
        }
        self.search = text.chars().filter(|c| !c.is_control()).take(SEARCH_LENGTH).collect();
        shell.ui().global::<ReplaysView>().set_search(self.search.as_str().into());
        self.fill(shell);
        // (What the search finds is shown from its top: the user, "when a search box is changed, it should reset
        // scroll".)
        let ui = shell.ui();
        shell.nav.list_to_top(&ui, Control::List);
    }

    fn focused(&mut self, shell: &mut Shell, id: Control, index: i32) {
        if self.watching.is_some() {
            return;
        }
        // (A menu open over either is of the one it was opened in.)
        match id.part() {
            Some(Part::Queue) => self.set_in_queue(shell, true),
            None => self.set_in_queue(shell, false),
            _ => {}
        }
        match id {
            Control::Queue => {
                let at = index.max(0) as usize;
                if at != self.queue_chosen && at < self.queue_rows.len() {
                    self.queue_chosen = at;
                    shell.ui().global::<ReplaysView>().set_queue_chosen(at as i32);
                }
            }
            Control::List => self.select(shell, index),
            _ => {}
        }
    }

    /// The viewer's letters and the keys no action is (the menus' actions are `claim`'s, the keyboard's and the pad's
    /// alike), and the list's E.
    fn key(&mut self, shell: &mut Shell, key: &KeyPress) -> bool {
        if self.asking.is_some() {
            return false;
        }
        if self.watching.is_none() {
            if key.shift && matches!(key.code, KeyCode::ArrowUp | KeyCode::ArrowDown) && shell.nav.focused().is_some_and(|k| k.id == Control::Queue) {
                self.move_entry(shell, if key.code == KeyCode::ArrowUp { -1 } else { 1 });
                return true;
            }
            // (M the menu of the replay or the queue's entry; X selects the replay with others; Q adds the replay to the
            // queue and E exports it, or all of those selected. In the search they are letters.)
            if key.repeat || shell.nav.on_field() {
                return false;
            }
            match key.code {
                KeyCode::KeyM => self.open_menu(shell),
                KeyCode::KeyX if !self.in_queue => match self.selected.clone() {
                    Some(path) => self.pick(shell, &path),
                    None => shell.sound.play(Cue::Refused),
                },
                KeyCode::KeyQ if !self.in_queue && !self.picks.is_empty() => self.enqueue_picked(shell),
                KeyCode::KeyQ if !self.in_queue => self.enqueue(shell, false),
                KeyCode::KeyE if !self.in_queue => {
                    let paths = if self.picks.is_empty() { self.selected.iter().cloned().collect() } else { self.picked() };
                    self.ask_export(shell, &paths);
                }
                _ => return false,
            }
            return true;
        }
        // (N the queue's next replay, Q its popup of what is up next: with the popup open or not.)
        if matches!(key.code, KeyCode::KeyN | KeyCode::KeyQ) {
            if key.repeat {
            } else if key.code == KeyCode::KeyN {
                self.next_in_queue(shell);
            } else {
                self.toggle_up_next(shell);
            }
            return true;
        }
        // (The popup's keys are its own, and a setting taken has the arrows.)
        if self.up_next || shell.nav.grabbed() {
            return false;
        }
        let clipping = self.clip.is_some();
        let Some(w) = &mut self.watching else { return false };
        match key.code {
            // (Shift: a second. The arrows alone are `claim`'s.)
            KeyCode::ArrowLeft | KeyCode::ArrowRight if key.shift => w.skip(if key.code == KeyCode::ArrowLeft { -1 } else { 1 }),
            KeyCode::Comma => w.step(-1),
            KeyCode::Period => w.step(1),
            KeyCode::Space | KeyCode::BracketLeft | KeyCode::BracketRight | KeyCode::KeyB | KeyCode::KeyP | KeyCode::KeyM | KeyCode::KeyE if key.repeat => {}
            KeyCode::Space => w.toggle(),
            // (In the clip mode the brackets, the handles' shape, set the range's start and end where the viewer is.)
            KeyCode::BracketLeft | KeyCode::BracketRight if clipping => self.set_here(shell, key.code == KeyCode::BracketRight),
            KeyCode::BracketLeft => w.round(-1),
            KeyCode::BracketRight => w.round(1),
            KeyCode::KeyB => w.toggle_builds(shell),
            // (The other console's picture in the corner: a picture in the picture.)
            KeyCode::KeyP => w.toggle_inset(),
            KeyCode::KeyM => self.open_more(shell),
            KeyCode::KeyE if clipping => {}
            KeyCode::KeyE => self.enter_clip(shell),
            _ => return false,
        }
        true
    }

    fn action(&mut self, shell: &mut Shell, action: Action) -> bool {
        // (The viewer's are `claim`'s.)
        if self.up_next || self.watching.is_some() || self.asking.is_some() {
            return false;
        }
        match action {
            // (In the queue Delete takes the entry out of it: its file stays.)
            Action::Delete if self.in_queue => self.remove_entry(shell),
            Action::Delete if !shell.nav.on_field() && !self.picks.is_empty() => self.ask_delete_picked(shell),
            Action::Delete if !shell.nav.on_field() && self.selected.is_some() => self.ask_delete(shell),
            Action::Alternate if !shell.nav.on_field() => self.open_menu(shell),
            _ => return false,
        }
        true
    }

    /// The viewer has no focus to move (docs/design/app-ui.md §2.100): Left and Right always seek, five seconds; Enter,
    /// Space and the pad's A and north play and pause; the shoulders (and the keys bound to L and R) go a round; Up
    /// and Down change the speed; the pad's START opens the ⋯ menu. In the clip mode its controls are a scope the
    /// keys go through (Up, Down, Tab, Enter: `Clip::open`), and the shoulders set the range's start and end; Left
    /// and Right still seek. Back is the shell's; the popup up next has its own keys.
    fn claim(&mut self, shell: &mut Shell, action: Action) -> bool {
        if self.up_next || self.asking.is_some() {
            return false;
        }
        let clipping = self.clip.is_some();
        let Some(w) = &mut self.watching else { return false };
        // (The builds shown are what Up, Down and the pages scroll.)
        if let Some(by) = crate::input::scroll_of(action)
            && let Some(moved) = w.scroll_builds(shell, by)
        {
            if moved {
                shell.sound.play(Cue::Cursor);
            }
            return true;
        }
        match action {
            Action::Back => return false,
            Action::Left => w.skip(-SKIP),
            Action::Right => w.skip(SKIP),
            Action::Alternate => w.toggle(),
            Action::Menu => self.open_more(shell),
            Action::Previous | Action::Next if clipping => self.set_here(shell, action == Action::Next),
            Action::Previous => w.round(-1),
            Action::Next => w.round(1),
            _ if clipping => return false,
            Action::Confirm => w.toggle(),
            Action::Up | Action::Down => {
                let at = w.speed() + if action == Action::Up { 1 } else { -1 };
                if (0..4).contains(&at) {
                    w.choose_speed(shell, at);
                } else {
                    shell.sound.play(Cue::Refused);
                }
            }
            // (Tab, the pages, Delete: nothing, with no focus to move.)
            _ => {}
        }
        true
    }

    fn scroll_view(&mut self, shell: &mut Shell, by: crate::input::Scroll) -> Option<bool> {
        self.watching.as_ref()?.scroll_builds(shell, by)
    }

    fn back(&mut self, shell: &mut Shell) -> bool {
        if self.close_asking(shell).is_some() {
            return true;
        }
        if self.sheet {
            self.close_sheet(shell);
            return true;
        }
        if self.up_next {
            self.close_up_next(shell);
            return true;
        }
        if let Some(w) = &mut self.watching
            && w.hide_builds(shell)
        {
            return true;
        }
        if self.clip.is_some() {
            self.leave_clip(shell);
            return true;
        }
        if self.watching.is_some() {
            // (From the queue, its head is the one chosen in it: the replay watched stays there where it wasn't played to
            // its end.)
            if std::mem::take(&mut self.queued) {
                self.queue_chosen = 0;
            }
            self.stop_watching(shell);
            return true;
        }
        if self.opening.take().is_some() && shell.loading_battle() {
            shell.cancel_loading();
            return true;
        }
        if !self.picks.is_empty() {
            self.pick_all(shell, false);
            return true;
        }
        false
    }

    fn answered(&mut self, shell: &mut Shell, tag: &str, choice: usize) {
        if tag == "clear" && choice == 1 {
            if let Some(queue) = self.queue_mut(shell) {
                queue.clear();
            }
            self.queue_chosen = 0;
            self.close_sheet(shell);
            self.fill_queue(shell);
            self.to_list(shell);
            return;
        }
        if tag == "delete-picked" && choice == 1 {
            return self.delete_picked(shell);
        }
        if tag != "delete" || choice != 1 {
            return;
        }
        let Some(path) = self.selected.clone() else { return };
        match nettai_files::remove_file(&path) {
            Ok(()) => {
                // The row after it takes its place.
                let at = self.rows.iter().position(|&i| self.library.entries[i].path == path);
                self.library.entries.retain(|e| e.path != path);
                self.selected = None;
                self.fill(shell);
                if let Some(at) = at.filter(|_| !self.rows.is_empty()) {
                    let at = at.min(self.rows.len() - 1);
                    self.selected = Some(self.library.entries[self.rows[at]].path.clone());
                    self.fill(shell);
                    shell.nav.focus(Control::List, at as i32);
                }
                self.library.list(&crate::replays::folder());
            }
            Err(why) => {
                crate::errors::log(&format!("deleting {}", path.display()), &why);
                shell.fail(UserError::Other);
            }
        }
    }

    fn battle(&mut self, shell: &mut Shell, event: BattleEvent) {
        let BattleEvent::Watching(viewer) = event else { return };
        let Some(path) = self.opening.take() else { return };
        let watching = Watching::new(viewer, path, self.sides.take(), self.inset_on, self.opening_ready.take());
        self.begin(shell, watching);
    }

    fn frame(&mut self, shell: &mut Shell, now: Instant, shown: bool) {
        if !self.started {
            self.answer_env(shell);
        }
        self.take_found(shell, shown);
        // (The content a replay was made on, where it isn't the game's own: on its way.)
        if shell.ready().is_some() {
            let listing = shown && self.watching.is_none() && !shell.loading_battle();
            self.follow_elsewhere(shell, listing);
        }
        // A video being made goes on whatever covers the window, as does the queue's next on its way, and a replay playing in a window that is drawn
        // keeps the display on with no key pressed. A replay in a window that isn't drawn stands still (the
        // frame is the shell's timer's then: `Shell::drawing`), and asks for nothing.
        self.follow_exports(shell);
        let busy = self.moving || !self.exports.over() || (shell.drawing && self.watching.as_ref().is_some_and(Watching::playing));
        if busy != self.awake {
            self.awake = busy;
            shell.stay_awake = busy;
        }
        if !shown || shell.loading_battle() {
            return;
        }
        if let Some(w) = &mut self.watching {
            // (In the clip mode Tab moves the focus.)
            let builds = (shell.keys.held | shell.pad.held(&shell.bindings)).contains(Acts::BUILDS);
            w.hold_builds(shell, builds && self.clip.is_none() && self.asking.is_none() && !self.up_next && shell.dialog.is_none());
            if shell.drawing { w.frame(shell, now) } else { w.rest(shell) }
            // The engine stopped short of the replay's end (as it played, or at a frame stepped or sought to):
            // the replay ends there, and the player is told so over the list.
            if let Some(why) = w.stopped() {
                crate::errors::log(&format!("watching {}", w.path().display()), &why);
                self.close_asking(shell);
                self.leave_clip(shell);
                self.queued = false;
                self.stop_watching(shell);
                shell.fail(UserError::Other);
                return;
            }
            self.follow_viewer(shell, now);
            self.follow_next(shell, now);
            return;
        }
        // (An import's: the replay is listed, and the focus is where it was going.)
        if self.arrived && shell.nav.going() == shell.nav.focused() {
            self.arrived = false;
            let ui = shell.ui();
            shell.nav.reveal_row(&ui, Control::List, ui.global::<ReplaysView>().get_chosen());
            if let Some(error) = self.refused.take() {
                shell.fail(error);
            }
        }
        self.ask_pictures(shell);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nettai_frontend::replay::End;

    /// A replay plays where content of the series it was made on is: the game's own, a bundle of the store,
    /// one the game's index lists (to download); else nowhere, and its reason says so.
    #[test]
    fn a_replay_plays_where_its_content_is() {
        let games = Games::read_of(Vec::new());
        let mut replays = Replays::default();
        // (The indexes as they are, not read again: a test has no window's loop to read them on.)
        replays.elsewhere.reread.extend(["test".to_string(), "other".to_string()]);
        let v = |minor| ContentVersion::new(1, minor, 4);
        let here = v(0).series();
        assert_eq!(replays.plays_on(&games, "test", here, here), Plays::Here);
        let stored = crate::contents::testing::store("test", "return 1", v(1));
        assert_eq!(replays.plays_on(&games, "test", here, v(1).series()), Plays::Stored(stored.dir));
        crate::contents::testing::list("test", v(2));
        assert_eq!(replays.plays_on(&games, "test", here, v(2).series()), Plays::Listed);
        assert_eq!(replays.plays_on(&games, "test", here, v(3).series()), Plays::Nowhere);
        // (Another game's: nowhere.)
        assert_eq!(replays.plays_on(&games, "other", here, v(1).series()), Plays::Nowhere);
    }

    /// A length is minutes and seconds, the seconds always two digits; the viewer's has two for the minutes
    /// too, so its box keeps its width.
    #[test]
    fn a_length_is_minutes_and_seconds() {
        assert_eq!(clock(Duration::from_secs(331), false), "5:31");
        assert_eq!(clock(Duration::from_secs(331), true), "05:31");
        assert_eq!(clock(Duration::from_millis(59_999), false), "0:59");
        assert_eq!(clock(Duration::from_secs(4000), true), "66:40");
    }

    /// A set's score is the recorder's: the rounds they won and lost, and how the set went for them (the
    /// library's result is side 0's). A set that didn't end is neither won nor lost.
    #[test]
    fn a_score_is_the_recorders() {
        let outcome = |rounds: &[Option<u8>], result| Outcome { ticks: 0, rounds: rounds.to_vec(), result, end: End::Set, diverged: None, stopped: None };
        let won = outcome(&[Some(0), Some(1), Some(0)], Some(BattleResult::Won));
        assert_eq!(score(&won, 0), (1, 2, 1));
        assert_eq!(score(&won, 1), (2, 1, 2));
        assert_eq!(score(&outcome(&[Some(1), None], Some(BattleResult::Drawn)), 1), (3, 1, 0));
        assert_eq!(score(&outcome(&[Some(1)], None), 0), (0, 0, 1));
    }
}
