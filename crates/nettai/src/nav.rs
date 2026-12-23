//! Focus and navigation (docs/design/app-ui.md §5, rules 5 to 10; docs/app.md §11): tayne's, which nettai shares with
//! Tango, for the app's window and its controls. The app is told what happened ([`Did`]) and passes it to the screen's
//! Rust module.

use crate::control::{ControlExt, Part};
use nettai_ui::{AppWindow, Control};
pub use tayne::{App, Direction, Rect};

tayne::app! {
    /// What tayne knows the app by: a view's name is what the focus is remembered by.
    pub struct Nettai {
        ui: nettai_ui,
        window: AppWindow,
        view: String,
        part: Part = ControlExt::part,
        page: ControlExt::page,
    }
}

pub type Did = tayne::Did<Control>;
pub type Key = tayne::Key<Control>;
pub type Nav = tayne::Nav<Nettai>;

#[cfg(test)]
mod tests {
    use super::*;
    use tayne::{in_zones, neighbor, reading_order};

    fn at(id: Control, x: f32, y: f32, w: f32, h: f32) -> (Key, Rect) {
        (Key::new(id, 0), Rect { x, y, w, h })
    }

    fn from(all: &[(Key, Rect)], id: Control, dir: Direction) -> Option<Control> {
        let me = all.iter().find(|(k, _)| k.id == id).unwrap().1;
        let others: Vec<_> = all.iter().filter(|(k, _)| k.id != id).cloned().collect();
        neighbor(me, dir, &others).map(|k| k.id)
    }

    /// Play's builds, as they are laid out at 1280 by 800: Tab goes zone by zone (the builds, the chosen build,
    /// the ways to play it online) where reading order would go from + NEW BUILD to EDIT, at the same height, before
    /// the list; the arrows go by place, Right from a row of the list being the screen's own (`Screen::route`).
    #[test]
    fn play_tabs_by_its_zones() {
        let play = vec![
            at(Control::New, 32.0, 88.0, 140.0, 40.0),
            at(Control::Edit, 1064.0, 112.0, 120.0, 40.0),
            at(Control::More, 1192.0, 112.0, 40.0, 40.0),
            at(Control::Builds, 32.0, 140.0, 400.0, 496.0),
            at(Control::Invite, 456.0, 652.0, 120.0, 40.0),
            at(Control::Code, 600.0, 652.0, 208.0, 40.0),
            at(Control::Join, 816.0, 652.0, 120.0, 40.0),
            at(Control::Direct, 1090.0, 652.0, 158.0, 40.0),
        ];
        let reading: Vec<Control> = reading_order(play.clone()).into_iter().map(|k| k.id).collect();
        assert_eq!(reading[..4], [Control::New, Control::Edit, Control::More, Control::Builds]);
        let zones = [Control::New, Control::Builds, Control::Edit, Control::More, Control::Invite, Control::Code, Control::Join, Control::Direct];
        let order: Vec<Control> = in_zones(reading_order(play.clone()), &zones).into_iter().map(|k| k.id).collect();
        assert_eq!(order, zones);
        assert_eq!(from(&play, Control::New, Direction::Down), Some(Control::Builds));
        assert_eq!(from(&play, Control::Edit, Direction::Right), Some(Control::More));
        assert_eq!(from(&play, Control::Builds, Direction::Down), Some(Control::Invite));
        assert_eq!(from(&play, Control::Invite, Direction::Right), Some(Control::Code));
        assert_eq!(from(&play, Control::Code, Direction::Right), Some(Control::Join));
        assert_eq!(from(&play, Control::Join, Direction::Right), Some(Control::Direct));
        assert_eq!(from(&play, Control::Direct, Direction::Left), Some(Control::Join));
        assert_eq!(from(&play, Control::Invite, Direction::Up), Some(Control::Builds));
    }
}
