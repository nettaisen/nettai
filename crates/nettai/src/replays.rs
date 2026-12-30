//! The replays folder, read off the window's thread (docs/app.md §16): what the Replays screen lists and the
//! main menu's reel plays.
//!
//! Nothing here runs on the frame path. A [`Library`] has a thread of its own, started when it is first asked
//! something, which lists the folder (each file read and its head, info and length kept: [`Entry`]), plays a
//! replay out for what a tile says of it ([`Library::play`], [`Seen`]: with no picture or sound), and makes the
//! tiles' pictures: a still of its moment ([`Library::still`], kept between runs: [`stills`]) and the faces of those
//! who fought ([`Library::face`]). The screen asks, and takes what was found at its next frame
//! ([`Library::poll`]). A file that doesn't read is listed with why ([`Entry::read`]), never a failure of the
//! listing; a replay that isn't played here is told as its outcome ([`Played`]). What playing out gave is kept
//! between runs ([`cache`]), so that a replay is played out once, not at every start.
//!
//! The main menu's reel has a smaller thing, [`Reel`]: the selected game's latest few replays, read on a thread
//! as the menu shows, then handed out one after another.

pub mod cache;
mod stills;

use crate::builds::portraits::{Portraits, Whose};
use cache::{Cache, Id};
use nettai_battle::{Battle, Content};
use nettai_battle::battle::mode;
use nettai_frontend::game::{Graphics, Enhancements};
use nettai_frontend::replay::{Info, Outcome, ReadError, Refused, Replay};
use nettai_content_api::{FormHandle, NaviHandle};
use nettai_frontend::viewer::Viewer;
use nettai_render::figures::{self, Shape};
use nettai_render::graphics::GameGraphics;
use nettai_render::pictures::Image;
use nettai_render::vfont::{TextRenderer, VectorFont};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use web_time::{Instant, SystemTime, UNIX_EPOCH};

/// The replays the reel goes through: the latest few.
const REEL: usize = 5;

/// How long after the hardest hit a replay's still is of, in ticks: the hit is on the screen then.
const AFTER_HIT: u32 = 6;

/// The folder the replays are listed from: `crate::paths::replays`. (The screenshot pass has replays of its
/// own, in its folder's `replays`: its pictures don't depend on what the player has recorded.)
pub fn folder() -> PathBuf {
    match std::env::var_os("NETTAI_TOUR") {
        Some(tour) => PathBuf::from(tour).join("replays"),
        None => crate::paths::replays(),
    }
}

/// Where what playing replays out gave is kept between runs ([`cache`]): beside the settings. (The screenshot
/// pass keeps its own in its folder.)
pub fn cache_file() -> PathBuf {
    match std::env::var_os("NETTAI_TOUR") {
        Some(tour) => PathBuf::from(tour).join("replays-played.toml"),
        None => crate::paths::settings().with_file_name("replays-played.toml"),
    }
}

/// Which file an entry was read from: one written again since (a recording that went on) is another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
}

/// What a replay's file says of itself, without playing it.
#[derive(Clone, Debug)]
pub struct Summary {
    /// The engine, the game and the content it plays on.
    pub head: nettai_replay::Head,
    pub info: Info,
    /// Its length, in ticks.
    pub ticks: u32,
    /// Its rounds (each one's first tick).
    pub rounds: Vec<u32>,
}

impl Summary {
    fn of(replay: Replay) -> Summary {
        Summary { ticks: replay.ticks.len() as u32, rounds: replay.round_starts(), head: replay.head, info: replay.info }
    }
}

/// A file of the replays folder.
#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub stamp: Stamp,
    /// When it was played, in seconds since 1970: its info's, or for a file that doesn't read (or says no
    /// time) the time it was last written.
    pub when: u64,
    /// What it says, or why it doesn't read.
    pub read: Result<Summary, ReadError>,
    /// The game its head names, where the head reads (of a file whose rest doesn't, too); none where even
    /// that can't be read.
    pub game: Option<String>,
    /// Its bytes, hashed ([`cache::digest`]); none if they couldn't be read.
    pub digest: Option<u64>,
}

impl Entry {
    fn key(&self) -> Key {
        (self.path.clone(), self.stamp)
    }
}

type Key = (PathBuf, Stamp);

