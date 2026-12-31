//! Videos exported (docs/design/app-ui.md §2.125, docs/app.md §16): what the export's dialog asks ([`Asking`]), of one
//! replay, several chosen in the list, or a clip cut in the viewer; and the videos being made ([`Exports`]), one after
//! another in the order they were asked for, while the player goes on with something else.
//!
//! One that fails doesn't stop the others.

use super::export::{self, FIRST_SIZE, Job, Running};
use crate::errors::UserError;
use crate::games::Ready;
use crate::replays::Summary;
use crate::shell::Shell;
use nettai_frontend::video::{Part, Sides};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use tayne::files::Stream;

/// What a video's file is for, as `Replays` hears it once it is made (`Screen::chosen`), and the folder chosen for them.
pub const FILE: &str = "export-file";
pub const FOLDER: &str = "export-folder";

/// Where the size and the view last exported with are remembered (the settings' `remembered`), by their places.
const SIZE: &str = "replays.export-size";
const VIEW: &str = "replays.export-view";

thread_local! {
    /// A video's file as it was made (and where), till `Replays` hears of it.
    static MADE: std::cell::RefCell<Option<(PathBuf, std::io::Result<Stream>)>> = const { std::cell::RefCell::new(None) };
}

/// The View's choices, in its list's order: whether it is the opponent's console, and the sides shown.
const VIEWS: [(bool, Sides); 4] = [(false, Sides::One), (true, Sides::One), (false, Sides::Both), (false, Sides::SideBySide)];

/// A replay to export, and what it says of itself.
pub type Of = (PathBuf, Summary);

/// What the dialog asks: of one replay, which part of it too.
pub struct Asking {
    pub of: Vec<Of>,
    /// The parts there are to choose: the whole match, each round where there is more than one, and the clip cut in the
    /// viewer. Of several replays, the whole of each.
    parts: Vec<Part>,
    part: usize,
    size: usize,
    view: usize,
    pub folder: PathBuf,
}

impl Asking {
    /// For the replays `of`, as the last export was set.
    pub fn new(shell: &Shell, of: Vec<Of>) -> Asking {
        let kept = |name: &str| shell.settings.remembered.get(name).and_then(|at| at.parse::<usize>().ok());
        let parts = if let [(_, summary)] = &of[..] { export::parts(summary) } else { vec![Part::Whole] };
        Asking {
            of,
            parts,
            part: 0,
            size: kept(SIZE).unwrap_or(FIRST_SIZE).min(export::SIZES as usize - 1),
            view: kept(VIEW).unwrap_or(0).min(VIEWS.len() - 1),
            folder: export::folder(shell),
        }
    }

    /// For `part` of a replay, cut in the viewer, seen as it is there: from `side`'s console, or both on one screen.
    pub fn of_viewer(shell: &Shell, of: Of, part: Part, side: u8, both: bool) -> Asking {
        let other = side != of.1.info.side;
        let mut asking = Asking::new(shell, vec![of]);
        asking.part = asking.parts.iter().position(|p| *p == part).unwrap_or_else(|| {
            asking.parts.push(part);
            asking.parts.len() - 1
        });
        asking.view = if both { 2 } else { other as usize };
        asking
    }

    /// The sizes, as the view chosen has them.
    pub fn sizes(&self, shell: &Shell) -> Vec<String> {
        let sides = VIEWS[self.view].1;
        export::sizes(shell, sides).map(|s| s.label(sides)).into()
    }

    /// The parts, as the Range's list says them.
    pub fn ranges(&self, shell: &Shell) -> Vec<String> {
        let ui = shell.ui();
        let view = slint::ComponentHandle::global::<nettai_ui::ReplaysView>(&ui);
        self.parts.iter().map(|part| export::label(&view, &self.of[0].1, part)).collect()
    }

    pub fn part(&self) -> usize {
        self.part
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn view(&self) -> usize {
        self.view
    }

    pub fn set_part(&mut self, at: i32) {
        self.part = at.clamp(0, self.parts.len() as i32 - 1) as usize;
    }

    pub fn set_size(&mut self, at: i32) {
        self.size = at.clamp(0, export::SIZES - 1) as usize;
    }

    pub fn set_view(&mut self, at: i32) {
        self.view = at.clamp(0, VIEWS.len() as i32 - 1) as usize;
    }

    /// The next export is asked for as this one was.
    pub fn remember(&self, shell: &mut Shell) {
        let kept = &mut shell.settings.remembered;
        kept.insert(export::FOLDER.into(), self.folder.display().to_string());
        kept.insert(SIZE.into(), self.size.to_string());
        kept.insert(VIEW.into(), self.view.to_string());
        shell.save_settings();
    }
}

/// How a replay's export is.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Waiting,
    /// Being made, so far.
    Making(f32),
    Saved,
    Failed(UserError),
}

struct Item {
    path: PathBuf,
    summary: Summary,
    /// The game it is of, as it was when it was asked for.
    game: String,
    ready: Rc<Ready>,
    part: Part,
    size: usize,
    view: usize,
    folder: PathBuf,
    state: State,
}

/// The videos being made, and those made since there were last none to make.
#[derive(Default)]
pub struct Exports {
    items: Vec<Item>,
    /// The one being made; past the last, they are over.
    at: usize,
    /// Where its file is being made, or written, and what plays it.
    file: Option<(PathBuf, Rc<Ready>)>,
    running: Option<Running>,
}

