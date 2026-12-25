//! The battle deck on the window (docs/design/battle-deck.md): what the library's deck has where
//! (`nettai_frontend::deck`), with the names, the pictures and the controls the window draws each item with; the
//! mouse's and a finger's presses on it; and the places of the keys of the fight's pad for the fingers.

use crate::builds::Kit;
use crate::games::Names;
use crate::input::{Bindings, Buttons, TouchPad};
use crate::nav::Rect;
use nettai_battle::Battle;
use nettai_battle::content::{ButtonHandle, ChipClass, ChipFlags};
use nettai_frontend::Player;
use nettai_frontend::game::Graphics;
use nettai_frontend::deck::{Item, Kind, Room, Shape};
use nettai_frontend::pointer::{PointerButton, PointerEvent, PointerKind};
use nettai_render::custom::ShownDamage;
use nettai_render::pictures::Image;
use nettai_ui::{DeckClass, DeckItem, DeckKind, DeckView, Hint, PartyHud};
use slint::{Model, ModelRc, VecModel};
use std::collections::HashMap;
use std::rc::Rc;

/// What the window keeps of a battle's deck.
#[derive(Default)]
pub struct DeckState {
    /// The items as the window has them, and what they were made of.
    shown: Rc<VecModel<DeckItem>>,
    made_of: Option<(Vec<Item>, Buttons, &'static str, bool)>,
    buttons: HashMap<ButtonHandle, slint::Image>,
    /// The emotion window as it was drawn last.
    emotion: Option<(Image, slint::Image)>,
    /// The mouse holds one of the pad's keys down.
    pressing: bool,
    /// It is on something a click takes that isn't the custom screen's.
    over_key: bool,
    /// On a phone: a keyboard or a gamepad was used since a finger last was, so the focus shows.
    keyed: bool,
}

/// What the window's items are made with.
pub struct Made<'a> {
    pub kit: &'a Kit,
    pub graphics: &'a Graphics,
    pub lang: &'static str,
    pub bindings: &'a Bindings,
    pub party: PartyHud,
    /// Who the player is against, by name.
    pub opponent: &'a slint::SharedString,
    pub held: Buttons,
}

/// What a press on an item does, but the custom screen's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// Holds a button of the pad, by its bit.
    Key(u8),
    Menu,
}

/// The press an item takes, if it is one of the pad's keys.
fn press_of(item: &Item) -> Option<Press> {
    match item.kind {
        Kind::Menu => Some(Press::Menu),
        // (The switches' bits: `Buttons::SWITCHES`.)
        Kind::Switch(k) => Some(Press::Key(14 + k)),
        _ if !item.keys.is_empty() => Some(Press::Key(item.keys.bits().trailing_zeros() as u8)),
        _ => None,
    }
}

/// The deck's room in a battle `width` by `height` units, laid out as the window is.
/// `touch`: a phone's, whose fight has its pad there.
pub fn room(width: f32, height: f32, phone: bool, sideways: bool, touch: bool) -> Room {
    let shape = if phone {
        Shape::Upright
    } else if sideways {
        Shape::Sideways
    } else {
        Shape::Wide
    };
    Room { shape, width, height, touch: phone || touch }
}

impl DeckState {
    /// The deck isn't shown.
    pub fn hide(&mut self, view: &DeckView, touch: &mut TouchPad) {
        if view.get_shown() {
            view.set_shown(false);
            touch.forget();
            *self = DeckState::default();
        }
    }