/// What playing a replay out gave, for its tile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub outcome: Outcome,
    /// Each side's navi, by its key in the content.
    pub navis: [String; 2],
    /// The form each side fought in the longest but the one it began in (a Cross, a soul, a beast); none: it took none.
    pub forms: [Option<String>; 2],
    /// The tick its still is of: a little after the hardest hit.
    pub moment: u32,
}

/// What playing a replay out made: what happened in it, or why it isn't played here.
pub type Played = Result<Seen, Refused>;

/// What a face is made with: the game's portraits and its own faces.
#[derive(Clone)]
pub struct Faces {
    pub portraits: Arc<Portraits>,
    pub graphics: Arc<GameGraphics>,
    pub content: Arc<Content>,
}

/// A face on a tile: whose, how large in display pixels (none: the game's own is shown), and on which side of it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FaceOf {
    pub navi: String,
    pub form: Option<String>,
    pub size: Option<(u32, u32)>,
    pub left: bool,
}

/// What a still is drawn with: the game's graphics in the language shown, and the graphics enhancements the settings
/// say.
#[derive(Clone)]
pub struct Look {
    pub graphics: Graphics,
    pub enhancements: Enhancements,
    pub font: Option<Arc<VectorFont>>,
    pub language: &'static str,
}

enum Job {
    List(PathBuf),
    Play(Key, Id, Arc<Content>),
    Still(Key, StillOf),
    Face(FaceOf, Box<Faces>),
}

/// A still to make: of which file on which content, from which side's console, at which tick.
struct StillOf {
    id: Id,
    side: u8,
    moment: u32,
    content: Arc<Content>,
    look: Box<Look>,
}

enum Told {
    Listed(Vec<Entry>),
    /// What a replay's playing out gave, and whether it was kept from before.
    Played(Key, Played, bool),
    Still(Key, Option<Image>),
    Face(FaceOf, Option<Image>),
}

/// What [`Library::poll`] says was found since the last.
pub enum Found {
    /// The folder was listed: [`Library::entries`] is new.
    Listed,
    /// A replay was played out: [`Library::played`] has it.
    Played(PathBuf),
    /// A replay's still (none: it isn't played here).
    Still(PathBuf, Option<Image>),
    /// A face (none: there is none of it).
    Face(FaceOf, Option<Image>),
}

/// The replays folder as last listed, and what was found of its replays.
#[derive(Default)]
pub struct Library {
    /// Where what playing out gave is kept between runs (none: it isn't).
    pub cache: Option<PathBuf>,
    worker: Option<(Sender<Job>, Receiver<Told>)>,
    /// The files, newest first.
    pub entries: Vec<Entry>,
    /// The folder was listed at least once.
    pub listed: bool,
    played: HashMap<Key, Played>,
    /// What the thread was asked to play out and hasn't yet.
    asked: HashSet<Key>,
    /// `NETTAI_PLAY_STATS`: since when the folder is being listed and its replays' outcomes found, and how many
    /// were played out and how many kept from before.
    stats: Option<(Instant, u32, u32)>,
}

impl Library {
    fn ask(&mut self, job: Job) {
        let cache = self.cache.clone();
        let (jobs, _) = self.worker.get_or_insert_with(|| {
            let (jobs, taken) = channel();
            let (tell, told) = channel();
            nettai_threads::spawn("replays", move || work(taken, tell, cache)).expect("a thread can be started");
            (jobs, told)
        });
        let _ = jobs.send(job);
    }

    /// List `dir` again (a match just recorded is there): [`Found::Listed`] says when.
    pub fn list(&mut self, dir: &Path) {
        if self.stats.is_none() && std::env::var_os("NETTAI_PLAY_STATS").is_some() {
            self.stats = Some((Instant::now(), 0, 0));
        }
        self.ask(Job::List(dir.to_path_buf()));
    }

    /// Play `entry` out on `content` (whose hash is `hash`), if that wasn't done or asked, or take what it gave
    /// from what is kept: [`Found::Played`] says when.
    pub fn play(&mut self, entry: &Entry, content: &Arc<Content>, hash: u64) {
        let key = entry.key();
        let Some(file) = entry.digest else { return };
        if self.played.contains_key(&key) || !self.asked.insert(key.clone()) {
            return;
        }
        self.ask(Job::Play(key, Id { file, content: hash }, content.clone()));
    }

