//! A party battle's party beside the battle (EXE5 DS's bottom screen, its party panel: docs/design/exe5ds-map.md §4.2):
//! the player's switches asked of the battle, and what the window shows of the party.
//!
//! **The switches** are two controls of the app's own ([`Buttons::SWITCH_LEFT`], [`Buttons::SWITCH_RIGHT`]:
//! the keys and pad buttons bound to them, and on a phone the pad's two switch buttons), never buttons of the battle:
//! a press asks the player to switch to the member the panel's button names (`Player::ask_switch`, which the next
//! tick carries once, as the DS's X and Y request a frame), the left Y's and the right X's (`nettai_frontend::party::
//! Panel`). A button that names no member does nothing; what the battle refuses (the round's limit, a member at 0 HP)
//! is its own, with its sound.
//!
//! **A navi with two charged moves** and no partners (EXE4's twelve) switches between them with the right one,
//! whose button names the one that is on; the left one is the rules' to say the use of (WindMan's turns his wind around;
//! the others' does as the right).
//!
//! **What is shown** is read from the battle each frame through the frontend (`nettai_frontend::party::view`: the
//! members, their HP, the member on the field, the switches made), with the panel's two buttons and the round's limit,
//! which the build's rules say (`Overview::switches`, asked once of the side's setup as the battle first shows a
//! party). Nothing of it is the simulation's. In Classic the partners are in the battle's picture, drawn as the game
//! would ([`PartyState::tabs`]); with the deck they are the deck's, and on a phone's pad its buttons' too.

use crate::input::Buttons;
use nettai_frontend::party::{self, Panel};
use nettai_ui::{PadInput, PartyHud, PartyMember};
use slint::{ModelRc, VecModel};

/// The size in units of a head on a plate, as the deck's plates have it.
pub const HEAD: (f32, f32) = (33.0 * 96.0 / 51.0, 33.0);

/// The pictures of a navi: its face, and its head on a plate (empty: it has none); the collection's art at `redrawn` display
/// pixels a unit, or (none) the game's faces.
pub fn pictures_of(redrawn: Option<f32>, kit: Option<&crate::builds::Kit>, navi: nettai_content_api::NaviHandle) -> [slint::Image; 2] {
    let Some(kit) = kit else { return Default::default() };
    let size = |factor: f32| ((HEAD.0 * factor).round() as u32, (HEAD.1 * factor).round() as u32);
    let head = redrawn.and_then(|factor| kit.pictures.member(navi, size(factor)));
    // (As wide as the widest place of one: the phone's pad's.)
    [kit.pictures.navi(navi, redrawn.map(|factor| (48.0 * factor).round().max(2.0) as u32)), head.unwrap_or_default()]
}

/// What the window keeps of a battle's party.
#[derive(Default)]
pub struct PartyState {
    panel: Panel,
    /// The panel as the battle's picture has it: a switch there is made when the emotion window's navi changes.
    picture: party::Tabs,
    /// The switches held last frame: a press is one held now and not then.
    held: Buttons,
    /// The round's limit of switches, once asked of the side's setup (none inside: its rules have none).
    limit: Option<Option<u32>>,
    /// What the window was told last.
    shown: Option<PartyHud>,
}

impl PartyState {
    /// The frame's buttons held, `held` (the app's, the switches among them): the switch a press asks for put to the
    /// player, and the battle's buttons alone given back.
    pub fn take_switches(&mut self, player: &mut nettai_frontend::Player, side: u8, held: Buttons) -> Buttons {
        let switches = held & Buttons::SWITCHES;
        let pressed = switches - self.held;
        self.held = switches;
        self.panel.follow(party::view(player.battle(), side).as_ref());
        let button = if pressed.contains(Buttons::SWITCH_LEFT) {
            Some(0)
        } else if pressed.contains(Buttons::SWITCH_RIGHT) {
            Some(1)
        } else {
            None
        };
        let b = player.battle();
        // (Of a navi with two charged moves, the right asks for the other, the left for what the rules have it do.)
        let other = |button| party::charged_move(b, side).map(|on| if button == 0 { 2 } else { on ^ 1 });
        if let Some(place) = button.and_then(|b| self.panel.member(b).or_else(|| other(b))) {
            player.ask_switch(place);
        }
        held - Buttons::SWITCHES
    }

    /// Side `side`'s partners for the battle's own picture, this frame (none: it has none).
    pub fn tabs(&mut self, b: &nettai_battle::Battle, side: u8) -> Option<nettai_render::hud::PartyTabs> {
        self.picture.follow(b, side);
        self.picture.shown(|| *self.limit.get_or_insert_with(|| party::limit(b, side)))
    }

    /// What the window shows of side `side`'s party this frame (none: it has no partners), told to the UI where it
    /// changed. `moves` are the names of the charged move and the B+Back special its navi has on, where it has two of them
    /// (`Names::moves`); `pictures`
    /// gives a navi's ([`pictures_of`]); `keys` the two switches' controls as bound.
    pub fn show(&mut self, shell: &nettai_ui::Shell, b: &nettai_battle::Battle, side: u8, moves: [Option<String>; 2], pictures: impl Fn(nettai_content_api::NaviHandle) -> [slint::Image; 2], keys: [(slint::SharedString, PadInput); 2]) {
        if let Some(hud) = self.hud(b, side, moves, pictures, keys) {
            shell.set_party(hud);
        }
    }

    /// What was shown last ([`PartyState::hud`]).
    pub fn shown(&self) -> PartyHud {
        self.shown.clone().unwrap_or_default()
    }

