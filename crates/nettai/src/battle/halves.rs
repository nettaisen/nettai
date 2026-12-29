//! The players' halves of the window (`Halves`, before a match): each side's navi's art as large as half the window,
//! which takes long enough to draw that the window would stand still. Each is drawn on a thread of its own, and nothing of
//! them shows till both are (`Shell::halves_drawn`).

use crate::builds::pictures::{self, Half};
use nettai_render::figures::{self, Leans};
use nettai_render::pictures::Image;
use std::cell::RefCell;
use std::sync::mpsc::{Receiver, channel};

/// How many of a side's are kept: the lobby's, and the one that slides off the battle.
const KEPT: usize = 2;

/// A half as it is asked for: its size and its line's lean, in display pixels, and whether the window is upright.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub width: u32,
    pub height: u32,
    pub by: u32,
    pub upright: bool,
}

#[derive(Default)]
struct Side {
    /// Whose art it has.
    key: slint::SharedString,
    half: Option<Half>,
    kept: Vec<(Place, slint::Image)>,
    /// What stays till one of another's art, or at another size, is drawn.
    last: slint::Image,
    /// One that isn't kept, asked for last.
    wanted: Option<Place>,
    making: Option<(Place, Receiver<Image>)>,
}

/// Both sides' halves, the left first.
#[derive(Default)]
pub struct Halves([RefCell<Side>; 2]);

impl Halves {
    /// Whose art a side has: `half` (none: its stripes alone), known by `key`.
    pub fn set(&self, left: bool, key: slint::SharedString, half: Option<Half>) {
        let mut side = self.0[usize::from(!left)].borrow_mut();
        if side.key != key {
            *side = Side { key, half, last: std::mem::take(&mut side.last), ..Default::default() };
        }
    }

    /// The half at `place`: till it is drawn the side's last one, else none.
    pub fn get(&self, left: bool, place: Place) -> slint::Image {
        let mut side = self.0[usize::from(!left)].borrow_mut();
        if let Some((_, image)) = side.kept.iter().find(|(at, _)| *at == place) {
            return image.clone();
        }
        side.wanted = Some(place);
        side.last.clone()
    }

    /// Whether the half at `place` is drawn; it is asked for where it isn't.
    pub fn is_drawn(&self, left: bool, place: Place) -> bool {
        self.get(left, place);
        self.0[usize::from(!left)].borrow().kept.iter().any(|(at, _)| *at == place)
    }

    /// A frame: what is drawn is taken, and what is wanted begun, one at a time a side (as a window is resized, the
    /// last size alone). Whether one came.
    pub fn frame(&self) -> bool {
        let mut came = false;
        for (at, side) in self.0.iter().enumerate() {
            let mut side = side.borrow_mut();
            if let Some((place, receive)) = &side.making {
                let made = match receive.try_recv() {
                    Ok(image) => pictures::image(Some(image)),
                    Err(std::sync::mpsc::TryRecvError::Empty) => continue,
                    // (Its thread stopped: the side's color stays.)
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => Default::default(),
                };
                let place = *place;
                side.making = None;
                if side.kept.len() >= KEPT {
                    side.kept.remove(0);
                }
                side.last = made.clone();
                side.kept.push((place, made));
                came = true;
            }
            let Some(place) = side.wanted.take().filter(|p| side.kept.iter().all(|(at, _)| at != p)) else { continue };
            let (send, receive) = channel();
            let (half, left) = (side.half.clone(), at == 0);
            let draw = move || drop(send.send(drawn(half.as_ref(), left, place)));
            if let Err(why) = nettai_threads::spawn("a half of the window", draw) {
                crate::errors::log("drawing a half of the window", &why);
            }
            side.making = Some((place, receive));
        }
        came
    }
}

fn drawn(half: Option<&Half>, left: bool, Place { width, height, by, upright }: Place) -> Image {
    let leans = match (left, upright) {
        (true, false) => Leans::Right,
        (false, false) => Leans::Left,
        (true, true) => Leans::Foot,
        (false, true) => Leans::Head,
    };
    // (Clear of the names over it: upright a half is low and wide, or tall with the settings on it.)
    let spot = match (upright, left) {
        (false, _) => figures::HALF,
        (true, true) => ([0.74, 0.47], 0.36),
        (true, false) => ([0.26, 0.17], 0.22),
    };
    half.and_then(|half| half.drawn(width, height, by, leans, spot)).unwrap_or_else(|| Half::bare(width, height, by, leans, left))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn until_it_comes(halves: &Halves) {
        let start = Instant::now();
        while !halves.frame() {
            assert!(start.elapsed() < Duration::from_secs(20), "a half is drawn");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// A half is none till it is drawn; at another size the last one stays till that is, and only the last size asked
    /// for is drawn.
    #[test]
    fn a_half_is_drawn_behind_the_window() {
        let halves = Halves::default();
        let place = |width| Place { width, height: 40, by: 8, upright: false };
        let width = |w| halves.get(true, place(w)).size().width;
        assert_eq!((width(60), halves.frame()), (0, false));
        until_it_comes(&halves);
        assert_eq!(width(60), 60);
        assert_eq!([70, 80, 90].map(width), [60; 3]);
        halves.frame();
        until_it_comes(&halves);
        assert_eq!((width(90), width(60)), (90, 60));
        assert_eq!(width(80), 90, "not drawn on the way");
        assert_eq!(halves.get(false, place(60)).size().width, 0, "the other side's is its own");
        halves.set(true, "another".into(), None);
        assert!(!halves.is_drawn(true, place(60)));
        assert_eq!(width(60), 90, "the last stays till another's is drawn");
        halves.frame();
        until_it_comes(&halves);
        assert!(halves.is_drawn(true, place(60)));
    }
}