    /// What playing `entry` out made, once it was.
    pub fn played(&self, entry: &Entry) -> Option<&Played> {
        self.played.get(&(entry.path.clone(), entry.stamp))
    }

    /// Make a still of `entry` from `side`'s console at its `moment`, or take the one kept: [`Found::Still`] brings it.
    /// Those asked for last are made first.
    pub fn still(&mut self, entry: &Entry, side: u8, moment: u32, content: &Arc<Content>, look: Look) {
        let Some(file) = entry.digest else { return };
        let id = Id { file, content: content.hash().0 };
        self.ask(Job::Still(entry.key(), StillOf { id, side, moment, content: content.clone(), look: Box::new(look) }));
    }

    /// Make a face: [`Found::Face`] brings it.
    pub fn face(&mut self, of: FaceOf, faces: Faces) {
        self.ask(Job::Face(of, Box::new(faces)));
    }

    /// Take what the thread found since the last call.
    pub fn poll(&mut self) -> Vec<Found> {
        let mut found = Vec::new();
        let Some((_, told)) = &self.worker else { return found };
        while let Ok(told) = told.try_recv() {
            match told {
                Told::Listed(entries) => {
                    self.entries = entries;
                    self.listed = true;
                    // (What was found of files that are gone, or written again, is of no use.)
                    let there: HashSet<Key> = self.entries.iter().map(Entry::key).collect();
                    self.played.retain(|key, _| there.contains(key));
                    found.push(Found::Listed);
                }
                Told::Played(key, played, kept) => {
                    self.asked.remove(&key);
                    found.push(Found::Played(key.0.clone()));
                    self.played.insert(key, played);
                    if let Some((since, out, from_before)) = &mut self.stats {
                        *if kept { &mut *from_before } else { &mut *out } += 1;
                        if self.asked.is_empty() {
                            eprintln!("replays stats: {} files listed, the outcomes of the {} asked for found in {:.2?} ({out} played out, {from_before} kept from before)", self.entries.len(), *out + *from_before, since.elapsed());
                            self.stats = None;
                        }
                    }
                }
                Told::Still(key, picture) => found.push(Found::Still(key.0, picture)),
                Told::Face(of, picture) => found.push(Found::Face(of, picture)),
            }
        }
        found
    }
}