    /// What is shown of side `side`'s party in `b` this frame (a default, not shown: it has no partners), where it
    /// changed since the last frame (none: as it was). `pictures` gives a navi's ([`pictures_of`]); `keys` the two switches' controls
    /// (none shown where they are nobody's: a replay's).
    #[allow(clippy::too_many_arguments)]
    pub fn hud(&mut self, b: &nettai_battle::Battle, side: u8, moves: [Option<String>; 2], pictures: impl Fn(nettai_content_api::NaviHandle) -> [slint::Image; 2], keys: [(slint::SharedString, PadInput); 2]) -> Option<PartyHud> {
        let view = party::view(b, side);
        self.panel.follow(view.as_ref());
        let hud = match &view {
            None if moves[0].is_none() => PartyHud::default(),
            None => {
                let [(left_key, left_pad), (right_key, right_pad)] = keys;
                let [charged_move, back_special] = moves.map(|m| m.unwrap_or_default().into());
                PartyHud { charged_move, back_special, left_key, right_key, left_pad, right_pad, ..Default::default() }
            }
            Some(v) => {
                let limit = *self.limit.get_or_insert_with(|| party::limit(b, side));
                let place = |m: Option<u8>| m.map_or(-1, |m| m as i32);
                let members: Vec<PartyMember> = v.members.iter().map(|m| {
                    let [face, head] = pictures(m.navi);
                    PartyMember { face, head, hp: m.hp as i32, max_hp: m.max_hp as i32 }
                }).collect();
                let [(left_key, left_pad), (right_key, right_pad)] = keys;
                PartyHud {
                    shown: true,
                    members: ModelRc::new(VecModel::from(members)),
                    active: self.panel.active() as i32,
                    left: place(self.panel.member(0)),
                    right: place(self.panel.member(1)),
                    switches: v.switches as i32,
                    limit: limit.map_or(v.switches as i32, |l| l as i32),
                    left_key,
                    right_key,
                    left_pad,
                    right_pad,
                    ..Default::default()
                }
            }
        };
        if self.shown.as_ref().is_some_and(|s| same(s, &hud)) {
            return None;
        }
        self.shown = Some(hud.clone());
        Some(hud)
    }
}

/// Whether two of what the window shows are alike (an image's own pixels aren't compared: a navi's face is its).
fn same(a: &PartyHud, b: &PartyHud) -> bool {
    use slint::Model;
    let members = |h: &PartyHud| h.members.iter().map(|m| (m.hp, m.max_hp)).collect::<Vec<_>>();
    a.charged_move == b.charged_move && a.back_special == b.back_special && (a.shown, a.active, a.left, a.right, a.switches, a.limit, &a.left_key, &a.right_key, &a.left_pad, &a.right_pad) == (b.shown, b.active, b.left, b.right, b.switches, b.limit, &b.left_key, &b.right_key, &b.left_pad, &b.right_pad) && members(a) == members(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nettai_battle::input::Keys;
    use nettai_frontend::driver::{InFight, LivePlayer, OnCustomScreen, Opponent, bot_tick};

    /// Either control puts the other of a navi's two charged moves on, a press at a time.
    #[test]
    fn either_control_switches_the_charged_move() {
        let content = nettai_match::testing::exe4_content();
        let side = format!("navi = \"roll\"\nfolder = [{}]\n", "{ chip = \"cannon\", code = \"A\" },".repeat(30));
        let m = nettai_match::parse(&content, &format!("game = \"exe4\"\nseed = 7\n[[round]]\n[left]\n{side}[right]\n{side}")).unwrap();
        let live = LivePlayer::against(nettai_match::Set::of(&content, &m, 7), Opponent { in_fight: InFight::StandsStill, on_custom_screen: OnCustomScreen::PicksFirst }, 9);
        let mut p = nettai_frontend::Player::with(nettai_render::Renderer::new(Default::default()), None, None, Box::new(live));
        let mut state = PartyState::default();
        while !p.battle().custom.sides[0].in_custom {
            assert!(p.tick(Keys::empty()));
        }
        for (button, on) in [(Buttons::SWITCH_RIGHT, 1), (Buttons::SWITCH_LEFT, 0)] {
            for held in [button, button, Buttons::empty()] {
                assert_eq!(state.take_switches(&mut p, 0, held), Buttons::empty());
                assert!(p.tick(Keys::empty()));
            }
            assert_eq!(party::charged_move(p.battle(), 0), Some(on), "{button:?} on the custom screen");
        }
        while p.battle().round.mode != nettai_battle::battle::mode::FIGHTING {
            let input = bot_tick(p.battle(), 0, p.ticks() as u32);
            if let Some(choice) = input.choice {
                p.choose(choice);
            }
            assert!(p.tick(input.held) && p.ticks() < 3000);
        }
        for _ in 0..120 {
            assert!(p.tick(Keys::empty()));
        }
        assert_eq!(party::charged_move(p.battle(), 0), Some(0));
        for (button, on) in [(Buttons::SWITCH_RIGHT, 1), (Buttons::SWITCH_RIGHT, 0), (Buttons::SWITCH_LEFT, 1), (Buttons::SWITCH_LEFT, 0)] {
            for held in [button, button, button, Buttons::empty(), Buttons::empty()] {
                assert_eq!(state.take_switches(&mut p, 0, held), Buttons::empty());
                assert!(p.tick(Keys::empty()));
            }
            assert_eq!(party::charged_move(p.battle(), 0), Some(on), "{button:?}");
        }
    }
}
