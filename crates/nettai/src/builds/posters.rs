//! Two players' builds shown side by side (the UI's `BuildPair`, by its `PairView`): over a match and its lobby, and over
//! the replay viewer.

use super::Kit;
use super::cast::Cast;
use super::overview;
use crate::input::Scroll;
use crate::shell::Shell;
use nettai_match::Side;
use nettai_ui::{BuildSheet, PairView};
use slint::ComponentHandle;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The color a navi's art goes to at its poster's foot (the panels').
pub const FOOT: u32 = 0x0C1836;

/// What draws the navis' art, on threads of its own (a battle plays under it).
#[derive(Default)]
pub struct Posters {
    arrived: Arc<AtomicBool>,
}

impl Posters {
    /// Both builds, each a player's by its label and name; `right`: none, it may not be shown.
    pub fn show(&self, shell: &Shell, kit: &Kit, left: (&str, &str, &Side), right: Option<(&str, &str, &Side)>) {
        let ui = shell.ui();
        let view = ui.global::<PairView>();
        let poster = |(label, name, side): (&str, &str, &Side)| {
            let (sheet, face) = overview::sheet_and_face(shell, kit, label, name, side);
            let (cast, factor) = (Cast::of_side(kit.content(), side, face), shell.redrawn_chips());
            let faces = kit.pictures.faces(&cast).unwrap_or_default();
            let later = factor.map(|factor| (factor, kit.pictures.standing_later(cast, FOOT, self.arrived.clone())));
            let art = move |width: f32, height: f32, by: f32| later.as_ref().map(|(factor, later)| later.at([width, height, by].map(|units| (units * factor).round().max(1.0) as u32))).unwrap_or_default();
            (sheet, faces, art)
        };
        let (sheet, faces, left_art) = poster(left);
        view.set_left(sheet);
        view.set_left_faces(faces);
        let (sheet, faces, right_art) = match right.map(poster) {
            Some((sheet, faces, art)) => (sheet, faces, Some(art)),
            None => (BuildSheet::default(), Default::default(), None),
        };
        view.set_right(sheet);
        view.set_right_faces(faces);
        view.set_both(right_art.is_some());
        view.on_art(move |_, left, width, height, by| match (left, &right_art) {
            (true, _) => left_art(width, height, by),
            (false, Some(art)) => art(width, height, by),
            (false, None) => Default::default(),
        });
        view.set_seq(view.get_seq().wrapping_add(1));
    }

    /// Art drawn since the last frame is shown.
    pub fn follow(&self, shell: &Shell) {
        if self.arrived.swap(false, Ordering::Acquire) {
            let ui = shell.ui();
            let view = ui.global::<PairView>();
            view.set_seq(view.get_seq().wrapping_add(1));
        }
    }

    /// Both scrolled by `by`, by the same: whether they moved.
    pub fn scroll(shell: &Shell, by: Scroll) -> bool {
        let ui = shell.ui();
        let view = ui.global::<PairView>();
        let at = (-view.get_y()).min(view.get_span());
        let to = by.to(at, view.get_span(), view.get_view());
        if (to - at).abs() < 0.01 {
            return false;
        }
        view.set_y(-to);
        true
    }

    pub fn to_top(shell: &Shell) {
        shell.ui().global::<PairView>().set_y(0.0);
    }
}