/// The thread: a listing first, then the faces, then the stills, the last asked for first, then the replays to play out, oldest asked
/// first. What playing one out gave is kept in `cache_file`'s cache, and one kept is told at once; the cache is
/// written whenever the thread has nothing to do.
fn work(jobs: Receiver<Job>, tell: Sender<Told>, cache_file: Option<PathBuf>) {
    let stats = std::env::var_os("NETTAI_PLAY_STATS").is_some();
    let stills = cache_file.as_deref().map(stills::Stills::beside);
    let mut cache = cache_file.map(Cache::load);
    let mut listing: Option<PathBuf> = None;
    let mut faces: VecDeque<(FaceOf, Box<Faces>)> = VecDeque::new();
    let mut shots: Vec<(Key, StillOf)> = Vec::new();
    let mut plays: VecDeque<(Key, Id, Arc<Content>)> = VecDeque::new();
    // (What the last listing read: a file as it was then is not read again. None before the first: the cache
    // keeps all it holds until the folder is known.)
    let mut known: Option<HashMap<PathBuf, Entry>> = None;
    loop {
        // What was asked meanwhile; with nothing to do, wait for the next.
        let idle = listing.is_none() && faces.is_empty() && shots.is_empty() && plays.is_empty();
        if idle {
            if let (Some(cache), Some(known)) = (&mut cache, &known) {
                let listed: HashSet<u64> = known.values().filter_map(|e| e.digest).collect();
                cache.save(|file| listed.contains(&file));
                if let Some(stills) = &stills {
                    stills.keep(|file| listed.contains(&file));
                }
            }
        }
        let mut next = if idle { jobs.recv().ok() } else { jobs.try_recv().ok() };
        if idle && next.is_none() {
            return;
        }
        while let Some(job) = next {
            match job {
                Job::List(dir) => listing = Some(dir),
                Job::Play(key, id, content) => match cache.as_ref().and_then(|c| c.get(&id)) {
                    Some(kept) => {
                        if tell.send(Told::Played(key, Ok(kept.clone()), true)).is_err() {
                            return;
                        }
                    }
                    None => plays.push_back((key, id, content)),
                },
                Job::Still(key, of) => {
                    shots.retain(|(asked, _)| *asked != key);
                    shots.push((key, of));
                }
                Job::Face(of, with) => faces.push_back((of, with)),
            }
            next = jobs.try_recv().ok();
        }
        let told = if let Some(dir) = listing.take() {
            let began = Instant::now();
            let was = known.take().unwrap_or_default();
            let entries = list(&dir, &was);
            if stats {
                let read = entries.iter().filter(|e| !was.get(&e.path).is_some_and(|w| w.stamp == e.stamp)).count();
                eprintln!("replays stats: {} files listed ({read} of them read) in {:.2?}; {} outcomes kept", entries.len(), began.elapsed(), cache.as_ref().map_or(0, Cache::len));
            }
            known = Some(entries.iter().map(|e| (e.path.clone(), e.clone())).collect());
            Told::Listed(entries)
        } else if let Some((of, with)) = faces.pop_front() {
            let picture = guarded(|| face(&of, &with)).flatten();
            Told::Face(of, picture)
        } else if let Some((key, of)) = shots.pop() {
            let name = stills::name(&of.id, of.side, of.moment, &of.look);
            let kept = stills.as_ref().and_then(|s| s.read(&name));
            let began = Instant::now();
            let picture = kept.or_else(|| {
                let made = guarded(|| still_of(&key.0, &of)).flatten();
                if stats {
                    eprintln!("replays stats: a still at tick {} made in {:.2?}", of.moment, began.elapsed());
                }
                if let (Some(stills), Some(picture)) = (&stills, &made) {
                    stills.write(&of.id, &name, picture);
                }
                made
            });
            Told::Still(key, picture)
        } else if let Some((key, id, content)) = plays.pop_front() {
            let played = guarded(|| play(&key.0, &content)).unwrap_or_else(|| Err(Refused::BadMatch("playing it out stopped the engine".into())));
            if let (Some(cache), Ok(seen)) = (&mut cache, &played) {
                cache.put(id, seen.clone());
            }
            Told::Played(key, played, false)
        } else {
            continue;
        };
        if tell.send(told).is_err() {
            return;
        }
    }
}

/// Run `f`; none if it panicked (the engine stopping on a replay's match is that replay's, not the thread's).
fn guarded<T>(f: impl FnOnce() -> T) -> Option<T> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok()
}

/// The replays in `dir`, newest first: each file read, but one that is as `known` has it.
fn list(dir: &Path, known: &HashMap<PathBuf, Entry>) -> Vec<Entry> {
    let Ok(read) = nettai_files::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<Entry> = read.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == nettai_frontend::replay::EXTENSION)).filter_map(|path| entry(path, known)).collect();
    out.sort_by(|a, b| b.when.cmp(&a.when).then_with(|| b.path.cmp(&a.path)));
    out
}

fn entry(path: PathBuf, known: &HashMap<PathBuf, Entry>) -> Option<Entry> {
    let meta = nettai_files::metadata(&path).ok()?;
    let stamp = Stamp { len: meta.len(), modified: meta.modified().ok() };
    if let Some(was) = known.get(&path).filter(|e| e.stamp == stamp) {
        return Some(was.clone());
    }
    let (read, game, digest) = match nettai_files::read(&path) {
        Ok(bytes) => {
            let read = Replay::read(&bytes).map(Summary::of);
            // (A file whose rest doesn't read may still say whose it is.)
            let game = match &read {
                Ok(s) => Some(s.head.game.clone()),
                Err(_) => nettai_replay::Head::read(&bytes).map(|h| h.game),
            };
            (read, game, Some(cache::digest(&bytes)))
        }
        Err(e) => (Err(ReadError::Damaged(format!("{}: {e}", path.display()))), None, None),
    };
    let written = || stamp.modified.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    let when = read.as_ref().ok().map(|s| s.info.when).filter(|&w| w > 0).unwrap_or_else(written);
    Some(Entry { path, stamp, when, read, game, digest })
}

