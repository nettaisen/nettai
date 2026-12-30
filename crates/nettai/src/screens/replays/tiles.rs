//! What the replays' tiles show (docs/design/app-ui.md §2.117): each one's still and its two faces. The UI asks for a
//! tile's as it draws it ([`Tiles::connect`]), so only what is in view is made; one that isn't there yet is an empty
//! picture until the library's thread has made it, and `ReplaysView.pictures` goes up then.

use crate::replays::{FaceOf, Seen, Starts};
use nettai_render::pictures::Image;
use nettai_ui::ReplaysView;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// The most stills kept in memory but those in view (1.4 MB each): the others are read again as they are scrolled to.
const KEPT: usize = 40;

/// A side of a tile: its navi, what its build starts it as, and its party's others.
type Who = (String, Option<Starts>, Vec<String>);

#[derive(Default)]
pub struct Tiles {
    /// Each still (none: it couldn't be made), with the last turn it was drawn in.
    stills: HashMap<String, (Option<slint::Image>, i32)>,
    faces: HashMap<FaceOf, Option<slint::Image>>,
    /// Who is at the left and the right of each replay's tile, by its file, once it was played out.
    who: HashMap<String, [Who; 2]>,
    /// Asked for by the UI since the last frame; and of the thread, not made yet.
    wanted: HashSet<String>,
    wanted_faces: HashMap<FaceOf, String>,
    asked: HashSet<String>,
    asked_faces: HashSet<FaceOf>,
    /// Display pixels a unit, where the collection's art is shown; none: the game's own faces are.
    pixels: Option<f32>,
    /// What the pictures were drawn with: with anything else they are drawn anew.
    look: String,
    /// `ReplaysView.pictures`.
    turn: i32,
}

fn shown(i: Option<Image>) -> Option<slint::Image> {
    i.map(|i| crate::builds::pictures::image(Some(i)))
}

impl Tiles {
    /// Answer `view` when it asks for a tile's pictures.
    pub fn connect(tiles: &Rc<RefCell<Tiles>>, view: &ReplaysView) {
        let of = tiles.clone();
        view.on_picture(move |file, _| of.borrow_mut().still(&file));
        let of = tiles.clone();
        view.on_face(move |file, left, width, height, _| of.borrow_mut().face(&file, left, width, height));
    }

    fn still(&mut self, file: &str) -> slint::Image {
        match self.stills.get_mut(file) {
            Some((picture, used)) => {
                *used = self.turn;
                picture.clone().unwrap_or_default()
            }
            None => {
                self.wanted.insert(file.to_string());
                slint::Image::default()
            }
        }
    }

    fn face(&mut self, file: &str, left: bool, width: f32, height: f32) -> slint::Image {
        let Some((navi, starts, partners)) = self.who.get(file).map(|who| who[!left as usize].clone()) else { return slint::Image::default() };
        let size = self.pixels.map(|p| [width, height].map(|units| (units * p).round().max(1.0) as u32).into());
        let of = FaceOf { navi, starts, partners, size, left };
        match self.faces.get(&of) {
            Some(face) => face.clone().unwrap_or_default(),
            None => {
                self.wanted_faces.insert(of, file.to_string());
                slint::Image::default()
            }
        }
    }

    /// What playing the replay of `file`, recorded by `side`, out gave: whose faces its tile has.
    pub fn played(&mut self, file: &str, seen: &Seen, side: u8) {
        let who = |side: u8| {
            let side = side as usize & 1;
            (seen.navis[side].clone(), seen.starts[side].clone(), seen.partners[side].clone())
        };
        self.who.insert(file.to_string(), [who(side), who(side ^ 1)]);
    }

    /// The pictures are to be drawn with `look`, at `pixels` a unit: true where that is another than they were.
    pub fn look(&mut self, look: String, pixels: Option<f32>) -> bool {
        let (other, scaled) = (self.look != look, self.pixels != pixels);
        if other {
            *self = Tiles { look, turn: self.turn, ..Tiles::default() };
        }
        if scaled {
            self.faces.clear();
            self.asked_faces.clear();
        }
        self.pixels = pixels;
        other || scaled
    }

    /// The stills and the faces the UI asked for that aren't being made, each face with the file it is wanted for.
    pub fn wanted(&mut self) -> (Vec<String>, Vec<(FaceOf, String)>) {
        let stills = self.wanted.drain().filter(|file| !self.asked.contains(file)).collect();
        let faces = self.wanted_faces.drain().filter(|(of, _)| !self.asked_faces.contains(of)).collect();
        (stills, faces)
    }

    pub fn asked(&mut self, file: String) {
        self.asked.insert(file);
    }

    pub fn asked_face(&mut self, of: FaceOf) {
        self.asked_faces.insert(of);
    }

    pub fn made(&mut self, file: String, picture: Option<Image>) {
        self.asked.remove(&file);
        self.stills.insert(file, (shown(picture), self.turn));
    }

    pub fn made_face(&mut self, of: FaceOf, picture: Option<Image>) {
        self.asked_faces.remove(&of);
        self.faces.insert(of, shown(picture));
    }

    pub fn has(&self, file: &str) -> bool {
        self.stills.get(file).is_some_and(|(picture, _)| picture.is_some())
    }

    /// There is something new to draw: the next turn, for `ReplaysView.pictures`. Of the stills not drawn in the last one,
    /// those drawn longest ago go.
    pub fn next(&mut self) -> i32 {
        let mut idle: Vec<(i32, String)> = self.stills.iter().filter(|(_, (_, used))| *used < self.turn).map(|(file, (_, used))| (*used, file.clone())).collect();
        idle.sort_unstable();
        for (_, file) in idle.iter().take(self.stills.len().saturating_sub(KEPT)) {
            self.stills.remove(file);
        }
        self.turn += 1;
        self.turn
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture() -> Option<Image> {
        Some(Image { width: 1, height: 1, rgba: vec![0; 4] })
    }

    /// A still is asked for once, and is there once it is made; with more than are kept, those in view stay.
    #[test]
    fn stills_in_view_are_kept() {
        let mut tiles = Tiles::default();
        assert_eq!(tiles.still("a").size().width, 0);
        assert_eq!(tiles.wanted().0, ["a"]);
        tiles.asked("a".into());
        tiles.still("a");
        assert!(tiles.wanted().0.is_empty());
        for i in 0..2 * KEPT {
            tiles.made(i.to_string(), picture());
        }
        tiles.made("a".into(), picture());
        tiles.next();
        assert_eq!(tiles.still("a").size().width, 1);
        tiles.next();
        assert!(tiles.has("a"));
        assert_eq!(tiles.stills.len(), KEPT);
    }

    /// The recorder is at the left, whichever side they were.
    #[test]
    fn the_recorder_is_at_the_left() {
        let outcome = nettai_frontend::replay::Outcome { ticks: 0, rounds: Vec::new(), result: None, end: nettai_frontend::replay::End::Cut, diverged: None, stopped: None };
        let heat = Starts { form: "heat".into(), emotion: String::new(), variant: false };
        let seen = Seen { outcome, navis: ["one".into(), "two".into()], partners: [Vec::new(), vec!["three".into()]], starts: [None, Some(heat.clone())], moment: 0 };
        let mut tiles = Tiles::default();
        tiles.played("a", &seen, 1);
        tiles.face("a", true, 10.0, 5.0);
        let wanted = tiles.wanted().1;
        assert_eq!(wanted, [(FaceOf { navi: "two".into(), starts: Some(heat), partners: vec!["three".into()], size: None, left: true }, "a".to_string())]);
    }
}