    /// Tell the window the deck as the battle stands, and the fingers where its keys are.
    /// `corner`: the battle's own corner in the window, which the keys' places are from.
    pub fn show(&mut self, view: &DeckView, player: &mut Player, room: Room, touch: &mut TouchPad, corner: (f32, f32), made: Made) {
        if !view.get_shown() {
            touch.forget();
            view.set_items(ModelRc::from(self.shown.clone()));
            view.set_shown(true);
        }
        view.set_foot(room.foot().0);
        view.set_corner(room.corner());
        let items = player.deck_items();
        // The keys' places. (The menu's isn't a key: its tap is the pointer's.)
        touch.lay(items.iter().filter_map(|i| match press_of(i)? {
            Press::Key(bit) => Some((bit, Rect { x: corner.0 + i.at.x, y: corner.1 + i.at.y, w: i.at.w, h: i.at.h })),
            Press::Menu => None,
        }));
        view.set_hand(self.over_key || player.pointer_on_target());
        let side = player.battle().setup.local_side;
        let emotion = self.emotion(player, side);
        let focus = !room.touch || self.keyed;
        let of = (items, made.held, made.lang, focus);
        let party = made.party.shown;
        if self.made_of.as_ref() == Some(&of) && !emotion && !party {
            return;
        }
        let b = player.battle();
        for (k, item) in of.0.iter().enumerate() {
            let item = self.item(b, side, item, &made, room, focus);
            match self.shown.row_data(k) {
                Some(was) if was == item => {}
                Some(_) => self.shown.set_row_data(k, item),
                None => self.shown.push(item),
            }
        }
        while self.shown.row_count() > of.0.len() {
            self.shown.remove(self.shown.row_count() - 1);
        }
        self.made_of = Some(of);
    }

    /// The emotion window drawn anew, where it changed.
    fn emotion(&mut self, player: &mut Player, side: u8) -> bool {
        let Some(now) = player.emotion_window(side) else { return self.emotion.take().is_some() };
        if self.emotion.as_ref().is_some_and(|(was, _)| *was == now) {
            return false;
        }
        let shown = crate::builds::pictures::image(Some(now.clone()));
        self.emotion = Some((now, shown));
        true
    }

    /// An item as the window draws it.
    fn item(&mut self, b: &Battle, side: u8, i: &Item, made: &Made, room: Room, focus: bool) -> DeckItem {
        let content = &b.content;
        let names = Names::of(content, made.graphics);
        let pictures = &made.kit.pictures;
        let hint = |bit: Buttons| match room.touch {
            true => Hint::default(),
            false => Hint { key: made.bindings.key_cap(bit).into(), pad: made.bindings.pad_face(bit), ..Default::default() },
        };
        let mut out = DeckItem {
            x: i.at.x,
            y: i.at.y,
            width: i.at.w,
            height: i.at.h,
            code: i.code.map(String::from).unwrap_or_default().into(),
            damage: damage(i).into(),
            beside: i.beside,
            picked: i.picked as i32,
            dim: i.dim,
            focus: i.focus && focus,
            on: i.on,
            held: matches!(press_of(i), Some(Press::Key(bit)) if made.held.contains(Buttons::from_bits_retain(1 << bit))),
            regular: i.regular,
            alternate: i.alternate,
            uses: i.uses as i32,
            value: i.value,
            most: i.most,
            tone: i.tone as i32,
            ..Default::default()
        };
        if let Some(chip) = i.chip {
            let data = content.chip(chip);
            out.text = names.chip(chip).into();
            out.picture = pictures.art(chip);
            out.element = pictures.chip_element(chip);
            out.class = match data.class {
                _ if data.flags.contains(ChipFlags::DARK) => DeckClass::Dark,
                ChipClass::Mega => DeckClass::Mega,
                ChipClass::Giga => DeckClass::Giga,
                _ => DeckClass::Standard,
            };
        }
        if let Some(form) = i.form {
            out.text = names.form(form).into();
            out.picture = pictures.face(form);
        }
        out.kind = match i.kind {
            Kind::Me => {
                out.picture = self.emotion.as_ref().map(|(_, shown)| shown.clone()).unwrap_or_default();
                DeckKind::Me
            }
            Kind::Foe => {
                out.text = made.opponent.clone();
                DeckKind::Foe
            }
            Kind::Clock => DeckKind::Clock,
            Kind::Gauge => DeckKind::Gauge,
            Kind::Blank => DeckKind::Blank,
            Kind::Chip => DeckKind::Chip,
            Kind::Button(button) => {
                // (Its name, as the words go by; what it holds or would unite with is its picture.)
                let name = &content.defs.button(button).name;
                (out.text, out.more) = (name.as_str().into(), name.replace('_', " ").into());
                if i.form.is_none() && i.chip.is_none() {
                    out.picture = self.buttons.entry(button).or_insert_with(|| crate::builds::pictures::image(nettai_render::pictures::button(&made.graphics.game_graphics().view(), b, side, button))).clone();
                }
                DeckKind::Button
            }
            Kind::FormTab => DeckKind::FormTab,
            Kind::Form => DeckKind::Form,
            Kind::Ok => {
                out.hint = hint(Buttons::START);
                DeckKind::Ok
            }
            Kind::Waiting => DeckKind::Waiting,
            Kind::Custom => {
                out.hint = hint(Buttons::L);
                DeckKind::Custom
            }
            Kind::Next => {
                out.hint = hint(Buttons::A);
                DeckKind::Next
            }
            Kind::Buster => DeckKind::Buster,
            Kind::Direction => {
                out.value = i.keys.bits().trailing_zeros() as i32;
                DeckKind::Direction
            }
            Kind::Switch(k) => {
                let at = if k == 0 { made.party.left } else { made.party.right };
                match usize::try_from(at).ok().and_then(|at| made.party.members.row_data(at)) {
                    Some(m) => (out.picture, out.value, out.most) = (m.face, m.hp, m.max_hp),
                    None => out.dim = true,
                }
                (out.picked, out.uses) = (made.party.switches * k as i32, made.party.limit * k as i32);
                if !room.touch {
                    out.hint = if k == 0 { made.party.left_key.clone() } else { made.party.right_key.clone() };
                }
                DeckKind::Switch
            }
            Kind::Menu => DeckKind::Menu,
            Kind::Description => {
                let run = || names.run_message(b.stats[side as usize & 1].navi);
                let text = i.chip.map(|c| names.chip_description(c)).or_else(|| i.form.map(|f| names.form_description(f))).unwrap_or_else(run);
                out.more = text.unwrap_or_default().into();
                // (The whole name, where the deck has the game's short one.)
                if let Some(name) = i.chip.map(|c| names.chip_long(c)).or_else(|| i.form.map(|f| names.form_long(f))) {
                    out.text = name.into();
                }
                DeckKind::Description
            }
        };
        out
    }

