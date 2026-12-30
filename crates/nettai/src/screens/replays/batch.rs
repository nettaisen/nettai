//! The queue exported (EXPORT ALL; docs/design/app-ui.md §2.123, docs/app.md §16): what its dialog asks once for all of
//! them ([`Asking`]), and the videos made of its replays, one each, one after another ([`Batch`]), while the player
//! goes on with something else.
//!
//! A replay whose video fails doesn't stop the others. The queue stays as it was: an export takes nothing out of it.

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
pub const FILE: &str = "batch-file";
pub const FOLDER: &str = "batch-folder";

thread_local! {
    /// A video's file as it was made (and where), till `Replays` hears of it.
    static MADE: std::cell::RefCell<Option<(PathBuf, std::io::Result<Stream>)>> = const { std::cell::RefCell::new(None) };
}

/// The View's choices, in its list's order: whether it is the opponent's console, and the sides shown.
const VIEWS: [(bool, Sides); 4] = [(false, Sides::One), (true, Sides::One), (false, Sides::Both), (false, Sides::SideBySide)];

/// What the dialog asks.
#[derive(Clone)]
pub struct Asking {
    pub size: usize,
    pub view: usize,
    pub folder: PathBuf,
}

impl Asking {
    pub fn new(shell: &Shell) -> Asking {
        Asking { size: FIRST_SIZE, view: 0, folder: export::folder(shell) }
    }

    /// The sizes, as the view chosen has them.
    pub fn sizes(&self, shell: &Shell) -> Vec<String> {
        let sides = VIEWS[self.view].1;
        export::sizes(shell, sides).map(|s| s.label(sides)).into()
    }

    pub fn set_size(&mut self, at: i32) {
        self.size = at.clamp(0, export::SIZES - 1) as usize;
    }

    pub fn set_view(&mut self, at: i32) {
        self.view = at.clamp(0, VIEWS.len() as i32 - 1) as usize;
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
    state: State,
}

/// The videos being made, or, once `over`, how they came out.
pub struct Batch {
    /// The game they are of, as it was when they were asked for.
    pub game: String,
    pub ready: Rc<Ready>,
    asked: Asking,
    items: Vec<Item>,
    /// The one being made; past the last, it is over.
    at: usize,
    /// Where its file is being made, or written, and what plays it.
    file: Option<(PathBuf, Rc<Ready>)>,
    running: Option<Running>,
    pub stopped: bool,
}

impl Batch {
    pub fn new(game: String, ready: Rc<Ready>, asked: Asking, replays: Vec<(PathBuf, Summary)>) -> Batch {
        let items = replays.into_iter().map(|(path, summary)| Item { path, summary, state: State::Waiting }).collect();
        Batch { game, ready, asked, items, at: 0, file: None, running: None, stopped: false }
    }

    pub fn over(&self) -> bool {
        self.at >= self.items.len()
    }

    /// Which of them is being made, from 1, and how many they are.
    pub fn place(&self) -> (usize, usize) {
        ((self.at + 1).min(self.items.len()), self.items.len())
    }

    /// How the replay at `path`'s is, if it is one of them.
    pub fn state(&self, path: &Path) -> Option<&State> {
        self.items.iter().find(|i| i.path == path).map(|i| &i.state)
    }

    pub fn saved(&self) -> usize {
        self.items.iter().filter(|i| i.state == State::Saved).count()
    }

    /// Why the first of those that failed did.
    pub fn failure(&self) -> Option<&UserError> {
        self.items.iter().find_map(|i| if let State::Failed(why) = &i.state { Some(why) } else { None })
    }

    /// The replay to begin, where none is being made.
    pub fn due(&self) -> Option<PathBuf> {
        let idle = self.file.is_none() && self.running.is_none();
        self.items.get(self.at).filter(|_| idle).map(|i| i.path.clone())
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
        self.stopped = true;
        self.at = self.items.len();
        self.file = None;
        self.running = None;
    }

    /// The video of the replay due begins: its file first, heard of as [`FILE`] ([`Batch::file_made`]);
    /// `on` plays it.
    pub fn begin(&mut self, shell: &Shell, on: Rc<Ready>) {
        let Some(item) = self.items.get_mut(self.at) else { return };
        item.state = State::Making(0.0);
        let to = export::file_in(shell, &self.asked.folder, &item.summary, "", VIEWS[self.asked.view].1);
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
        let (other, sides) = VIEWS[self.asked.view];
        let job = Job {
            ready: &ready,
            replay: &item.path,
            summary: &item.summary,
            size: export::sizes(shell, sides)[self.asked.size],
            side: (item.summary.info.side ^ other as u8).min(1),
            sides,
            part: Part::Whole,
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