/// Keep the replay in `bytes`, a file of the player's named `name`, in folder `dir`: where it is, and its game. One
/// that `known` (what the folder was last found to hold) has already is not kept twice; a name taken is numbered. A
/// file that doesn't read as a replay isn't kept.
pub fn import(bytes: &[u8], name: &str, dir: &Path, known: &[Entry]) -> Result<(PathBuf, String), ImportError> {
    let game = Replay::read(bytes).map_err(ImportError::Read)?.head.game;
    let digest = cache::digest(bytes);
    if let Some(had) = known.iter().find(|e| e.digest == Some(digest) && nettai_files::exists(&e.path)) {
        return Ok((had.path.clone(), game));
    }
    let extension = nettai_frontend::replay::EXTENSION;
    let stem = Path::new(name).file_stem().map(|s| s.to_string_lossy().into_owned()).filter(|s| !s.is_empty()).unwrap_or_else(|| "replay".into());
    let mut path = dir.join(format!("{stem}.{extension}"));
    for n in 2.. {
        if !nettai_files::exists(&path) {
            break;
        }
        path = dir.join(format!("{stem}-{n}.{extension}"));
    }
    nettai_files::create_dir_all(dir).and_then(|()| nettai_files::write(&path, bytes)).map_err(|e| ImportError::Write(format!("{}: {e}", path.display())))?;
    Ok((path, game))
}

/// The bytes of the player's file at `path`, to be imported. (One that can't be read at all is a damaged one.)
pub fn read_bytes(path: &Path) -> Result<Vec<u8>, ImportError> {
    nettai_files::read(path).map_err(|e| ImportError::Read(ReadError::Damaged(format!("{}: {e}", path.display()))))
}

/// Why a file wasn't kept as a replay: it doesn't read as one, or it couldn't be written.
#[derive(Debug)]
pub enum ImportError {
    Read(ReadError),
    Write(String),
}

/// A replay's file, read. (One that can't be read at all is a damaged one.)
pub fn read(path: &Path) -> Result<Replay, ReadError> {
    let bytes = nettai_files::read(path).map_err(|e| ReadError::Damaged(format!("{}: {e}", path.display())))?;
    Replay::read(&bytes)
}

fn play(path: &Path, content: &Arc<Content>) -> Played {
    let replay = read(path).map_err(|e| Refused::BadMatch(e.to_string()))?;
    let mut watch = Watch::default();
    let outcome = nettai_frontend::replay::play_out_with(content, &replay, |b| watch.tick(b))?;
    let moment = watch.moment(outcome.ticks as u32);
    let navis = watch.navi.map(|n| n.map(|n| content.defs.navi(n).key.to_string()).unwrap_or_default());
    let forms = watch.longest().map(|f| f.map(|f| content.defs.form(f).key.to_string()));
    Ok(Seen { outcome, navis, forms, moment })
}

/// What is noted of a replay as it is played out: whose faces its tile has and which moment its still is of.
#[derive(Default)]
struct Watch {
    /// The ticks played, the battle's start being none.
    ticks: Option<u32>,
    navi: [Option<NaviHandle>; 2],
    began: [Option<FormHandle>; 2],
    /// The other forms each side fought in, and for how many ticks.
    wore: [Vec<(FormHandle, u32)>; 2],
    hp: [Option<u16>; 2],
    /// The hardest hit so far: what it took, and its tick.
    hit: Option<(u16, u32)>,
    fought: Option<u32>,
}

impl Watch {
    fn tick(&mut self, b: &Battle) {
        let tick = self.ticks.map_or(0, |t| t + 1);
        self.ticks = Some(tick);
        let fighting = b.round.mode == mode::FIGHTING;
        if fighting {
            self.fought.get_or_insert(tick);
        }
        for side in 0..2 {
            let form = b.stats[side].form;
            self.navi[side].get_or_insert(b.stats[side].navi);
            let began = *self.began[side].get_or_insert(form);
            if fighting && form != began {
                match self.wore[side].iter_mut().find(|(f, _)| *f == form) {
                    Some((_, ticks)) => *ticks += 1,
                    None => self.wore[side].push((form, 1)),
                }
            }
            // (Between rounds, and as a party's navi leaves the field, there is none to have lost any.)
            let hp = b.player(side as u8).filter(|_| fighting).map(|r| b.objects.get(r).hp);
            if let (Some(was), Some(now)) = (self.hp[side], hp)
                && was.saturating_sub(now) > self.hit.map_or(0, |(most, _)| most)
            {
                self.hit = Some((was - now, tick));
            }
            self.hp[side] = hp;
        }
    }

