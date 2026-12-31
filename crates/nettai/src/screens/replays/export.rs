//! A replay's export as video (docs/design/app-ui.md §2.96, §2.125; docs/app.md §16): one video's making, which is
//! nettai-frontend's (`video`) on a thread of its own ([`launch`]): it plays the replay through a viewer of its own there
//! and has the platform's codecs make the MP4 of the pictures and the sound; and the clip cut in the viewer ([`Clip`]).
//! What is asked of an export and the exports in their order are `exports.rs`'s.
//!
//! The thread tells how far it is and is told to stop through what the two share ([`Shared`]). The file takes its name
//! only once it is whole, the MP4's head put before its samples (`video`'s `Made`, the platform's `Stream::finish`):
//! stopped or failed, nothing of it is left.
//!
//! A clip is a range of the replay's ticks, shown on the viewer's bar between two handles: the whole match at first, then
//! any part by the handles (dragged, or set where the viewer is: SET START HERE, SET END HERE, the brackets, the
//! shoulders). It is always whole: its start before its end, both within the replay ([`moved`], [`set_here`]).

use nettai_ui::Control;
use super::{clock, name, played};
use crate::battle::pictured::{DeckPictures, Style};
use crate::errors::UserError;
use crate::replays::Summary;
use crate::shell::Shell;
use nettai_frontend::game::{Loaded, Sound};
use nettai_frontend::player::time_of;
use nettai_ui::ReplaysView;
use nettai_frontend::video::{Options, Over, Part, Progress, Sides, Titles};
use slint::ComponentHandle;
use std::ops::{ControlFlow, Range};
use std::path::{Path, PathBuf};
use tayne::files::Stream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// The sizes offered, in multiples of the frame's 240 by 160, and the one chosen at first. They are even: an
/// MP4 keeps its color at half the resolution, and at an odd multiple every pixel's edge fringes
/// (docs/frontend.md §8, "Video").
const SCALES: [u32; 3] = [2, 4, 6];
/// Those of a picture with the battle deck round it, by its height, which are videos' usual ones: a console's, and each of
/// two side by side's (no wider than codecs take).
const HEIGHTS: [u32; 3] = [720, 1080, 1440];
const HEIGHTS_BESIDE: [u32; 3] = [540, 720, 1080];
pub const FIRST_SIZE: usize = 1;
/// How many sizes are offered.
pub const SIZES: i32 = SCALES.len() as i32;

/// A video's size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    /// The game's frame so many times.
    Frame(u32),
    /// A picture so high and 16:9, the battle deck round it (the Modern style).
    Deck(u32),
}

impl Size {
    /// Each console's picture's.
    fn picture(self) -> (u32, u32) {
        match self {
            Size::Frame(scale) => (240 * scale, 160 * scale),
            Size::Deck(height) => (height * 16 / 9, height),
        }
    }

    pub fn label(self, sides: Sides) -> String {
        let (width, height) = self.picture();
        let width = width * sides.count() as u32;
        match self {
            Size::Frame(scale) => format!("{width} × {height} ({scale}×)"),
            Size::Deck(_) => format!("{width} × {height}"),
        }
    }
}

/// The sizes offered for a video of `sides`, as the battle's style has them.
pub fn sizes(shell: &Shell, sides: Sides) -> [Size; 3] {
    match (shell.settings.style().deck(), sides) {
        (false, _) => SCALES.map(Size::Frame),
        (true, Sides::SideBySide) => HEIGHTS_BESIDE.map(Size::Deck),
        (true, _) => HEIGHTS.map(Size::Deck),
    }
}

/// The clip mode's controls' scope (`Nav::open`): the keys go through them alone while it is on.
const SCOPE: crate::control::Part = crate::control::Part::Clip;

/// Where the folder last exported to is remembered (the settings' `remembered`).
pub const FOLDER: &str = "replays.export-folder";

/// The most of a path the options show (its middle is left out past it).
const PATH_SHOWN: usize = 42;

/// What an export's thread and the app share.
#[derive(Default)]
struct Shared {
    progress: Option<Progress>,
    done: Option<Result<(), nettai_frontend::video::Error>>,
}

/// An export under way. Dropped, it is stopped: the thread is told, and ends at its next frame, its file let go.
pub struct Running {
    stop: Arc<AtomicBool>,
    shared: Arc<Mutex<Shared>>,
}

/// What an export's thread and the app share, taken as the page's main thread may take a lock.
fn share(shared: &Mutex<Shared>) -> std::sync::MutexGuard<'_, Shared> {
    nettai_threads::lock(shared).unwrap_or_else(|e| e.into_inner())
}

