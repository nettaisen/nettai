//! The player's hands: the keyboard and a gamepad, as the GBA's buttons for the battle and as actions for the
//! menus (docs/app.md §1, "The keys", and §11).
//!
//! The keys come from the window's events before Slint sees them (`main`'s winit hook), read by where they are
//! on the keyboard, whatever its layout, and timestamped as they arrive. The battle's buttons are the player's
//! bindings ([`Bindings`], kept in the settings). The menus' keys are fixed (the arrows, Enter, Esc, Tab: the
//! user tried the keys bound to A and B and went back, "actually z and x for navigation is not very good,
//! enter + esc was fine"), with the keys bound to L and R as their previous and next ([`menu_action`]). A
//! gamepad is read through anypad and polled each frame ([`Pad::poll`]): its bound buttons for the
//! battle, and its presses as the menus' actions by the same bindings, the buttons bound to A and B confirming
//! and going back ([`Bindings::pad_action`]). On a phone
//! the battle's buttons are drawn under the picture, and the window's touches are theirs ([`TouchPad`]): each
//! finger by itself, so a direction and a button are held together.

use crate::nav::{Direction, Rect};
use anypad::{Axis, Button, EventKind, Gamepads, Id};
use tayne::input::{Bound, Dir, Down, Input, Moves, direction};
use nettai_battle::input::Keys as GbaKeys;
use i_slint_backend_winit::winit::keyboard::KeyCode;
use web_time::Instant;

bitflags::bitflags! {
    /// The battle's buttons as the app binds and holds them: the GBA's ten (`nettai_battle::input::Keys`, the same
    /// bits), and the party battle's two switches, buttons of the app's own past the GBA's ten bits, which the battle
    /// never sees as buttons (`crate::battle`'s frame asks the switch of the player: `Player::ask_switch`).
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct Buttons: u16 {
        const A = GbaKeys::A.bits();
        const B = GbaKeys::B.bits();
        const SELECT = GbaKeys::SELECT.bits();
        const START = GbaKeys::START.bits();
        const RIGHT = GbaKeys::RIGHT.bits();
        const LEFT = GbaKeys::LEFT.bits();
        const UP = GbaKeys::UP.bits();
        const DOWN = GbaKeys::DOWN.bits();
        const R = GbaKeys::R.bits();
        const L = GbaKeys::L.bits();
        /// A party battle's switch to the member the left of the party panel's two buttons names (EXE5 DS's Y,
        /// docs/design/exe5ds-map.md §4.2).
        const SWITCH_LEFT = 1 << 14;
        /// The switch to the member the right button names (EXE5 DS's X).
        const SWITCH_RIGHT = 1 << 15;
        /// Both switches.
        const SWITCHES = Self::SWITCH_LEFT.bits() | Self::SWITCH_RIGHT.bits();
        const _ = !0;
    }
}

impl Buttons {
    /// The GBA's buttons of them, as the battle takes them.
    pub fn keys(self) -> GbaKeys {
        GbaKeys::from_bits_retain(self.bits()) & GbaKeys::BUTTONS
    }
}

bitflags::bitflags! {
    /// What the player binds: each thing a battle asks of them, one in the fight and one on the custom screen though the
    /// GBA has the same button for both ([`Acts::buttons`]).
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct Acts: u32 {
        const UP = 1 << 0;
        const DOWN = 1 << 1;
        const LEFT = 1 << 2;
        const RIGHT = 1 << 3;
        /// A party battle's switches ([`Buttons::SWITCHES`]), in the fight and on the custom screen.
        const SWITCH_LEFT = 1 << 4;
        const SWITCH_RIGHT = 1 << 5;
        /// Both builds show while it is held, in an online match.
        const BUILDS = 1 << 6;
        // In the fight.
        const USE_CHIP = 1 << 7;
        const BUSTER = 1 << 8;
        const OPEN_CUSTOM = 1 << 9;
        const MENU = 1 << 10;
        // On the custom screen.
        const CHOOSE = 1 << 11;
        const TAKE_BACK = 1 << 12;
        const OK = 1 << 13;
        const DETAILS = 1 << 14;
        /// The form list opened or closed; the button beside the cards, where the game has no list.
        const CROSSES = 1 << 15;
        /// The button beside the cards (Beast Out, Unite).
        const SPECIAL = 1 << 16;
        /// The menus' alone: the tab or the game before ([`Action::Previous`]). The controls don't show it.
        const PREVIOUS = 1 << 17;

        const WAYS = Self::UP.bits() | Self::DOWN.bits() | Self::LEFT.bits() | Self::RIGHT.bits();
        const SWITCHES = Self::SWITCH_LEFT.bits() | Self::SWITCH_RIGHT.bits();
        /// All the custom screen hears but the switches.
        const ON_CUSTOM = Self::WAYS.bits() | Self::CHOOSE.bits() | Self::TAKE_BACK.bits() | Self::OK.bits() | Self::DETAILS.bits()
            | Self::CROSSES.bits() | Self::SPECIAL.bits();
    }
}

impl Acts {
    /// The battle's buttons they are, on the custom screen (`custom`) or in the fight. (The form list's and the one
    /// beside the cards are no button of the GBA's: `Player::press_key`.)
    pub fn buttons(self, custom: bool) -> Buttons {
        const BOTH: [(Acts, Buttons); 6] = [
            (Acts::UP, Buttons::UP),
            (Acts::DOWN, Buttons::DOWN),
            (Acts::LEFT, Buttons::LEFT),
            (Acts::RIGHT, Buttons::RIGHT),
            (Acts::SWITCH_LEFT, Buttons::SWITCH_LEFT),
            (Acts::SWITCH_RIGHT, Buttons::SWITCH_RIGHT),
        ];
        let own: &[(Acts, Buttons)] = match custom {
            true => &[(Acts::CHOOSE, Buttons::A), (Acts::TAKE_BACK, Buttons::B), (Acts::OK, Buttons::START), (Acts::DETAILS, Buttons::R)],
            false => &[(Acts::USE_CHIP, Buttons::A), (Acts::BUSTER, Buttons::B), (Acts::OPEN_CUSTOM, Buttons::L), (Acts::MENU, Buttons::START)],
        };
        BOTH.iter().chain(own).filter(|(act, _)| self.contains(*act)).map(|(_, button)| *button).collect()
    }

    /// The key of the custom screen's (`Player::press_key`) one of them is, past the hand's ten cells.
    pub fn hand_key(self) -> Option<u8> {
        [(Acts::CROSSES, 10), (Acts::SPECIAL, 11)].into_iter().find(|(act, _)| self.contains(*act)).map(|(_, key)| key)
    }
}