    fn longest(&self) -> [Option<FormHandle>; 2] {
        [0, 1].map(|side: usize| self.wore[side].iter().max_by_key(|(_, ticks)| *ticks).map(|(form, _)| *form))
    }

    /// The tick a still of the replay is of: just after its hardest hit; with none, as its first fight begins.
    fn moment(&self, ticks: u32) -> u32 {
        self.hit.map(|(_, tick)| tick + AFTER_HIT).or(self.fought).unwrap_or(ticks).min(ticks)
    }
}

/// A still, a frame three times the original's.
fn still_of(path: &Path, of: &StillOf) -> Option<Image> {
    let replay = read(path).ok()?;
    let look = &of.look;
    // (A still is a picture at rest: the background where the game puts it.)
    let renderer = look.graphics.renderer(Enhancements { motion: false, ..look.enhancements }, look.font.clone());
    let mut viewer = Viewer::with(&of.content, &replay, Some(of.side), renderer, None, None).ok()?;
    while viewer.position() < of.moment && viewer.step_forward() {}
    let frame = viewer.frame();
    let (width, height) = (stills::SCALE * nettai_render::compose::WIDTH, stills::SCALE * nettai_render::compose::HEIGHT);
    let mut buffer = vec![0; width * height];
    nettai_render::present::present(&frame, look.font.clone().map(TextRenderer::new).as_mut(), &mut buffer, width, height);
    let rgba = buffer.iter().flat_map(|px| [(px >> 16) as u8, (px >> 8) as u8, *px as u8, 0xFF]).collect();
    Some(Image { width: width as u32, height: height as u32, rgba })
}

/// A face: the form's art, else the navi's, looking in from its side of the tile and slanted at its inner end; where the
/// game's own are shown, or there is no art of either, the game's.
fn face(of: &FaceOf, with: &Faces) -> Option<Image> {
    let content = &with.content;
    let art = of.size.and_then(|(width, height)| {
        let shape = Shape { width, height, ..Shape::default() };
        let local = nettai_content_api::keys::local;
        let art = of.form.as_deref().and_then(|key| with.portraits.get(Whose::Face(local(key)), shape)).or_else(|| with.portraits.get(Whose::NaviFace(local(&of.navi)), shape))?;
        // (The slant is cut at the left: the left one's as it is mirrored.)
        let cut = figures::shaped(&figures::mirrored(&art), Shape { slant: height / 3, ..shape });
        Some(if of.left { figures::mirrored(&cut) } else { cut })
    });
    art.or_else(|| {
        let view = with.graphics.view();
        let form = of.form.as_deref().map_or_else(|| nettai_match::Side::fresh_stats(content, content.navi_by_key(&of.navi)).starting_form, |key| content.form_by_key(key));
        nettai_render::pictures::form_face(&view, content, form)
    })
}

/// The main menu's reel's source: the player's latest replays of a game, one after another, around from the
/// last to the first. They are found and read on a thread as it is made.
pub struct Reel {
    found: Receiver<Vec<Replay>>,
    replays: Option<Vec<Replay>>,
    next: usize,
}

/// What the reel plays next.
pub enum Next {
    /// The replays are still being read: ask again.
    Wait,
    /// This replay.
    Replay(Box<Replay>),
    /// The player has none of the game that plays: something made for the reel.
    Nothing,
}

impl Reel {
    /// The latest replays of `game` in `dir`.
    pub fn of(game: &str, dir: PathBuf) -> Reel {
        let (tell, found) = channel();
        let game = game.to_string();
        // (None started: the sender is dropped, and the reel has nothing.)
        let _ = nettai_threads::spawn("reel", move || {
            let latest = list(&dir, &HashMap::new()).into_iter().filter(|e| e.read.as_ref().is_ok_and(|s| s.head.game == game)).take(REEL);
            // (One that doesn't read any more is passed over.)
            let _ = tell.send(latest.filter_map(|e| read(&e.path).ok()).collect());
        });
        Reel { found, replays: None, next: 0 }
    }

    /// A reel with no replays (the screenshot pass's).
    pub fn empty() -> Reel {
        Reel { found: channel().1, replays: Some(Vec::new()), next: 0 }
    }