    /// The pointer at a place on the deck, in units: a press of one of its keys (none: nothing of the pad's), or
    /// the custom screen's to take. True as well for the menu's.
    pub fn point(&mut self, player: &mut Player, touch: &mut TouchPad, kind: PointerKind, button: PointerButton, x: f32, y: f32) -> Option<Press> {
        self.keyed = false;
        let under = player.deck_items().iter().find(|i| i.at.holds(x, y)).and_then(press_of);
        self.over_key = under.is_some() && kind != PointerKind::Left;
        if self.pressing && matches!(kind, PointerKind::Up | PointerKind::Cancel | PointerKind::Left) {
            self.pressing = false;
            touch.press(None);
            return None;
        }
        if kind == PointerKind::Down && button == PointerButton::Primary && under.is_some() {
            if let Some(Press::Key(bit)) = under {
                self.pressing = true;
                touch.press(Some(bit));
            }
            return under;
        }
        player.point_deck(PointerEvent { kind, button, x, y });
        None
    }

    /// The keys or a gamepad hold something: they are what is played with.
    pub fn keyed(&mut self, held: Buttons) {
        self.keyed |= !held.is_empty();
    }
}

/// An item's damage in words: the chip's, twice it where the navi doubles the next, and what the navi adds.
fn damage(i: &Item) -> String {
    let own = match i.damage {
        ShownDamage::None => return String::new(),
        ShownDamage::Unknown => "????".to_string(),
        ShownDamage::Of(n) => n.to_string(),
    };
    let doubled = if i.doubled { "×2" } else { "" };
    if i.bonus > 0 { format!("{own}+{}{doubled}", i.bonus) } else { format!("{own}{doubled}") }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nettai_battle::input::Keys;

    /// A finger's or the mouse's press goes to the item's own button.
    #[test]
    fn an_items_press_is_its_buttons_bit() {
        let item = |kind, keys| Item { kind, keys, ..Item::of(kind) };
        assert_eq!(press_of(&item(Kind::Next, Keys::A)), Some(Press::Key(0)));
        assert_eq!(press_of(&item(Kind::Buster, Keys::B)), Some(Press::Key(1)));
        assert_eq!(press_of(&item(Kind::Custom, Keys::L)), Some(Press::Key(9)));
        assert_eq!(press_of(&item(Kind::Switch(1), Keys::empty())), Some(Press::Key(15)));
        assert_eq!(press_of(&item(Kind::Menu, Keys::empty())), Some(Press::Menu));
        assert_eq!(press_of(&item(Kind::Ok, Keys::empty())), None);
    }
}