impl Bound for Acts {
    const ALL: &'static [Acts] = &[
        Acts::UP,
        Acts::DOWN,
        Acts::LEFT,
        Acts::RIGHT,
        Acts::SWITCH_LEFT,
        Acts::SWITCH_RIGHT,
        Acts::BUILDS,
        Acts::USE_CHIP,
        Acts::BUSTER,
        Acts::OPEN_CUSTOM,
        Acts::MENU,
        Acts::CHOOSE,
        Acts::TAKE_BACK,
        Acts::OK,
        Acts::DETAILS,
        Acts::CROSSES,
        Acts::SPECIAL,
        Acts::PREVIOUS,
    ];

    fn name(self) -> &'static str {
        match self {
            Acts::UP => "up",
            Acts::DOWN => "down",
            Acts::LEFT => "left",
            Acts::RIGHT => "right",
            Acts::SWITCH_LEFT => "switch_left",
            Acts::SWITCH_RIGHT => "switch_right",
            Acts::BUILDS => "builds",
            Acts::USE_CHIP => "use_chip",
            Acts::BUSTER => "buster",
            Acts::OPEN_CUSTOM => "open_custom",
            Acts::MENU => "menu",
            Acts::CHOOSE => "choose",
            Acts::TAKE_BACK => "take_back",
            Acts::OK => "ok",
            Acts::DETAILS => "details",
            Acts::CROSSES => "crosses",
            Acts::SPECIAL => "special",
            Acts::PREVIOUS => "previous",
            _ => unreachable!("{self:?} isn't one act"),
        }
    }

    /// Z is A, X is B, A is L, S is R, Enter is START as each screen of the battle has them, and C and V switch navis
    /// (EXE5 DS's Y and X: X is B's here). On a pad, as a Nintendo pad's face buttons lie: the east button A, the south
    /// button B, the west and north buttons the switches, or beside the custom screen's cards the button there and the
    /// form list.
    fn usual(self) -> Vec<Input> {
        let both = |key, button| vec![Input::key(key), Input::Button(button)];
        let way = |key, button, dir| vec![Input::key(key), Input::Button(button), Input::left_stick(dir)];
        let trigger = |axis| Input::Axis { axis, dir: Dir::Positive };
        match self {
            Acts::UP => way("ArrowUp", Button::DPadUp, Direction::Up),
            Acts::DOWN => way("ArrowDown", Button::DPadDown, Direction::Down),
            Acts::LEFT => way("ArrowLeft", Button::DPadLeft, Direction::Left),
            Acts::RIGHT => way("ArrowRight", Button::DPadRight, Direction::Right),
            Acts::SWITCH_LEFT => both("KeyC", Button::West),
            Acts::SWITCH_RIGHT => both("KeyV", Button::North),
            Acts::BUILDS => both("Tab", Button::Back),
            Acts::USE_CHIP | Acts::CHOOSE => both("KeyZ", Button::East),
            Acts::BUSTER => both("KeyX", Button::South),
            Acts::OPEN_CUSTOM => vec![
                Input::key("KeyA"),
                Input::key("KeyS"),
                Input::Button(Button::LeftShoulder),
                Input::Button(Button::RightShoulder),
                trigger(Axis::LeftTrigger),
                trigger(Axis::RightTrigger),
            ],
            Acts::MENU | Acts::OK => both("Enter", Button::Start),
            Acts::TAKE_BACK => vec![Input::key("KeyX"), Input::key("Backspace"), Input::Button(Button::South), Input::Button(Button::Back)],
            Acts::DETAILS => both("KeyS", Button::RightShoulder),
            Acts::CROSSES => both("Minus", Button::North),
            Acts::SPECIAL => both("Equal", Button::West),
            Acts::PREVIOUS => both("KeyA", Button::LeftShoulder),
            _ => Vec::new(),
        }
    }
}

/// What a key or a pad's button asks of the menus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Up,
    Down,
    Left,
    Right,
    /// Enter, Num Enter, Space; the pad's button bound to A (south at first).
    Confirm,
    /// Esc; the pad's button bound to B (west at first).
    Back,
    /// Tab and Shift+Tab.
    NextFocus,
    PreviousFocus,
    /// The keys and the pad's buttons bound to L and R: the game before and after, a tab before and after.
    Previous,
    Next,
    /// Delete or Backspace; the pad's face button left of A's and B's (east at first).
    Delete,
    /// The pad's north button (a screen's second action).
    Alternate,
    /// The pad's button bound to START (Start at first): it shuts the battle's menu it opened, and does nothing
    /// in the app's own menus.
    Menu,
    PageUp,
    PageDown,
    Home,
    End,
}

impl Action {
    /// Whether it repeats while its key or button is held (a move; a choice or a way back is pressed once).
    pub fn repeats(self) -> bool {
        matches!(self, Action::Up | Action::Down | Action::Left | Action::Right | Action::NextFocus | Action::PreviousFocus | Action::PageUp | Action::PageDown)
    }
}

pub use tayne::{Held, Scroll};

/// The menus' moves as a view's scrolls, where a view of the screen's own takes them (`Screen::scroll`): Up and Down a
/// step, Page Up and Down a page, Home and End to the ends.
pub fn scroll_of(action: Action) -> Option<Scroll> {
    Some(match action {
        Action::Up => Scroll::By(-Scroll::STEP),
        Action::Down => Scroll::By(Scroll::STEP),
        Action::PageUp => Scroll::Page(-1),
        Action::PageDown => Scroll::Page(1),
        Action::Home => Scroll::Top,
        Action::End => Scroll::Bottom,
        _ => return None,
    })
}

/// Shift with Page Up, Page Down, Home or End: a scroll ([`Scroll`]). (Without Shift they move the focus.)
pub fn scroll_key(code: KeyCode, shift: bool) -> Option<Scroll> {
    if !shift {
        return None;
    }
    Some(match code {
        KeyCode::PageUp => Scroll::Page(-1),
        KeyCode::PageDown => Scroll::Page(1),
        KeyCode::Home => Scroll::Top,
        KeyCode::End => Scroll::Bottom,
        _ => return None,
    })
}

/// A key's name in the bindings.
pub fn key_name(code: KeyCode) -> String {
    format!("{code:?}")
}

/// What does each of a battle's acts: any keys and pads' inputs, as the player has them (tayne's, which Tango
/// has too), and what the menus make of them.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(transparent)]
pub struct Bindings(tayne::input::Bindings<Acts>);

/// The GBA's buttons as settings before 0.34.15 bound them, with what they had at first, and what each act was of them.
mod gba {
    use super::*;

    pub fn usual(button: &str) -> Vec<Input> {
        let (key, pad) = match button {
            "a" => ("KeyZ", Button::East),
            "b" => ("KeyX", Button::South),
            "l" => ("KeyA", Button::LeftShoulder),
            "r" => ("KeyS", Button::RightShoulder),
            "start" => ("Enter", Button::Start),
            "select" => ("Backspace", Button::Back),
            _ => return Vec::new(),
        };
        vec![Input::key(key), Input::Button(pad)]
    }

    pub fn of(act: Acts) -> &'static [&'static str] {
        match act {
            Acts::USE_CHIP | Acts::CHOOSE => &["a"],
            Acts::BUSTER => &["b"],
            Acts::TAKE_BACK => &["b", "select"],
            Acts::OPEN_CUSTOM => &["l", "r"],
            Acts::PREVIOUS => &["l"],
            Acts::DETAILS => &["r"],
            Acts::MENU | Acts::OK => &["start"],
            Acts::BUILDS => &["select"],
            _ => &[],
        }
    }
}

impl<'de> serde::Deserialize<'de> for Bindings {
    /// An act the settings lack has what the GBA's button for it was bound to, if they are of before the acts and it was
    /// bound anew; else its usual inputs, but for those that do something else where it is heard.
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let kept = std::collections::HashMap::<String, Vec<Input>>::deserialize(from)?;
        let was = |act: Acts| {
            let of = gba::of(act);
            let now = |button: &str| kept.get(button).cloned().unwrap_or_else(|| gba::usual(button));
            if of.iter().all(|button| now(button) == gba::usual(button)) {
                return None;
            }
            // (Tab showed the builds whatever was bound; SELECT's own key didn't.)
            let own = (act == Acts::BUILDS).then(|| Input::key("Tab"));
            let inputs = of.iter().flat_map(|button| now(button)).filter(|input| act != Acts::BUILDS || !input.is_key());
            Some(own.into_iter().chain(inputs).collect::<Vec<_>>())
        };
        let known: Vec<Option<Vec<Input>>> = Acts::ALL.iter().map(|act| kept.get(act.name()).cloned().or_else(|| was(*act))).collect();
        let mut out = Bindings::default();
        for (act, inputs) in Acts::ALL.iter().zip(&known) {
            let taken = |input: &Input| {
                let others = Acts::ALL.iter().zip(&known).filter(|(other, _)| (**other | *act).difference(Acts::ON_CUSTOM).is_empty());
                others.filter_map(|(_, inputs)| inputs.as_ref()).any(|inputs| inputs.contains(input))
            };
            let inputs = inputs.clone().unwrap_or_else(|| act.usual().into_iter().filter(|input| !gba::of(*act).is_empty() || !taken(input)).collect());
            while out.remove(*act, 0) {}
            for input in inputs {
                out.add(*act, input);
            }
        }
        Ok(out)
    }
}