impl Exports {
    /// Those `asked` for, after the ones there are.
    pub fn add(&mut self, game: &str, ready: &Rc<Ready>, asked: Asking) {
        self.clear();
        let Asking { of, parts, part, size, view, folder } = asked;
        self.items.extend(of.into_iter().map(|(path, summary)| Item {
            path,
            summary,
            game: game.into(),
            ready: ready.clone(),
            part: parts[part].clone(),
            size,
            view,
            folder: folder.clone(),
            state: State::Waiting,
        }));
    }

    pub fn over(&self) -> bool {
        self.at >= self.items.len()
    }

    /// How they came out is no longer said, once they are over.
    pub fn clear(&mut self) {
        if self.over() {
            *self = Exports::default();
        }
    }

    /// The one being made: which it is, from 1, how many they are, what it says of itself, and how much is made.
    pub fn making(&self) -> Option<(usize, usize, &Summary, f32)> {
        let item = self.items.get(self.at)?;
        Some((self.at + 1, self.items.len(), &item.summary, if let State::Making(part) = item.state { part } else { 0.0 }))
    }

    /// How the video of the replay at `path` is, if one was asked for: of several, the one being made, else one
    /// waiting, else the last.
    pub fn state(&self, path: &Path) -> Option<&State> {
        let mut of = self.items.iter().filter(|i| i.path == path).map(|i| &i.state);
        let first = of.clone().find(|s| matches!(s, State::Making(_))).or_else(|| of.clone().find(|s| **s == State::Waiting));
        first.or_else(|| of.next_back())
    }

    /// The first of those that failed, and why it did.
    pub fn failure(&self) -> Option<(&Summary, &UserError)> {
        self.items.iter().find_map(|i| if let State::Failed(why) = &i.state { Some((&i.summary, why)) } else { None })
    }

    /// The replay to begin, where none is being made, and the game it is of.
    pub fn due(&self) -> Option<(PathBuf, String, Rc<Ready>)> {
        let idle = self.file.is_none() && self.running.is_none();
        self.items.get(self.at).filter(|_| idle).map(|i| (i.path.clone(), i.game.clone(), i.ready.clone()))
    }

    /// The one being made ended so: on to the next.
    pub fn end(&mut self, state: State) {
        if let Some(item) = self.items.get_mut(self.at) {
            item.state = state;
            self.at += 1;
        }
        self.file = None;
        self.running = None;
    }

    /// No more of them: the one being made is let go, and those saved stay.
    pub fn stop(&mut self) {
        self.items.truncate(self.at);
        self.file = None;
        self.running = None;
    }

    /// The video of the replay due begins: its file first, heard of as [`FILE`] ([`Batch::file_made`]);
    /// `on` plays it.
    pub fn begin(&mut self, shell: &Shell, on: Rc<Ready>) {
        let Some(item) = self.items.get_mut(self.at) else { return };
        item.state = State::Making(0.0);
        let to = export::file_in(shell, &item.folder, &item.summary, &item.part, VIEWS[item.view].1);
        self.file = Some((to.clone(), on));
        crate::when(async move { (Stream::at(&to).await, to) }, |app, (made, to)| {
            MADE.with(|kept| *kept.borrow_mut() = Some((to, made)));
            // (Whatever screen is shown: the videos are made behind it.)
            app.with_screen(crate::screens::ScreenId::Replays, |s, shell| s.chosen(shell, FILE, &[]));
        });
    }

    /// The file is made (or couldn't be): the video is written to it, the replay played.
    pub fn file_made(&mut self, shell: &Shell) {
        let Some((to, made)) = MADE.with(|kept| kept.borrow_mut().take()) else { return };
        // (One asked for before a STOP: let go.)
        let Some((_, ready)) = self.file.clone().filter(|(at, _)| *at == to && self.running.is_none()) else { return };
        let Some(item) = self.items.get(self.at) else { return };
        let (other, sides) = VIEWS[item.view];
        let job = Job {
            ready: &ready,
            replay: &item.path,
            summary: &item.summary,
            size: export::sizes(shell, sides)[item.size],
            side: (item.summary.info.side ^ other as u8).min(1),
            sides,
            part: item.part.clone(),
        };
        let started = match made {
            Ok(stream) => export::launch(shell, job, stream),
            Err(why) => {
                crate::errors::log(&format!("exporting {}", item.path.display()), &format_args!("{}: {why}", to.display()));
                Err(UserError::CantWriteVideo)
            }
        };
        match started {
            Ok(running) => self.running = Some(running),
            Err(why) => self.end(State::Failed(why)),
        }
    }

    /// A frame: whether anything there is to show changed.
    pub fn frame(&mut self) -> bool {
        let Some(running) = &self.running else { return false };
        let (progress, done) = running.poll();
        match done {
            Some(Ok(())) => self.end(State::Saved),
            Some(Err(why)) => match UserError::of_export(&why) {
                Some(why) => self.end(State::Failed(why)),
                None => self.stop(),
            },
            None => {
                let Some(progress) = progress else { return false };
                self.items[self.at].state = State::Making(progress.fraction());
            }
        }
        true
    }
}
