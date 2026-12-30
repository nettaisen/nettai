//! The queue's next replay, made ready while the one before it plays (docs/app.md §16, "The queue"), so that it takes the
//! other's place in the viewer with the two cards alone between them, up as long as they are to be seen: no list, no wait.
//!
//! It is made once the replay watched is indexed, a little a frame. A replay whose content has to be loaded waits for it,
//! and has the rest made once the one before it is over: a content's runtime is a second of the window's thread.

use super::{Opened, Replays, Unopened, Watching};
use crate::battle::{CARDS_SHOWN, Unpacked};
use crate::shell::Shell;
use nettai_frontend::preload::Preload;
use std::path::{Path, PathBuf};
use std::time::Duration;
use web_time::Instant;

/// How long a frame spends making it ready: while the one before it plays, and once it is waited for.
const BESIDE: Duration = Duration::from_millis(1);
const ALONE: Duration = Duration::from_millis(8);

/// The replay at `path`, and how far it is.
pub struct Next {
    pub path: PathBuf,
    state: State,
}

enum State {
    /// Its content (a bundle of the store) is being read.
    Waits(PathBuf),
    Made(Box<Made>),
    /// It can't be made ready here: it is watched as from the list, which says why or fetches what it needs.
    Not,
}

struct Made {
    opened: Opened,
    preload: Preload,
    art: Vec<Unpacked>,
    /// When its cards came up.
    began: Option<Instant>,
}

impl Next {
    /// Whether it can take the other's place, now or in a moment.
    pub fn comes(&self) -> bool {
        !matches!(self.state, State::Not)
    }

    /// Some of the work. Whether it is all done.
    fn step(&mut self, alone: bool) -> bool {
        let State::Made(made) = &mut self.state else { return false };
        if alone || made.opened.other.is_none() {
            let (began, budget) = (Instant::now(), if alone { ALONE } else { BESIDE });
            while made.preload.step() && began.elapsed() < budget {}
        }
        if let Some(why) = made.preload.stopped() {
            crate::errors::log(&format!("making {} ready", self.path.display()), &why);
            self.state = State::Not;
            return false;
        }
        made.preload.done() && made.art.iter().all(|unpacked| unpacked())
    }
}

impl Replays {
    /// The replay at `path` as the next one: begun, if it isn't already.
    pub fn make_next(&mut self, shell: &mut Shell, path: &Path) {
        if let Some(next) = self.next.as_ref().filter(|next| next.path == path) {
            match &next.state {
                State::Waits(dir) if shell.games.other_ready(dir).is_some() || shell.games.other_failed(dir) => {}
                _ => return,
            }
        }
        let state = match self.open(shell, path, None) {
            Ok(opened) => match opened.other.clone().or_else(|| shell.ready().map(|(_, ready)| ready)) {
                Some(ready) => {
                    let (preload, art) = shell.preload(&ready, nettai_ui::BattleKind::Replay, &opened.game, &opened.set, opened.side, crate::battle::BattleMusic::Background);
                    // (Its cards' art is drawn before they are wanted.)
                    let cards = super::cards(shell, &opened.replay.info, opened.side);
                    shell.lay_cards(Some(ready), nettai_ui::BattleKind::Replay, &opened.game, &opened.set, opened.side, &cards);
                    State::Made(Box::new(Made { opened, preload, art, began: None }))
                }
                None => State::Not,
            },
            Err(Unopened::Waits(game, dir)) => {
                self.elsewhere.wanted = Some((game, dir.clone()));
                self.elsewhere.was_ready = false;
                State::Waits(dir)
            }
            Err(_) => State::Not,
        };
        self.next = Some(Next { path: path.to_path_buf(), state });
    }

    /// A frame of it: made ready beside the replay watched, and, once that one is done with (`moving`), its cards up and
    /// then itself in the other's place.
    pub fn follow_next(&mut self, shell: &mut Shell, now: Instant) {
        let Some(w) = self.watching.as_ref().filter(|_| self.queued) else {
            (self.next, self.moving) = (None, false);
            return;
        };
        if !self.moving {
            let from = self.current as usize;
            let path = super::Queue::first_from(from, &self.plays()).and_then(|at| self.queue(shell)?.paths.get(at).cloned());
            match path {
                Some(path) if w.indexed() => self.make_next(shell, &path),
                Some(_) => {}
                None => self.next = None,
            }
        } else if let Some(path) = self.next.as_ref().map(|next| next.path.clone()) {
            // (Its content may have come.)
            self.make_next(shell, &path);
        }
        let moving = self.moving;
        let Some(next) = &mut self.next else { return };
        let ready = next.step(moving);
        if !moving {
            return;
        }
        if let State::Made(made) = &mut next.state {
            if made.began.is_none() {
                made.began = shell.raise_cards().then_some(now);
            }
            shell.fill_cards([made.preload.fraction(); 2]);
            if !ready || made.began.is_none_or(|at| now.saturating_duration_since(at) < CARDS_SHOWN) {
                return;
            }
        } else if next.comes() {
            return;
        }
        let Some(Next { path, state }) = self.next.take() else { return };
        let State::Made(made) = state else { return self.watch_anew(shell, &path) };
        let Made { opened: Opened { replay, side, sides, other, .. }, preload, .. } = *made;
        let overlays = self.watching.as_ref().map_or(self.overlays, Watching::overlays);
        self.moving = false;
        shell.drop_cards(true);
        match shell.viewer_of(preload, &replay, Some(side)) {
            Some(viewer) => {
                self.overlays = overlays;
                self.begin(shell, Watching::new(viewer, path, sides, overlays, other));
            }
            None => {
                self.queued = false;
                self.stop_watching(shell);
            }
        }
    }
}