impl Running {
    /// How far it is, if that changed since it was last asked, and how it ended, once it has.
    pub fn poll(&self) -> (Option<Progress>, Option<Result<(), nettai_frontend::video::Error>>) {
        let mut shared = share(&self.shared);
        (shared.progress.take(), shared.done.take())
    }
}

/// What is exported: a replay as `ready` plays it, from `side`'s console.
pub struct Job<'a> {
    pub ready: &'a crate::games::Ready,
    pub replay: &'a Path,
    pub summary: &'a Summary,
    pub size: Size,
    pub side: u8,
    pub sides: Sides,
    pub part: Part,
}

/// Export `job` on a thread of its own, written to `to` as it is made.
pub fn launch(shell: &Shell, job: Job, to: Stream) -> Result<Running, UserError> {
    let doing = format!("exporting {}", job.replay.display());
    let replay = crate::replays::read(job.replay).map_err(|why| UserError::of_replay_read(&doing, &why))?;
    // What the thread plays from: the game as the window shows it, shared.
    let game = game_for_thread(shell, job.ready, true);
    let music = crate::music::round_music(&shell.games, job.ready, &crate::music::Music::Background);
    let remixes = crate::remix::remixes(shell, job.ready);
    // The chapters ("Round 1"...) and the sound's tracks (each side's player) in the words the window shows.
    let titles = {
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        let rounds = (1..=job.summary.rounds.len() as i32).map(|n| view.invoke_chapter(n).into()).collect();
        Titles { rounds, sides: [0, 1].map(|side| name(&view, &job.summary.info, side)) }
    };
    let scale = if let Size::Frame(scale) = job.size { scale } else { 1 };
    let deck = matches!(job.size, Size::Deck(_)).then(|| {
        let game = game_for_thread(shell, job.ready, false);
        (Style::of(shell, &job.summary.head.game), game, job.size.picture())
    });
    let options = Options { scale, view: Some(job.side), sides: job.sides, part: job.part, titles };
    let (stop, shared) = (Arc::new(AtomicBool::new(false)), Arc::new(Mutex::new(Shared::default())));
    let (stopped, told) = (stop.clone(), shared.clone());
    let work = move || {
        let mut progress = |progress| {
            share(&told).progress = Some(progress);
            if stopped.load(Ordering::Relaxed) { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
        };
        // (Whole: the file kept, its head first. Canceled or failed: let go, nothing of it left.)
        // (`nettai_frontend::video::export`, its viewer with the backgrounds' music.)
        let result = nettai_frontend::viewer::Viewer::open_with(&game, &replay, options.view, music, remixes)
            .map_err(nettai_frontend::video::Error::Replay)
            .and_then(|mut viewer| {
                viewer.set_view(options.view.unwrap_or(viewer.view()));
                let decks = deck.map(|(style, game, size)| DeckPictures::start(style, game, &mut viewer, options.sides, size));
                let mut decks = decks.transpose().map_err(nettai_frontend::video::Error::Over)?;
                let over = decks.as_mut().map(|decks| decks as &mut dyn Over);
                nettai_frontend::video::write_mp4(&mut viewer, &options, over, to, &mut progress)
            })
            .and_then(|made| made.body.finish(made.head).map_err(nettai_frontend::video::Error::Disk));
        share(&told).done = Some(result);
    };
    match nettai_threads::spawn("export", work) {
        Ok(()) => Ok(Running { stop, shared }),
        Err(why) => {
            crate::errors::log(&doing, &why);
            Err(UserError::ExportFailed)
        }
    }
}

/// The folder videos go to: the one last exported to, at first the system's videos folder's `nettai`.
pub fn folder(shell: &Shell) -> PathBuf {
    shell.settings.remembered.get(FOLDER).map(PathBuf::from).unwrap_or_else(|| videos().join("nettai"))
}

/// The parts of a replay by its rounds: the whole match, and each round where there is more than one.
pub fn parts(summary: &Summary) -> Vec<Part> {
    let rounds = summary.rounds.len() as u32;
    std::iter::once(Part::Whole).chain((1..=rounds).filter(|_| rounds > 1).map(Part::Round)).collect()
}

/// A part's ticks.
pub fn ticks(summary: &Summary, part: &Part) -> Range<u32> {
    let length = summary.ticks.max(1);
    match part {
        Part::Whole => 0..length,
        Part::Round(n) => summary.rounds[*n as usize - 1]..summary.rounds.get(*n as usize).copied().unwrap_or(length),
        Part::Ticks(range) => range.clone(),
    }
}

/// A part as the Range's list says it, with its length.
pub fn label(view: &ReplaysView, summary: &Summary, part: &Part) -> String {
    let length = clock(time_of(ticks(summary, part).len() as u64), true).into();
    match part {
        Part::Whole => view.invoke_whole(length),
        Part::Round(n) => view.invoke_round_part(*n as i32, length),
        Part::Ticks(_) => view.invoke_clip_part(length),
    }
    .into()
}

/// A video's file in `folder`: the day the replay was played, the opponent, `part` of it where it isn't the whole
/// match, and the sides, with a number after it where a file of that name is there.
pub fn file_in(shell: &Shell, folder: &Path, summary: &Summary, part: &Part, sides: Sides) -> PathBuf {
    let ui = shell.ui();
    let info = &summary.info;
    let mut stem = file_safe(&format!("{} {}", played(&shell.i18n, info.when).file, name(&ui.global::<ReplaysView>(), info, info.side ^ 1)));
    stem.push_str(&match part {
        Part::Whole => String::new(),
        Part::Round(round) => format!(" round {round}"),
        Part::Ticks(range) => {
            // (Its start and end, as the bar's clock says them, with dots: a colon is no file's.)
            let at = |tick: u32| clock(time_of(tick as u64), true).replace(':', ".");
            format!(" part {}–{}", at(range.start), at(range.end))
        }
    });
    stem.push_str(match sides {
        Sides::One => "",
        Sides::Both => " both",
        Sides::SideBySide => " side by side",
    });
    (1..).map(|n| folder.join(if n == 1 { format!("{stem}.mp4") } else { format!("{stem} ({n}).mp4") })).find(|p| !nettai_files::exists(p)).expect("some number is free")
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The viewer's clip mode: the part of the replay watched that is to be exported, between the bar's handles.
pub struct Clip {
    path: PathBuf,
    summary: Summary,
    /// Its ticks: the start before the end, both within the replay.
    range: Range<u32>,
}

/// `range` with its start (or, `end`, its end) moved to `tick` and held there: the start a tick before the end at
/// least, both within the replay's `length` ticks. (A handle dragged stops at the other.)
pub fn moved(range: &Range<u32>, length: u32, end: bool, tick: u32) -> Range<u32> {
    let length = length.max(1);
    let (start, stop) = (range.start.min(length - 1), range.end.clamp(1, length));
    if end { start..tick.clamp(start + 1, length) } else { tick.min(stop - 1)..stop }
}

/// `range` with its start (or, `end`, its end) set at `tick`, where the viewer is (SET START HERE, SET END HERE):
/// where that passes the other end, the other end goes to the replay's edge, its end (or its start).
pub fn set_here(range: &Range<u32>, length: u32, end: bool, tick: u32) -> Range<u32> {
    let length = length.max(1);
    if end {
        let tick = tick.clamp(1, length);
        (if range.start < tick { range.start } else { 0 })..tick
    } else {
        let tick = tick.min(length - 1);
        tick..(if range.end > tick { range.end.min(length) } else { length })
    }
}

/// The system's folder for videos.
fn videos() -> PathBuf {
    // (In the browser a video is made in the app's files and downloaded: `Shell::saved`. On a phone it is made in
    // the app's temporary folder and handed over once whole: the share sheet, or the save dialog.)
    if cfg!(target_arch = "wasm32") {
        return PathBuf::from("/videos");
    }
    if cfg!(any(target_os = "ios", target_os = "android")) {
        return nettai_files::folders::temporary().unwrap_or_default().join("outgoing");
    }
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let home = if cfg!(target_os = "windows") { var("USERPROFILE") } else { var("HOME") };
    let found = if cfg!(target_os = "macos") {
        home.map(|h| h.join("Movies"))
    } else if cfg!(target_os = "windows") {
        home.map(|h| h.join("Videos"))
    } else {
        var("XDG_VIDEOS_DIR").or_else(|| home.map(|h| h.join("Videos")))
    };
    found.unwrap_or_default()
}

/// `text` as a file's name may hold it.
fn file_safe(text: &str) -> String {
    let kept: String = text.chars().map(|c| if c.is_control() || "/\\:*?\"<>|".contains(c) { ' ' } else { c }).collect();
    kept.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A path as the options show it: from the player's home where it is in it, its middle left out where it is
/// long; on a phone, whose box is short, the file's name alone.
pub fn shown(path: &Path, phone: bool) -> String {
    if phone {
        return path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    }
    let home = std::env::var_os(if cfg!(target_os = "windows") { "USERPROFILE" } else { "HOME" }).map(PathBuf::from);
    let text = home.and_then(|h| path.strip_prefix(h).ok().map(|p| p.display().to_string())).unwrap_or_else(|| path.display().to_string());
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= PATH_SHOWN {
        return text;
    }
    let (head, tail) = (PATH_SHOWN / 3, PATH_SHOWN - PATH_SHOWN / 3 - 1);
    chars[..head].iter().chain(['…'].iter()).chain(chars[chars.len() - tail..].iter()).collect()
}

/// The game as the window shows it (the language, the graphics enhancements, the text as the settings have it), for a thread
/// of its own to play a replay on: the export's with the game's own sound, the bar's previews' with none.
pub fn game_for_thread(shell: &Shell, ready: &crate::games::Ready, sound: bool) -> Loaded {
    let enhancements = shell.settings.enhancements();
    Loaded {
        game: ready.loaded.game.clone(),
        graphics: ready.graphics(shell.i18n.code),
        enhancements,
        font: ready.loaded.font_in(shell.i18n.code).filter(|_| enhancements.wants_font()),
        // (With the game's own songs, the backgrounds' music played in their place round by round, as the replay
        // plays in the viewer: the pick is Practice's alone.)
        sound: if sound {
            ready.loaded.sound.as_ref().map(|s| Sound { bank: s.bank.clone(), songs: s.songs.clone(), report: Default::default() })
        } else {
            None
        },
    }
}

impl Clip {
    /// Begin the clip mode for the replay at `path`, the whole match between the handles.
    pub fn open(shell: &mut Shell, path: &Path, summary: &Summary) -> Clip {
        let clip = Clip { path: path.to_path_buf(), summary: summary.clone(), range: 0..summary.ticks.max(1) };
        clip.show(shell);
        shell.ui().global::<ReplaysView>().set_clipping(true);
        // (Its controls are the keys' alone, as a dialog's are, the focus on SET START HERE: the viewer under it has no
        // focus, its keys its own.)
        shell.nav.open(SCOPE, crate::nav::Key::new(Control::ClipStartHere, 0));
        clip
    }

    pub fn close(self, shell: &mut Shell) {
        shell.ui().global::<ReplaysView>().set_clipping(false);
        shell.nav.close(SCOPE);
    }

    /// The replay it is of.
    pub fn of(&self) -> (PathBuf, Summary) {
        (self.path.clone(), self.summary.clone())
    }

    /// What it is of the replay: a round, or the whole match, where it is just that.
    pub fn part(&self) -> Part {
        parts(&self.summary).into_iter().find(|part| ticks(&self.summary, part) == self.range).unwrap_or(Part::Ticks(self.range.clone()))
    }

    /// Where a handle is: the clip's start, or (`end`) its end.
    pub fn handle(&self, end: bool) -> u32 {
        if end { self.range.end } else { self.range.start }
    }

    /// A handle dragged to `tick`, held by the other and the replay's ends: where it is then.
    pub fn drag(&mut self, shell: &Shell, end: bool, tick: u32) -> u32 {
        self.range = moved(&self.range, self.summary.ticks, end, tick);
        self.show(shell);
        self.handle(end)
    }

    /// A handle set at `tick`, where the viewer is (SET START HERE, SET END HERE): the other goes to the replay's
    /// edge where this one would pass it.
    pub fn here(&mut self, shell: &Shell, end: bool, tick: u32) {
        self.range = set_here(&self.range, self.summary.ticks, end, tick);
        self.show(shell);
    }

    /// Set the view from it.
    pub fn show(&self, shell: &Shell) {
        let ui = shell.ui();
        let view = ui.global::<ReplaysView>();
        let at = |tick: u32| clock(time_of(tick as u64), true);
        view.set_clip_range(format!("{}–{}", at(self.range.start), at(self.range.end)).into());
        view.set_clip_length(clock(time_of(self.range.len() as u64), false).into());
        let length = self.summary.ticks.max(1) as f32;
        view.set_range_start(self.range.start as f32 / length);
        view.set_range_end(self.range.end as f32 / length);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A file's name holds nothing a file system refuses, and no run of spaces.
    #[test]
    fn a_name_is_safe_for_a_file() {
        assert_eq!(file_safe("2026-10-11 a/b\\c: d?"), "2026-10-11 a b c d");
        assert_eq!(file_safe("  ネット\tバトラー "), "ネット バトラー");
        assert_eq!(file_safe(""), "");
    }

    /// A long path is shown with its start and its end, its middle left out; a short one whole.
    #[test]
    fn a_long_path_keeps_its_ends() {
        let path = Path::new("/a/folder/with/a/long/name/and/another/inside/it/2026-10-11 someone round 2.mp4");
        let long = shown(path, false);
        assert_eq!(long.chars().count(), PATH_SHOWN);
        assert!(long.starts_with("/a/folder/with") && long.ends_with("someone round 2.mp4") && long.contains('…'), "{long}");
        assert_eq!(shown(Path::new("/videos/a.mp4"), false), "/videos/a.mp4");
        assert_eq!(shown(path, true), "2026-10-11 someone round 2.mp4");
    }

    /// A handle dragged is held: the start stays a tick before the end at least, and both stay within the
    /// replay, however far it is taken.
    #[test]
    fn a_handle_is_held_by_the_other_and_the_ends() {
        let length = 1000;
        let range = 100..500;
        // Within: where it is taken.
        assert_eq!(moved(&range, length, false, 250), 250..500);
        assert_eq!(moved(&range, length, true, 750), 100..750);
        // Past the other: a tick before it, or after.
        assert_eq!(moved(&range, length, false, 500), 499..500);
        assert_eq!(moved(&range, length, false, 900), 499..500);
        assert_eq!(moved(&range, length, true, 100), 100..101);
        assert_eq!(moved(&range, length, true, 0), 100..101);
        // Past the replay's ends: at them.
        assert_eq!(moved(&range, length, true, 5000), 100..1000);
        assert_eq!(moved(&range, length, false, 0), 0..500);
        // (A range already at an end, taken on: as it was.)
        assert_eq!(moved(&(0..1000), length, true, 1001), 0..1000);
        assert_eq!(moved(&(999..1000), length, false, 1000), 999..1000);
        // (Nothing makes it empty or reversed, whatever is asked.)
        for (start, end) in [(0, 1), (0, 1000), (998, 999), (999, 1000), (500, 501)] {
            for tick in [0, 1, 499, 500, 501, 999, 1000, u32::MAX] {
                for end_moved in [false, true] {
                    let r = moved(&(start..end), length, end_moved, tick);
                    assert!(r.start < r.end && r.end <= length, "{start}..{end}, {} to {tick}: {r:?}", if end_moved { "end" } else { "start" });
                }
            }
        }
    }

    /// SET START HERE and SET END HERE put the handle where the viewer is; where that passes the other handle, the
    /// other goes to the replay's edge, so the range is still whole and holds the time set.
    #[test]
    fn here_moves_the_other_handle_aside() {
        let length = 1000;
        let range = 100..500;
        assert_eq!(set_here(&range, length, false, 300), 300..500);
        assert_eq!(set_here(&range, length, true, 300), 100..300);
        // Past the end: the end goes to the replay's.
        assert_eq!(set_here(&range, length, false, 700), 700..1000);
        assert_eq!(set_here(&range, length, false, 500), 500..1000);
        // Before the start: the start goes to the replay's.
        assert_eq!(set_here(&range, length, true, 50), 0..50);
        assert_eq!(set_here(&range, length, true, 100), 0..100);
        // At the replay's very ends: a tick from them.
        assert_eq!(set_here(&range, length, false, 1000), 999..1000);
        assert_eq!(set_here(&range, length, true, 0), 0..1);
        for tick in [0, 1, 500, 999, 1000, u32::MAX] {
            for end in [false, true] {
                let r = set_here(&range, length, end, tick);
                assert!(r.start < r.end && r.end <= length, "{tick}: {r:?}");
            }
        }
    }

    /// The sizes offered are even multiples of the frame, the first one four times.
    #[test]
    fn the_sizes_are_even() {
        assert!(SCALES.iter().all(|s| s % 2 == 0));
        assert_eq!(SCALES[FIRST_SIZE], 4);
        assert_eq!(Size::Frame(4).label(Sides::One), "960 × 640 (4×)");
        assert_eq!(Size::Frame(4).label(Sides::Both), "960 × 640 (4×)");
        assert_eq!(Size::Frame(4).label(Sides::SideBySide), "1920 × 640 (4×)");
        assert_eq!(Size::Deck(1080).label(Sides::Both), "1920 × 1080");
        assert_eq!(Size::Deck(720).label(Sides::SideBySide), "2560 × 720");
    }
}