impl std::ops::Deref for Bindings {
    type Target = tayne::input::Bindings<Acts>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Bindings {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Bindings {
    /// Whether they are the ones a player starts with.
    pub fn are_usual(&self) -> bool {
        *self == Bindings::default()
    }

    /// What a key does.
    pub fn of_key(&self, key: KeyCode) -> Acts {
        self.pressed_by(&Input::Key(key_name(key))).collect()
    }

    /// What a pad's button does.
    pub fn of_pad(&self, button: Button) -> Acts {
        self.pressed_by(&Input::Button(button)).collect()
    }

    /// The cap of the first key that does `act`; empty if none does.
    pub fn key_cap(&self, act: Acts) -> String {
        let key = self.of(act).iter().find_map(|input| match input {
            Input::Key(name) => Some(tayne::input::key_cap(name)),
            _ => None,
        });
        key.unwrap_or_default()
    }

    /// The cap of a key of the custom screen's (`Player::press_key`): the number row's for the hand's cells, empty where
    /// the player has bound it ([`row_place`]), then those of the acts that are the others' ([`Acts::hand_key`]).
    pub fn row_cap(&self, place: u8) -> String {
        if let Some(act) = hand_act(place) {
            return self.key_cap(act);
        }
        let key = NUMBER_ROW.get(place as usize).filter(|&&key| self.of_key(key).is_empty());
        key.map(|&key| tayne::input::key_cap(&key_name(key))).unwrap_or_default()
    }

    /// How the hints draw the first of a pad's inputs that does `act`.
    pub fn pad_face(&self, act: Acts) -> nettai_ui::PadButton {
        self.of(act).iter().find(|input| !input.is_key()).map_or(nettai_ui::PadButton::None, input_face)
    }

    /// How the controls draw the first of a pad's inputs that does `act`, and none of `others`; none: it has none.
    pub fn pad_drawn(&self, act: Acts, others: &[Acts]) -> nettai_ui::PadInput {
        let taken = |input: &Input| others.iter().any(|&other| self.of(other).contains(input));
        self.of(act).iter().find(|input| !input.is_key() && !taken(input)).map(pad_input).unwrap_or_default()
    }

    /// The pad's button that confirms in the menus: the first bound to the custom screen's Choose, and to nothing else there, that isn't a direction of the D-pad (the
    /// menus' own); else the east button (its at first).
    pub fn confirm_button(&self) -> Button {
        self.menu_button(Acts::CHOOSE).unwrap_or(Button::East)
    }

    /// The pad's button that goes back in the menus: the first bound so to Take back, else the south button (its at first).
    pub fn back_button(&self) -> Button {
        self.menu_button(Acts::TAKE_BACK).unwrap_or(Button::South)
    }

    /// The pad's button that deletes in the menus (a build, a chip from its slot): the west or the east face
    /// button, whichever doesn't confirm or go back.
    pub fn delete_button(&self) -> Button {
        let taken = [self.confirm_button(), self.back_button()];
        if taken.contains(&Button::East) { Button::West } else { Button::East }
    }

    fn menu_button(&self, act: Acts) -> Option<Button> {
        self.of(act).iter().find_map(|input| match input {
            Input::Button(button) if direction(*button).is_none() && self.of_pad(*button) & Acts::ON_CUSTOM == act => Some(*button),
            _ => None,
        })
    }

    /// What a pad's button asks of the menus: the D-pad moves; the buttons bound to Choose, Take back, Chip details
    /// and the menu are confirm, back, next and the menu, that of [`Acts::PREVIOUS`] previous (`Action::Menu`); of the rest, north is a screen's second
    /// action and the face button left of the first two deletes.
    pub fn pad_action(&self, button: Button) -> Option<Action> {
        if let Some(dir) = direction(button) {
            return Some(move_of(dir));
        }
        Some(match button {
            _ if button == self.confirm_button() => Action::Confirm,
            _ if button == self.back_button() => Action::Back,
            _ if button == self.delete_button() => Action::Delete,
            _ => match menu_of(self.of_pad(button)) {
                Some(action) => action,
                None if button == Button::North => Action::Alternate,
                None => return None,
            },
        })
    }
}

/// A direction as the menus' move.
fn move_of(dir: Direction) -> Action {
    match dir {
        Direction::Up => Action::Up,
        Direction::Down => Action::Down,
        Direction::Left => Action::Left,
        Direction::Right => Action::Right,
    }
}

/// What an input bound to `acts` asks of the menus: Chip details, on the GBA's R, is next, and its L previous.
fn menu_of(acts: Acts) -> Option<Action> {
    let of = [(Acts::DETAILS, Action::Next), (Acts::PREVIOUS, Action::Previous), (Acts::MENU, Action::Menu)];
    of.into_iter().find(|(act, _)| acts.contains(*act)).map(|(_, action)| action)
}

/// The act that is key `key` of the custom screen's ([`Acts::hand_key`]).
pub fn hand_act(key: u8) -> Option<Acts> {
    [Acts::CROSSES, Acts::SPECIAL].into_iter().find(|act| act.hand_key() == Some(key))
}

/// A key pressed, as a screen may want it for itself (`Screen::key`): where it is on the keyboard, what it
/// types, and whether it is the system's repeat of a key held.
pub struct KeyPress {
    pub code: KeyCode,
    pub text: Option<String>,
    pub repeat: bool,
    pub shift: bool,
}

/// How the footer's hints draw a pad's input: a face button by its place, START and SELECT by their caps,
/// a shoulder as the shoulders, the left stick as the D-pad.
fn input_face(input: &Input) -> nettai_ui::PadButton {
    use nettai_ui::PadButton;
    match input {
        Input::Button(button) => pad_face(*button),
        Input::Axis { axis: Axis::LeftX | Axis::LeftY, .. } => PadButton::Move,
        _ => PadButton::None,
    }
}

/// [`input_face`], of a button.
pub fn pad_face(button: Button) -> nettai_ui::PadButton {
    use nettai_ui::PadButton;
    match button {
        Button::South => PadButton::South,
        Button::East => PadButton::East,
        Button::West => PadButton::West,
        Button::North => PadButton::North,
        Button::Start => PadButton::Start,
        Button::Back => PadButton::Select,
        Button::LeftShoulder | Button::RightShoulder => PadButton::Shoulders,
        Button::DPadUp | Button::DPadDown | Button::DPadLeft | Button::DPadRight => PadButton::Move,
        _ => PadButton::None,
    }
}

/// How the controls draw a pad's input.
pub fn pad_input(input: &Input) -> nettai_ui::PadInput {
    use nettai_ui::{PadIcon, PadInput};
    let of = |icon, way, text: &str| PadInput { icon, way, text: text.into() };
    let side = |left| if left { "L" } else { "R" };
    match input {
        Input::Key(_) => PadInput::default(),
        Input::Button(button) => match button {
            Button::North => of(PadIcon::Face, 0, ""),
            Button::East => of(PadIcon::Face, 1, ""),
            Button::South => of(PadIcon::Face, 2, ""),
            Button::West => of(PadIcon::Face, 3, ""),
            Button::DPadUp => of(PadIcon::Dpad, 0, ""),
            Button::DPadRight => of(PadIcon::Dpad, 1, ""),
            Button::DPadDown => of(PadIcon::Dpad, 2, ""),
            Button::DPadLeft => of(PadIcon::Dpad, 3, ""),
            Button::LeftShoulder | Button::RightShoulder => of(PadIcon::Shoulder, -1, side(*button == Button::LeftShoulder)),
            Button::LeftStick | Button::RightStick => of(PadIcon::StickPress, -1, side(*button == Button::LeftStick)),
            Button::Start => of(PadIcon::Start, -1, ""),
            Button::Back => of(PadIcon::Select, -1, ""),
            Button::Guide => of(PadIcon::Home, -1, ""),
            Button::LeftPaddle1 => of(PadIcon::Other, -1, "P1"),
            Button::RightPaddle1 => of(PadIcon::Other, -1, "P2"),
            Button::LeftPaddle2 => of(PadIcon::Other, -1, "P3"),
            Button::RightPaddle2 => of(PadIcon::Other, -1, "P4"),
            Button::Misc1 => of(PadIcon::Other, -1, "M1"),
            Button::Misc2 => of(PadIcon::Other, -1, "M2"),
            Button::Misc3 => of(PadIcon::Other, -1, "M3"),
            Button::Misc4 => of(PadIcon::Other, -1, "M4"),
            Button::Misc5 => of(PadIcon::Other, -1, "M5"),
            Button::Misc6 => of(PadIcon::Other, -1, "M6"),
            Button::Touchpad => of(PadIcon::Other, -1, "TP"),
        },
        Input::Axis { axis, dir } => {
            let plus = *dir == Dir::Positive;
            match axis {
                Axis::LeftX | Axis::RightX => of(PadIcon::Stick, if plus { 1 } else { 3 }, side(*axis == Axis::LeftX)),
                Axis::LeftY | Axis::RightY => of(PadIcon::Stick, if plus { 2 } else { 0 }, side(*axis == Axis::LeftY)),
                Axis::LeftTrigger => of(PadIcon::Trigger, -1, "L2"),
                Axis::RightTrigger => of(PadIcon::Trigger, -1, "R2"),
            }
        }
    }
}

/// An input by its name, as the UI has it (`SettingsView`'s words, for what isn't a key's or a button's own cap).
pub fn input_name(ui: &nettai_ui::AppWindow, input: &Input) -> String {
    use slint::ComponentHandle;
    let words = ui.global::<nettai_ui::SettingsView>();
    let cap = |cap: &str| cap.to_string();
    match input {
        Input::Key(name) => tayne::input::key_cap(name),
        Input::Button(button) => match button {
            Button::South => words.get_south().into(),
            Button::East => words.get_east().into(),
            Button::West => words.get_west().into(),
            Button::North => words.get_north().into(),
            Button::DPadUp => words.invoke_dpad("↑".into()).into(),
            Button::DPadDown => words.invoke_dpad("↓".into()).into(),
            Button::DPadLeft => words.invoke_dpad("←".into()).into(),
            Button::DPadRight => words.invoke_dpad("→".into()).into(),
            Button::Start => cap("START"),
            Button::Back => cap("SELECT"),
            Button::Guide => cap("HOME"),
            Button::LeftShoulder => cap("L"),
            Button::RightShoulder => cap("R"),
            Button::LeftStick => cap("L3"),
            Button::RightStick => cap("R3"),
            Button::LeftPaddle1 => cap("P1"),
            Button::RightPaddle1 => cap("P2"),
            Button::LeftPaddle2 => cap("P3"),
            Button::RightPaddle2 => cap("P4"),
            Button::Misc1 => cap("M1"),
            Button::Misc2 => cap("M2"),
            Button::Misc3 => cap("M3"),
            Button::Misc4 => cap("M4"),
            Button::Misc5 => cap("M5"),
            Button::Misc6 => cap("M6"),
            Button::Touchpad => words.get_touchpad().into(),
        },
        Input::Axis { axis, dir } => {
            let to = |minus: &str, plus: &str| if *dir == Dir::Positive { plus.into() } else { minus.into() };
            match axis {
                Axis::LeftX => words.invoke_left_stick(to("←", "→")).into(),
                Axis::LeftY => words.invoke_left_stick(to("↑", "↓")).into(),
                Axis::RightX => words.invoke_right_stick(to("←", "→")).into(),
                Axis::RightY => words.invoke_right_stick(to("↑", "↓")).into(),
                Axis::LeftTrigger => cap("L2"),
                Axis::RightTrigger => cap("R2"),
            }
        }
    }
}

/// The menus' fixed keys: the arrows, Enter, Num Enter and Space confirm, Esc goes back, Tab and Shift+Tab,
/// Delete and Backspace, Page Up and Down, Home and End. Whatever is bound, a binding can't take them.
fn fixed_action(code: KeyCode, shift: bool) -> Option<Action> {
    Some(match code {
        KeyCode::ArrowUp => Action::Up,
        KeyCode::ArrowDown => Action::Down,
        KeyCode::ArrowLeft => Action::Left,
        KeyCode::ArrowRight => Action::Right,
        KeyCode::Enter | KeyCode::NumpadEnter | KeyCode::Space => Action::Confirm,
        KeyCode::Escape => Action::Back,
        KeyCode::Tab if shift => Action::PreviousFocus,
        KeyCode::Tab => Action::NextFocus,
        KeyCode::Delete | KeyCode::Backspace => Action::Delete,
        KeyCode::PageUp => Action::PageUp,
        KeyCode::PageDown => Action::PageDown,
        KeyCode::Home => Action::Home,
        KeyCode::End => Action::End,
        _ => return None,
    })
}

/// The number row's keys as the custom screen takes them (`Player::press_key`): 1 to 0 for the hand's ten cells.
const NUMBER_ROW: [KeyCode; 10] = [
    KeyCode::Digit1,
    KeyCode::Digit2,
    KeyCode::Digit3,
    KeyCode::Digit4,
    KeyCode::Digit5,
    KeyCode::Digit6,
    KeyCode::Digit7,
    KeyCode::Digit8,
    KeyCode::Digit9,
    KeyCode::Digit0,
];

/// A key's place in the number row; none: it isn't one of its.
pub fn row_place(code: KeyCode) -> Option<u8> {
    NUMBER_ROW.iter().position(|k| *k == code).map(|s| s as u8)
}

/// What a key asks of the menus: their fixed keys first ([`fixed_action`]), then the keys bound to L and R
/// as previous and next. (The keys bound to A and B are nothing to the menus: the user, "actually z and x for
/// navigation is not very good, enter + esc was fine".) A text field being typed in takes its keys before this
/// (`App::key`).
pub fn menu_action(code: KeyCode, shift: bool, bindings: &Bindings) -> Option<Action> {
    if let Some(action) = fixed_action(code, shift) {
        return Some(action);
    }
    menu_of(bindings.of_key(code)).filter(|action| *action != Action::Menu)
}

/// What the keys held do, and when each press came (for the latency figures).
#[derive(Default)]
pub struct Keys {
    pub held: Acts,
    down: Down,
    /// The presses since the last tick, when each came.
    pub pressed: Vec<Instant>,
    /// The key held that repeats in the menus (a move, a scroll), on the app's clock (`App::repeat_key`).
    pub moving: Held<KeyCode>,
}

impl Keys {
    /// A key of the window, pressed or let go: what it is bound to follows it. (Whatever has the keys, so none
    /// sticks.)
    pub fn key(&mut self, bindings: &Bindings, code: KeyCode, pressed: bool, at: Instant) {
        self.down.key(key_name(code), pressed);
        let was = self.held;
        self.held = bindings.held(&self.down).collect();
        if !(self.held - was).is_empty() {
            self.pressed.push(at);
        }
    }

    /// Every key let go (the window lost the keyboard, the bindings changed).
    pub fn release(&mut self) {
        self.held = Acts::empty();
        self.down.clear();
        self.moving.stop();
    }
}

/// How far the right stick is tilted before it scrolls, and how fast it scrolls tilted all the way (units a
/// second). Between, the speed grows as the square of the tilt past the dead zone, for fine control near it.
const TILT_DEAD: f32 = 0.2;
const TILT_SPEED: f32 = 1600.0;

/// What the pads did since the last poll.
#[derive(Default)]
pub struct PadEvents {
    /// The menus' actions, in order.
    pub actions: Vec<Action>,
    /// The buttons pressed.
    pub buttons: Vec<Button>,
    /// What was pressed, or moved far enough to be meant, for a binding that is asked for.
    pub meant: Vec<Input>,
    /// What was newly pressed does, as bound.
    pub pressed: Acts,
    /// When the first press came.
    pub at: Option<Instant>,
}

/// The gamepads, through anypad. Every pad plays the one player, unless practice's dummy has the second
/// ([`Pad::apart`]).
#[derive(Default)]
pub struct Pad {
    /// The system's gamepads, while they can be read.
    gamepads: Option<Gamepads>,
    /// What each pad holds. (As it is on the pad: the bindings may change under it.)
    down: Down,
    /// The pads, in the order they were first used ([`is_use`]).
    pads: Vec<Id>,
    /// The second pad is practice's dummy's (its Action "a second pad"): its buttons aren't the player's, and
    /// its presses don't reach the menus.
    pub apart: bool,
    /// The directions as the menus' moves.
    moves: Moves,
}

impl Pad {
    /// Start reading gamepads: on the thread that polls them (the UI's).
    pub fn start() -> Pad {
        let gamepads = Gamepads::new().map_err(|why| crate::errors::log("starting to read gamepads", &why)).ok();
        Pad { gamepads, ..Pad::default() }
    }

    /// Whether `id` is the dummy's pad: the second used, while it is apart.
    fn dummys(&self, id: Id) -> bool {
        self.apart && self.pads.get(1) == Some(&id)
    }

    /// What the pad `id` holds, as `bindings` has it.
    fn held_on(&self, bindings: &Bindings, id: Id) -> Acts {
        bindings.pressed(|input| self.down.pad_has(id, input)).collect()
    }

    /// What the player's pads hold does, as `bindings` has them.
    pub fn held(&self, bindings: &Bindings) -> Acts {
        self.pads.iter().filter(|id| !self.dummys(**id)).fold(Acts::empty(), |held, id| held | self.held_on(bindings, *id))
    }

    /// How fast the player's pads' right sticks scroll, in units a second (down positive; the one tilted
    /// furthest), or None while none is past its dead zone.
    pub fn scroll_speed(&self) -> Option<f32> {
        let tilt = self.pads.iter().filter(|id| !self.dummys(**id)).map(|id| self.down.axis(*id, Axis::RightY)).max_by(|a, b| a.abs().total_cmp(&b.abs()))?;
        let past = ((tilt.abs() - TILT_DEAD) / (1.0 - TILT_DEAD)).min(1.0);
        (past > 0.0).then(|| tilt.signum() * past * past * TILT_SPEED)
    }

    /// What practice's dummy's pad holds does, while there is one (the second used, while it is apart).
    pub fn second(&self, bindings: &Bindings) -> Option<Acts> {
        let id = *self.pads.get(1).filter(|_| self.apart)?;
        Some(self.held_on(bindings, id))
    }

    /// Take what the pads did since the last poll (the dummy's pad's presses aren't the menus').
    pub fn poll(&mut self, bindings: &Bindings, now: Instant) -> PadEvents {
        let events = self.gamepads.as_mut().map(Gamepads::poll).unwrap_or_default();
        self.take(events, bindings, now)
    }

    fn take(&mut self, events: Vec<anypad::Event>, bindings: &Bindings, now: Instant) -> PadEvents {
        let mut out = PadEvents::default();
        for event in events {
            let id = event.pad;
            if is_use(event.kind) && !self.pads.contains(&id) {
                self.pads.push(id);
            }
            let dummys = self.dummys(id);
            let was = self.held_on(bindings, id);
            self.down.pad(&event);
            let fresh = self.held_on(bindings, id) - was;
            if event.kind == EventKind::Disconnected {
                self.pads.retain(|of| *of != id);
            }
            if dummys {
                continue;
            }
            out.pressed |= fresh;
            out.meant.extend(Input::meant(&event));
            if !fresh.is_empty() || matches!(event.kind, EventKind::Pressed(_)) {
                out.at.get_or_insert(now);
            }
            if let EventKind::Pressed(button) = event.kind {
                out.buttons.push(button);
            }
            out.actions.extend(match (self.moves.event(&event, now), event.kind) {
                (Some(dir), _) => Some(move_of(dir)),
                (None, EventKind::Pressed(button)) => bindings.pad_action(button),
                (None, EventKind::Moved(Axis::LeftTrigger | Axis::RightTrigger, _)) => menu_of(fresh),
                _ => None,
            });
        }
        // A direction held repeats, as a key does.
        out.actions.extend(self.moves.due(now).map(move_of));
        out
    }
}

/// Whether an event is its player's using the pad: a press, or a stick or a trigger moved halfway. (Every pad says it is
/// there as it comes, and a stick at rest may stir by itself.)
fn is_use(event: EventKind) -> bool {
    match event {
        EventKind::Pressed(_) => true,
        EventKind::Moved(_, at) => at.abs() > 0.5,
        _ => false,
    }
}

/// The on-screen pad (a phone, in battle): where its buttons are, and which finger holds which.
///
/// Slint's `TouchArea` follows one pointer, so the pad takes the window's touch events itself, before Slint
/// (`main`'s winit hook): a finger that comes down on a button is the pad's until it lifts, holds the button
/// under it, and holds another as it slides onto it (a thumb rolling from Left to Down). The four directions
/// are read as one control: anywhere in their square, the direction is the one the finger is farthest toward
/// from the middle, so a thumb needn't land on a key; in the very middle it holds none. A thumb already on them
/// holds the direction it is toward however far past the square it slides, until it is on another button.
///
/// A party battle's switches are taken only by a finger that comes down on one: none slides onto them (a thumb off
/// the buster), and the finger that did holds nothing else until it lifts.
#[derive(Default)]
pub struct TouchPad {
    /// Each button's place in the window, in units: a GBA button's bit number, and its rectangle (the UI says
    /// them as it lays the pad out).
    keys: Vec<(u8, Rect)>,
    /// Each finger on the pad, by the system's number for it, and the button under it (none: between two).
    fingers: Vec<(u64, Option<u8>)>,
    /// The buttons that give way, by bit (`TouchPad::give_way`): hidden, they take no finger.
    away: Buttons,
}

impl TouchPad {
    /// The mouse, as one more finger (the pad clicked on a desktop).
    pub const MOUSE: u64 = u64::MAX;
    /// How far outside a button a finger still holds it.
    const REACH: f32 = 8.0;
    /// The same, outside the directions' square, where no other button is.
    const DIRECTIONS_REACH: f32 = 20.0;
    /// The directions' bits: right, left, up, down.
    const DIRECTIONS: [u8; 4] = [4, 5, 6, 7];

    /// A party battle's switch.
    fn is_switch(button: u8) -> bool {
        Buttons::SWITCHES.contains(Buttons::from_bits_retain(1 << button))
    }

    /// The UI laid a button out at `rect`.
    pub fn place(&mut self, button: u8, rect: Rect) {
        match self.keys.iter_mut().find(|(b, _)| *b == button) {
            Some(key) => key.1 = rect,
            None => self.keys.push((button, rect)),
        }
    }

    /// The pad is these buttons where they are, and no others: a finger on one that went lets it go.
    pub fn lay(&mut self, keys: impl Iterator<Item = (u8, Rect)>) {
        self.keys.clear();
        self.keys.extend(keys);
        for (finger, held) in &mut self.fingers {
            if *finger != TouchPad::MOUSE && held.is_some_and(|b| !self.keys.iter().any(|(k, _)| *k == b)) {
                *held = None;
            }
        }
    }

    /// Where a button is, if the UI has said.
    pub fn rect(&self, button: u8) -> Option<Rect> {
        self.keys.iter().find(|(b, _)| *b == button).map(|(_, r)| *r)
    }

    /// The square the four directions make, if all four are laid out.
    fn directions(&self) -> Option<Rect> {
        let rects: Vec<Rect> = TouchPad::DIRECTIONS.iter().filter_map(|b| self.rect(*b)).collect();
        if rects.len() < 4 {
            return None;
        }
        let (x, y) = (rects.iter().map(|r| r.x).fold(f32::MAX, f32::min), rects.iter().map(|r| r.y).fold(f32::MAX, f32::min));
        let (right, bottom) = (rects.iter().map(Rect::right).fold(f32::MIN, f32::max), rects.iter().map(Rect::bottom).fold(f32::MIN, f32::max));
        Some(Rect { x, y, w: right - x, h: bottom - y })
    }

    /// What is at a point: nothing of the pad's (`None`), or the pad's, with the button there if there is one.
    /// The buttons in `away` (by bit) give way to what is under them (a phone held sideways: its directions, L, R
    /// and SELECT over the custom screen's window while it is open): they take no finger, and a finger on one lets it
    /// go.
    pub fn give_way(&mut self, away: Buttons) {
        self.away = away;
        for (_, held) in &mut self.fingers {
            if held.is_some_and(|b| away.contains(Buttons::from_bits_retain(1 << b))) {
                *held = None;
            }
        }
    }

    /// `thumb`: the finger is on the directions already. `lands`: it comes down here (the switches take no other).
    fn at(&self, x: f32, y: f32, thumb: bool, lands: bool) -> Option<Option<u8>> {
        let within = |r: &Rect, reach: f32| x >= r.x - reach && x < r.right() + reach && y >= r.y - reach && y < r.bottom() + reach;
        let directions = TouchPad::DIRECTIONS.iter().fold(Buttons::empty(), |m, b| m | Buttons::from_bits_retain(1 << b));
        let open = |b: u8| !self.away.contains(Buttons::from_bits_retain(1 << b)) && (lands || !TouchPad::is_switch(b));
        let on_other = self.keys.iter().any(|(b, r)| !TouchPad::DIRECTIONS.contains(b) && open(*b) && within(r, 0.0));
        let takes = |r: &Rect| within(r, 0.0) || !on_other && (thumb || within(r, TouchPad::DIRECTIONS_REACH));
        if let Some(square) = self.directions().filter(|r| !self.away.intersects(directions) && takes(r)) {
            let (dx, dy) = (x - (square.x + square.w / 2.0), y - (square.y + square.h / 2.0));
            // (The middle sixth holds none: a thumb at rest there isn't pressing a direction.)
            if dx.abs().max(dy.abs()) < square.w.min(square.h) / 12.0 {
                return Some(None);
            }
            return Some(Some(if dx.abs() > dy.abs() { if dx > 0.0 { 4 } else { 5 } } else if dy < 0.0 { 6 } else { 7 }));
        }
        let near = |r: &Rect| (x - (r.x + r.w / 2.0)).abs() + (y - (r.y + r.h / 2.0)).abs();
        self.keys
            .iter()
            .filter(|(b, r)| !TouchPad::DIRECTIONS.contains(b) && open(*b) && within(r, if TouchPad::is_switch(*b) { 0.0 } else { TouchPad::REACH }))
            .min_by(|a, b| near(&a.1).total_cmp(&near(&b.1)))
            .map(|(b, _)| Some(*b))
    }

    /// A finger came down. True if it is on the pad (and so the pad's until it lifts: nothing else gets it).
    pub fn down(&mut self, finger: u64, x: f32, y: f32) -> bool {
        let Some(button) = self.at(x, y, false, true) else { return false };
        self.fingers.retain(|(f, _)| *f != finger);
        self.fingers.push((finger, button));
        true
    }

    /// A finger moved. True if it is one of the pad's: it holds what is under it now, or nothing.
    pub fn moved(&mut self, finger: u64, x: f32, y: f32) -> bool {
        let thumb = self.under(finger).is_some_and(|b| TouchPad::DIRECTIONS.contains(&b));
        let under = self.under(finger).filter(|b| TouchPad::is_switch(*b)).or_else(|| self.at(x, y, thumb, false).flatten());
        match self.fingers.iter_mut().find(|(f, _)| *f == finger) {
            Some(held) => {
                held.1 = under;
                true
            }
            None => false,
        }
    }

    /// The button a finger holds: none where it is off the pad, between two, or not one of the pad's.
    pub fn under(&self, finger: u64) -> Option<u8> {
        self.fingers.iter().find(|(f, _)| *f == finger).and_then(|(_, b)| *b)
    }

    /// A finger lifted. True if it was one of the pad's.
    pub fn up(&mut self, finger: u64) -> bool {
        let before = self.fingers.len();
        self.fingers.retain(|(f, _)| *f != finger);
        self.fingers.len() != before
    }

    /// The mouse on a button, or off it (the UI's own word for it: one pointer).
    pub fn press(&mut self, button: Option<u8>) {
        self.fingers.retain(|(f, _)| *f != TouchPad::MOUSE);
        if button.is_some() {
            self.fingers.push((TouchPad::MOUSE, button));
        }
    }

    /// Every finger off (the battle no longer has the buttons: its menu opened, the window lost them).
    pub fn clear(&mut self) {
        self.fingers.clear();
    }

    /// Every button's place forgotten, and every finger off: the pad is laid out anew (the phone turned, from the
    /// pad under the picture to the one over it), each button saying its place again.
    pub fn forget(&mut self) {
        self.keys.clear();
        self.fingers.clear();
    }

    /// The buttons held, as the GBA's bits (the party battle's switches as theirs: [`Buttons::SWITCHES`]).
    pub fn held(&self) -> Buttons {
        self.fingers.iter().filter_map(|(_, b)| *b).filter(|b| *b < 16).fold(Buttons::empty(), |held, b| held | Buttons::from_bits_retain(1 << b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// The pad as the UI lays it out on a phone 390 by 800 (battle.slint's `TouchPad`, at its full size): the
    /// directions in a plus at the left (their square 16 to 226 across, 518 to 728 down), A and B at the right, A
    /// over and right of B, L and R over them, SELECT and START at the foot.
    fn pad() -> TouchPad {
        let mut pad = TouchPad::default();
        let at = |x: f32, y: f32, w: f32, h: f32| Rect { x, y, w, h };
        pad.place(6, at(86.0, 518.0, 70.0, 70.0));
        pad.place(5, at(16.0, 588.0, 70.0, 70.0));
        pad.place(4, at(156.0, 588.0, 70.0, 70.0));
        pad.place(7, at(86.0, 658.0, 70.0, 70.0));
        pad.place(0, at(279.0, 530.0, 95.0, 95.0));
        pad.place(1, at(238.0, 621.0, 95.0, 95.0));
        pad.place(9, at(16.0, 450.0, 132.0, 56.0));
        pad.place(8, at(242.0, 450.0, 132.0, 56.0));
        pad.place(2, at(91.0, 740.0, 96.0, 44.0));
        pad.place(3, at(203.0, 740.0, 96.0, 44.0));
        pad
    }

    /// A party battle's switch is pressed by a finger that comes down on it alone: one that slides onto it from the
    /// buster holds nothing there, one that misses it by a little is on nothing, and the one on it stays its.
    #[test]
    fn a_switch_takes_a_finger_that_lands_on_it() {
        let mut pad = TouchPad::default();
        pad.place(1, Rect { x: 200.0, y: 100.0, w: 80.0, h: 80.0 });
        pad.place(14, Rect { x: 128.0, y: 114.0, w: 52.0, h: 52.0 });
        assert!(pad.down(1, 240.0, 140.0));
        assert!(pad.moved(1, 150.0, 140.0));
        assert_eq!(pad.held(), Buttons::empty(), "slid off the buster");
        assert!(pad.moved(1, 240.0, 140.0));
        assert_eq!(pad.held(), Buttons::B);
        pad.up(1);
        assert!(!pad.down(2, 186.0, 140.0), "between the two");
        assert!(pad.down(3, 150.0, 140.0));
        assert_eq!(pad.held(), Buttons::SWITCH_LEFT);
        assert!(pad.moved(3, 240.0, 140.0));
        assert_eq!(pad.held(), Buttons::SWITCH_LEFT, "it doesn't become the buster's");
        pad.up(3);
        assert_eq!(pad.held(), Buttons::empty());
    }

    /// While the custom screen is open on a phone held sideways, the keys over its window give way: a finger there
    /// is not the pad's (it goes on to the picture), one already on a direction lets it go, and A, B and START are
    /// the pad's still; after, the pad is whole again.
    #[test]
    fn the_keys_over_the_window_give_way() {
        let mut pad = pad();
        assert!(pad.down(1, 196.0, 623.0));
        assert_eq!(pad.held(), Buttons::RIGHT);
        pad.give_way(crate::battle::PAD_OVER_WINDOW);
        assert_eq!(pad.held(), Buttons::empty(), "the held direction is let go");
        assert!(!pad.down(2, 121.0, 553.0), "up's place is the picture's");
        assert!(!pad.down(3, 80.0, 470.0), "L's place is the picture's");
        assert!(!pad.down(4, 130.0, 760.0), "SELECT's place is the picture's");
        assert!(pad.down(5, 320.0, 570.0) && pad.down(6, 250.0, 760.0));
        assert_eq!(pad.held(), Buttons::A | Buttons::START);
        pad.clear();
        pad.give_way(Buttons::empty());
        assert!(pad.down(2, 121.0, 553.0));
        assert_eq!(pad.held(), Buttons::UP);
    }

    /// A key held repeats as the game's menus do, 16 frames after the press, then every 5th, on a 60 Hz display's
    /// frames too (which don't divide the beat); after a stall it starts again rather than catching up, and another
    /// key let go leaves it held.
    #[test]
    fn a_held_move_repeats_at_the_games_rate() {
        let start = Instant::now();
        let at = |ms: f64| start + Duration::from_secs_f64(ms / 1000.0);
        let mut held = Held::default();
        held.start(KeyCode::ArrowDown, start);
        let frames = (0..120).map(|f| f as f64 * 1000.0 / 60.0);
        let repeats: Vec<f64> = frames.filter(|&ms| held.due(at(ms)).is_some()).collect();
        // (16 frames: 267.9 ms; then every 83.7 ms, 21 of them inside two seconds.)
        assert_eq!(repeats.len(), 21);
        assert!((266.0..285.0).contains(&repeats[0]), "{repeats:?}");
        assert_eq!(held.due(at(2600.0)), Some(KeyCode::ArrowDown));
        assert_eq!(held.due(at(2610.0)), None);
        held.let_go(KeyCode::ArrowUp);
        assert_eq!(held.due(at(2700.0)), Some(KeyCode::ArrowDown));
        held.let_go(KeyCode::ArrowDown);
        assert_eq!(held.due(at(2800.0)), None);
    }

    /// Two fingers hold two buttons, and one lifting leaves the other's held: a direction and A together.
    #[test]
    fn two_fingers_hold_two_buttons() {
        let mut pad = pad();
        assert!(pad.down(1, 40.0, 640.0));
        assert_eq!(pad.held(), Buttons::LEFT);
        assert!(pad.down(2, 330.0, 590.0));
        assert_eq!(pad.held(), Buttons::LEFT | Buttons::A);
        assert!(pad.down(3, 250.0, 660.0));
        assert_eq!(pad.held(), Buttons::LEFT | Buttons::A | Buttons::B);
        assert!(pad.up(2));
        assert_eq!(pad.held(), Buttons::LEFT | Buttons::B);
        assert!(pad.up(1));
        assert!(pad.up(3));
        assert_eq!(pad.held(), Buttons::empty());
        assert!(!pad.up(3));
    }

    /// A thumb rolls from one direction to the next without lifting; in the square's very middle it holds none;
    /// past the square's edge it still holds one; and it takes another button it slides onto.
    #[test]
    fn a_thumb_slides_across_the_directions() {
        let mut pad = pad();
        assert!(pad.down(1, 40.0, 640.0));
        assert_eq!(pad.held(), Buttons::LEFT);
        assert!(pad.moved(1, 120.0, 700.0));
        assert_eq!(pad.held(), Buttons::DOWN);
        assert!(pad.moved(1, 120.0, 625.0));
        assert_eq!(pad.held(), Buttons::empty());
        assert!(pad.moved(1, 190.0, 625.0));
        assert_eq!(pad.held(), Buttons::RIGHT);
        // (The corner between Up and Right, on neither key: the direction it is farther toward.)
        assert!(pad.moved(1, 185.0, 570.0));
        assert_eq!(pad.held(), Buttons::RIGHT);
        assert!(pad.moved(1, 120.0, 514.0));
        assert_eq!(pad.held(), Buttons::UP);
        // (Far past the square, on nothing else: still the way it is toward.)
        assert!(pad.moved(1, 200.0, 400.0));
        assert_eq!(pad.held(), Buttons::UP);
        assert!(!pad.down(2, 200.0, 400.0), "no finger comes down on them there");
        assert!(pad.moved(1, 330.0, 590.0));
        assert_eq!(pad.held(), Buttons::A);
    }

    /// What each finger holds, which the app taps the phone for as it changes to a button (`App::touched`): one
    /// finger's slide, another's press, a lift.
    #[test]
    fn each_finger_holds_its_own_button() {
        let mut pad = pad();
        assert_eq!(pad.under(1), None);
        assert!(pad.down(1, 40.0, 640.0));
        assert_eq!(pad.under(1), Some(5));
        assert!(pad.moved(1, 120.0, 700.0));
        assert_eq!(pad.under(1), Some(7));
        assert!(pad.moved(1, 120.0, 625.0));
        assert_eq!(pad.under(1), None);
        assert!(pad.down(2, 330.0, 590.0));
        assert_eq!((pad.under(1), pad.under(2)), (None, Some(0)));
        assert!(pad.up(2));
        assert_eq!(pad.under(2), None);
    }

    /// A finger that comes down off the pad isn't the pad's (the picture, MENU): it goes on to the UI, and
    /// moving it over a button later presses nothing.
    #[test]
    fn a_finger_elsewhere_is_the_uis() {
        let mut pad = pad();
        assert!(!pad.down(1, 200.0, 100.0));
        assert!(!pad.moved(1, 330.0, 590.0));
        assert_eq!(pad.held(), Buttons::empty());
        assert!(!pad.up(1));
        // (The mouse is one more finger: a pad clicked on a desktop, beside a finger's.)
        pad.press(Some(3));
        assert!(pad.down(1, 40.0, 640.0));
        assert_eq!(pad.held(), Buttons::START | Buttons::LEFT);
        pad.press(None);
        assert_eq!(pad.held(), Buttons::LEFT);
        pad.clear();
        assert_eq!(pad.held(), Buttons::empty());
    }

    /// The menus' keys are fixed: Enter, Num Enter and Space confirm and Esc goes back whatever is bound; the
    /// keys bound to A and B (Z and X at first) do nothing there; the keys bound to L and R are previous and
    /// next.
    #[test]
    fn the_menus_keys_are_fixed() {
        let at = |b: &Bindings, code| menu_action(code, false, b);
        let b = Bindings::default();
        for confirm in [KeyCode::Enter, KeyCode::NumpadEnter, KeyCode::Space] {
            assert_eq!(at(&b, confirm), Some(Action::Confirm));
        }
        assert_eq!(at(&b, KeyCode::Escape), Some(Action::Back));
        assert_eq!((at(&b, KeyCode::KeyZ), at(&b, KeyCode::KeyX)), (None, None));
        assert_eq!((at(&b, KeyCode::KeyA), at(&b, KeyCode::KeyS)), (Some(Action::Previous), Some(Action::Next)));
        assert_eq!(at(&b, KeyCode::ArrowUp), Some(Action::Up));
        assert_eq!(at(&b, KeyCode::Backspace), Some(Action::Delete));
        // A bound to Enter too: Enter still confirms, and Z is nothing to the menus.
        let mut enter = Bindings::default();
        enter.add(Acts::CHOOSE, Input::key("Enter"));
        assert_eq!((at(&enter, KeyCode::Enter), at(&enter, KeyCode::KeyZ)), (Some(Action::Confirm), None));
        // L on an arrow: the arrow moves.
        let mut up = Bindings::default();
        up.add(Acts::PREVIOUS, Input::key("ArrowUp"));
        assert_eq!(at(&up, KeyCode::ArrowUp), Some(Action::Up));
    }

    /// The pad's buttons follow the bindings too: A's confirms (east at first), B's goes back (south), the face
    /// button left of those two deletes (west), north is a screen's second action, the shoulders and Start are
    /// previous, next and the menu.
    #[test]
    fn the_pads_buttons_follow_the_bindings() {
        let b = Bindings::default();
        let at = |b: &Bindings, button| b.pad_action(button);
        assert_eq!(at(&b, Button::East), Some(Action::Confirm));
        assert_eq!(at(&b, Button::South), Some(Action::Back));
        assert_eq!(at(&b, Button::West), Some(Action::Delete));
        assert_eq!(at(&b, Button::North), Some(Action::Alternate));
        assert_eq!((at(&b, Button::LeftShoulder), at(&b, Button::RightShoulder)), (Some(Action::Previous), Some(Action::Next)));
        assert_eq!(at(&b, Button::Start), Some(Action::Menu));
        assert_eq!(at(&b, Button::DPadUp), Some(Action::Up));
        // A and B traded (A south, B east): south confirms, east goes back, west still deletes.
        let only = |b: &mut Bindings, bit, button| {
            while b.remove(bit, 0) {}
            b.add(bit, Input::Button(button));
        };
        let mut south = Bindings::default();
        only(&mut south, Acts::CHOOSE, Button::South);
        only(&mut south, Acts::TAKE_BACK, Button::East);
        assert_eq!((at(&south, Button::South), at(&south, Button::East), at(&south, Button::West)), (Some(Action::Confirm), Some(Action::Back), Some(Action::Delete)));
        // A on the D-pad: it moves, and east confirms.
        let mut pad = Bindings::default();
        only(&mut pad, Acts::CHOOSE, Button::DPadUp);
        assert_eq!((at(&pad, Button::DPadUp), pad.confirm_button()), (Some(Action::Up), Button::East));
    }

    /// A button bound to two keys is held until both are let go, and is pressed once.
    #[test]
    fn two_keys_hold_one_button() {
        let (mut b, now) = (Bindings::default(), Instant::now());
        b.add(Acts::SWITCH_LEFT, Input::key("Space"));
        let mut keys = Keys::default();
        keys.key(&b, KeyCode::KeyC, true, now);
        keys.key(&b, KeyCode::Space, true, now);
        keys.key(&b, KeyCode::KeyC, false, now);
        assert_eq!((keys.held, keys.pressed.len()), (Acts::SWITCH_LEFT, 1));
        keys.key(&b, KeyCode::Space, false, now);
        assert_eq!(keys.held, Acts::empty());
    }

    /// A trigger bound to L is the menus' previous, once each pull; the left stick moves in them.
    #[test]
    fn triggers_and_sticks_act_in_the_menus() {
        let (mut bindings, now) = (Bindings::default(), Instant::now());
        bindings.add(Acts::PREVIOUS, Input::Axis { axis: Axis::LeftTrigger, dir: Dir::Positive });
        let mut pad = Pad::default();
        let mut moved = |axis, to| pad.take(vec![anypad::Event { pad: Id(1), kind: EventKind::Moved(axis, to) }], &bindings, now);
        let pulled = moved(Axis::LeftTrigger, 0.9);
        assert_eq!((pulled.actions, pulled.pressed), (vec![Action::Previous], Acts::PREVIOUS | Acts::OPEN_CUSTOM));
        assert!(moved(Axis::LeftTrigger, 1.0).actions.is_empty(), "pulled further");
        assert_eq!(moved(Axis::LeftY, -0.9).actions, [Action::Up]);
    }

    /// Shift with Page Up, Page Down, Home or End scrolls; without Shift they are the menus' moves. A page is the
    /// view less a step (a step at least), and every scroll stops at the ends.
    #[test]
    fn scrolls_go_by_pages_and_stop_at_the_ends() {
        assert_eq!(scroll_key(KeyCode::PageDown, true), Some(Scroll::Page(1)));
        assert_eq!(scroll_key(KeyCode::Home, true), Some(Scroll::Top));
        assert_eq!(scroll_key(KeyCode::PageDown, false), None);
        assert_eq!(scroll_key(KeyCode::ArrowDown, true), None);
        assert_eq!(Scroll::Page(1).to(0.0, 1000.0, 400.0), 400.0 - Scroll::STEP);
        assert_eq!(Scroll::Page(-1).to(500.0, 1000.0, 400.0), 500.0 - (400.0 - Scroll::STEP));
        assert_eq!(Scroll::Page(1).to(0.0, 1000.0, 40.0), Scroll::STEP, "a short view: a step");
        assert_eq!(Scroll::Page(1).to(900.0, 1000.0, 400.0), 1000.0);
        assert_eq!(Scroll::By(-30.0).to(10.0, 1000.0, 400.0), 0.0);
        assert_eq!(Scroll::Bottom.to(10.0, 1000.0, 400.0), 1000.0);
        assert_eq!(Scroll::Top.to(10.0, 1000.0, 400.0), 0.0);
        assert_eq!(Scroll::Bottom.to(0.0, -5.0, 400.0), 0.0, "nothing to scroll");
    }

    /// Practice's dummy has the second pad that is used, whichever came first, and its presses aren't the player's.
    #[test]
    fn the_second_pad_used_is_the_dummys() {
        let (bindings, now) = (Bindings::default(), Instant::now());
        let (idle, first, second) = (Id(1), Id(2), Id(3));
        let mut pad = Pad { apart: true, ..Pad::default() };
        let mut take = |pads: &[(Id, EventKind)]| {
            let events = pads.iter().map(|(pad, kind)| anypad::Event { pad: *pad, kind: *kind }).collect();
            let pressed = pad.take(events, &bindings, now).pressed;
            (pressed, pad.held(&bindings), pad.second(&bindings))
        };
        let none = Acts::empty();
        let (a, b) = (Acts::USE_CHIP | Acts::CHOOSE, Acts::BUSTER | Acts::TAKE_BACK);
        let came = [idle, second, first].map(|id| (id, EventKind::Connected));
        assert_eq!(take(&came), (none, none, None));
        assert_eq!(take(&[(idle, EventKind::Moved(Axis::LeftX, 0.1))]), (none, none, None), "its stick stirs");
        assert_eq!(take(&[(first, EventKind::Pressed(Button::East))]), (a, a, None));
        assert_eq!(take(&[(second, EventKind::Moved(Axis::LeftX, -1.0))]), (none, a, Some(Acts::LEFT)));
        assert_eq!(take(&[(first, EventKind::Released(Button::East)), (second, EventKind::Pressed(Button::South))]), (none, none, Some(Acts::LEFT | b)));
        assert_eq!(take(&[(first, EventKind::Disconnected)]), (none, Acts::LEFT | b, None), "the only one left is the player's");
    }

    /// Settings of the GBA's buttons play as they did: what was bound anew is what each act of that button has, and an
    /// act that is new gives way to it.
    #[test]
    fn settings_of_the_gbas_buttons_are_kept() {
        let read = |text: &str| toml::from_str::<Bindings>(text).unwrap();
        let key = |name: &str| format!("{{ kind = \"key\", value = \"{name}\" }}");
        let pad = |name: &str| format!("{{ kind = \"button\", value = \"{name}\" }}");
        assert_eq!(read(""), Bindings::default());
        let usual = format!("a = [{}, {}]\nselect = [{}, {}]\n", key("KeyZ"), pad("east"), key("Backspace"), pad("select"));
        assert_eq!(read(&usual), Bindings::default());

        let b = read(&format!("a = [{}, {}]\nl = [{}]\n", key("KeyJ"), pad("west"), key("Equal")));
        let j = [Input::key("KeyJ"), Input::Button(Button::West)];
        assert_eq!((b.of(Acts::USE_CHIP), b.of(Acts::CHOOSE)), (&j[..], &j[..]));
        assert_eq!(b.of(Acts::PREVIOUS), [Input::key("Equal")]);
        assert_eq!(b.of(Acts::OPEN_CUSTOM), [Input::key("Equal"), Input::key("KeyS"), Input::Button(Button::RightShoulder)]);
        assert_eq!(b.of(Acts::SPECIAL), [Input::key("Equal")], "its button chooses");
        assert_eq!(b.of(Acts::CROSSES), Acts::CROSSES.usual());
        assert_eq!(b.of(Acts::SWITCH_LEFT), Acts::SWITCH_LEFT.usual());
        // Written, they are of the acts, and read back the same.
        assert_eq!(read(&toml::to_string(&b).unwrap()), b);
    }

    /// At first the keys and the pad's buttons are the GBA's on both of the battle's screens.
    #[test]
    fn the_usual_inputs_are_the_gbas_buttons() {
        let b = Bindings::default();
        for (key, pad, button) in [
            (KeyCode::KeyZ, Button::East, Buttons::A),
            (KeyCode::KeyX, Button::South, Buttons::B),
            (KeyCode::Enter, Button::Start, Buttons::START),
            (KeyCode::ArrowUp, Button::DPadUp, Buttons::UP),
        ] {
            for custom in [false, true] {
                assert_eq!((b.of_key(key).buttons(custom), b.of_pad(pad).buttons(custom)), (button, button), "{key:?}");
            }
        }
        assert_eq!(b.of_key(KeyCode::KeyS).buttons(true), Buttons::R);
        // (There is no running: L does nothing on the custom screen.)
        for l in [b.of_key(KeyCode::KeyA), b.of_pad(Button::LeftShoulder)] {
            assert_eq!((l.buttons(false), l.buttons(true)), (Buttons::L, Buttons::empty()));
        }
        assert_eq!((b.of_key(KeyCode::Minus).hand_key(), b.of_pad(Button::West).hand_key()), (Some(10), Some(11)));
    }

    /// The right stick scrolls past its dead zone, up negative, faster the further it is tilted; the dummy's pad's
    /// doesn't.
    #[test]
    fn the_right_stick_scrolls_past_its_dead_zone() {
        let mut pad = Pad::default();
        assert_eq!(pad.scroll_speed(), None);
        let (first, second) = (Id(1), Id(2));
        let tilt = |pad: &mut Pad, id, to| {
            pad.take(vec![anypad::Event { pad: id, kind: EventKind::Moved(Axis::RightY, to) }], &Bindings::default(), Instant::now());
            pad.scroll_speed()
        };
        assert_eq!(tilt(&mut pad, first, 0.1), None, "inside the dead zone");
        assert_eq!(tilt(&mut pad, first, -1.0), Some(-TILT_SPEED));
        let half = tilt(&mut pad, first, 0.6).unwrap();
        assert!(half > 0.0 && half < TILT_SPEED / 2.0, "{half}");
        tilt(&mut pad, first, 0.0);
        assert_eq!(tilt(&mut pad, second, 1.0), Some(TILT_SPEED));
        pad.apart = true;
        assert_eq!(pad.scroll_speed(), None, "the dummy's");
    }
}