    /// The next replay to play.
    pub fn next(&mut self) -> Next {
        if self.replays.is_none() {
            match self.found.try_recv() {
                Ok(replays) => self.replays = Some(replays),
                Err(std::sync::mpsc::TryRecvError::Empty) => return Next::Wait,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.replays = Some(Vec::new()),
            }
        }
        let replays = self.replays.as_ref().expect("read above");
        if replays.is_empty() {
            return Next::Nothing;
        }
        let replay = replays[self.next % replays.len()].clone();
        self.next += 1;
        Next::Replay(Box::new(replay))
    }

    /// The replay last given doesn't play here: it isn't given again.
    pub fn skip(&mut self) {
        if let Some(replays) = &mut self.replays
            && !replays.is_empty()
        {
            let at = (self.next - 1) % replays.len();
            replays.remove(at);
            // (The one after it is next.)
            self.next = at;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nettai_frontend::replay::{End, MatchKind};

    /// A replay that says nothing but when it was played.
    fn replay(when: u64) -> Replay {
        let head = nettai_replay::Head { engine: String::new(), game: "a-game".into(), content: String::new(), start: 0 };
        Replay { head, match_bytes: Vec::new(), info: Info { when, ..Info::of(MatchKind::Online, 0) }, ticks: Vec::new(), end: End::Open }
    }

    /// A replay imported is kept as it was, under its file's name, numbered where that is taken; one the folder has
    /// already isn't kept twice; and a file that is no replay isn't kept.
    #[test]
    fn a_replay_is_imported_once() {
        let dir = std::env::temp_dir().join(format!("nettai-replay-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bytes = |when| {
            let replay = replay(when);
            nettai_replay::Writer::new(Vec::new(), &replay.head, &replay.match_bytes, &replay.info).unwrap().into_inner()
        };
        let (first, game) = import(&bytes(1), "set.nettaireplay", &dir, &[]).unwrap();
        assert_eq!((first.clone(), game.as_str()), (dir.join("set.nettaireplay"), "a-game"));
        assert_eq!(std::fs::read(&first).unwrap(), bytes(1));
        let known = list(&dir, &HashMap::new());
        assert_eq!(import(&bytes(1), "again.nettaireplay", &dir, &known).unwrap().0, first, "the one there");
        assert_eq!(import(&bytes(2), "set.nettaireplay", &dir, &known).unwrap().0, dir.join("set-2.nettaireplay"));
        assert!(matches!(import(b"not a replay", "notes.nettaireplay", &dir, &known), Err(ImportError::Read(_))));
        assert_eq!(list(&dir, &HashMap::new()).len(), 2);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn given(reel: &mut Reel) -> Option<u64> {
        match reel.next() {
            Next::Replay(replay) => Some(replay.info.when),
            Next::Nothing => None,
            Next::Wait => panic!("the reel has its replays"),
        }
    }

    /// The reel gives its replays one after another, around from the last to the first; one that didn't play
    /// isn't given again, and the one after it is next; with none left it has nothing.
    #[test]
    fn the_reel_goes_around_and_passes_over_what_doesnt_play() {
        let mut reel = Reel { found: channel().1, replays: Some(vec![replay(3), replay(2), replay(1)]), next: 0 };
        assert_eq!([given(&mut reel), given(&mut reel), given(&mut reel), given(&mut reel)], [Some(3), Some(2), Some(1), Some(3)]);
        assert_eq!(given(&mut reel), Some(2));
        reel.skip();
        assert_eq!([given(&mut reel), given(&mut reel), given(&mut reel)], [Some(1), Some(3), Some(1)]);
        reel.skip();
        assert_eq!(given(&mut reel), Some(3));
        reel.skip();
        assert_eq!(given(&mut reel), None);
        assert_eq!(given(&mut Reel::empty()), None);
    }

    /// Until the thread has read the replays the reel says to wait; a thread that went without saying is a
    /// reel with none.
    #[test]
    fn the_reel_waits_for_its_replays() {
        let (tell, found) = channel();
        let mut reel = Reel { found, replays: None, next: 0 };
        assert!(matches!(reel.next(), Next::Wait));
        tell.send(vec![replay(7)]).unwrap();
        assert_eq!(given(&mut reel), Some(7));
        let mut gone = Reel { found: channel().1, replays: None, next: 0 };
        assert!(matches!(gone.next(), Next::Nothing));
    }
}
