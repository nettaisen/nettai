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
//! **A navi with two charged moves** and no partners (EXE4's twelve) switches between them with the same two controls:
//! either asks for the one that isn't on, in the fight, and one button names the one that is.
//!
//! **What is shown** is read from the battle each frame through the frontend (`nettai_frontend::party::view`: the
//! members, their HP, the member on the field, the switches made), with the panel's two buttons and the round's limit,
//! which the build's rules say (`Overview::switches`, asked once of the side's setup as the battle first shows a
//! party). Nothing of it is the simulation's. On the game's own screens with its own HUD (Classic, with Sharp HUD off:
//! Original graphics) the partners are in the battle's picture, drawn as the game would ([`PartyState::tabs`]), and the
//! window has no strip of them.

use crate::input::Buttons;
use nettai_frontend::party::{self, Panel};
use nettai_ui::{PadInput, PartyHud, PartyMember};
use slint::{ModelRc, VecModel};

/// The size in units of a head on a plate of the strip's (`PartyStrip`), as the deck's plates have it.
pub const HEAD: (f32, f32) = (33.0 * 96.0 / 51.0, 33.0);

/// The pictures of a navi: its face, and its head on a plate (empty: it has none).
pub fn pictures_of(shell: &crate::shell::Shell, kit: Option<&crate::builds::Kit>, navi: nettai_content_api::NaviHandle) -> [slint::Image; 2] {
    let Some(kit) = kit else { return Default::default() };
    let size = |factor: f32| ((HEAD.0 * factor).round() as u32, (HEAD.1 * factor).round() as u32);
    let head = shell.redrawn_chips().and_then(|factor| kit.pictures.member(navi, size(factor)));
    // (As wide as the widest place of one: the phone's pad's.)
    [kit.pictures.navi(navi, shell.face_width(48.0)), head.unwrap_or_default()]
}

/// What the window keeps of a battle's party.
#[derive(Default)]
pub struct PartyState {
    panel: Panel,
    /// The panel as the battle's picture has it: a switch there is made when the emotion window's navi changes.
    picture: Panel,
    /// The switches held last frame: a press is one held now and not then.
    held: Buttons,
    /// The round's limit of switches, once asked of the side's setup (none inside: its rules have none).
    limit: Option<Option<u32>>,
    /// What the window was told last.
    shown: Option<PartyHud>,
}

/// The switches' limit side `side` of `b` plays by, as its rules' overview says it of the side's setup.
fn limit_of(b: &nettai_battle::Battle, game: &str, side: u8) -> Option<u32> {
    overview(b, game, side)?.switches
}

/// What the rules of `b` say side `side`'s setup comes to.
pub fn overview(b: &nettai_battle::Battle, game: &str, side: u8) -> Option<nettai_match::build::Overview> {
    let block = b.setup.players[side as usize & 1].rules.clone()?;
    let side = nettai_match::Side { facts: nettai_match::facts::Facts::of_block(block) };
    nettai_match::build::Checked::of(&b.content, game, &side).overview(&b.content, &side)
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
        // (Its other charged move, only in the fight: on the custom screen the controls may be the hand's.)
        let fighting = b.round.mode == nettai_battle::battle::mode::FIGHTING;
        let other = party::charged_move(b, side).filter(|_| fighting).map(|on| on ^ 1);
        if let Some(place) = button.and_then(|b| self.panel.member(b).or(other)) {
            player.ask_switch(place);
        }
        held - Buttons::SWITCHES
    }

    /// Side `side`'s partners for the battle's own picture, this frame (none: it has none).
    pub fn tabs(&mut self, b: &nettai_battle::Battle, game: &str, side: u8) -> Option<nettai_render::hud::PartyTabs> {
        let view = party::view(b, side);
        let coming = view.as_ref().and_then(|v| v.coming);
        self.picture.follow(view.map(|v| party::PartyView { coming: None, ..v }).as_ref());
        let members = [0, 1].map(|k| self.picture.member(k));
        members.iter().any(Option::is_some).then(|| {
            let limit = *self.limit.get_or_insert_with(|| limit_of(b, game, side));
            nettai_render::hud::PartyTabs { members, coming, limit: limit.map(|l| l.min(u8::MAX as u32) as u8) }
        })
    }

    /// What the window shows of side `side`'s party this frame (none: it has no partners), told to the UI where it
    /// changed. `charged_move` is the name of the one its navi has on, where it has two (`Names::charged_move`); `pictures`
    /// gives a navi's ([`pictures_of`]); `keys` the two switches' controls as bound.
    pub fn show(&mut self, shell: &nettai_ui::Shell, b: &nettai_battle::Battle, game: &str, side: u8, charged_move: Option<String>, pictures: impl Fn(nettai_content_api::NaviHandle) -> [slint::Image; 2], keys: [(slint::SharedString, PadInput); 2]) {
        if let Some(hud) = self.hud(b, game, side, charged_move, pictures, keys) {
            shell.set_party(hud);
        }
    }

    /// What is shown of side `side`'s party in `b` this frame (a default, not shown: it has no partners), where it
    /// changed since the last frame (none: as it was). `pictures` gives a navi's ([`pictures_of`]); `keys` the two switches' controls
    /// (none shown where they are nobody's: a replay's).
    #[allow(clippy::too_many_arguments)]
    pub fn hud(&mut self, b: &nettai_battle::Battle, game: &str, side: u8, charged_move: Option<String>, pictures: impl Fn(nettai_content_api::NaviHandle) -> [slint::Image; 2], keys: [(slint::SharedString, PadInput); 2]) -> Option<PartyHud> {
        let view = party::view(b, side);
        self.panel.follow(view.as_ref());
        let hud = match &view {
            None if charged_move.is_none() => PartyHud::default(),
            None => {
                let [(left_key, left_pad), (right_key, right_pad)] = keys;
                PartyHud { charged_move: charged_move.unwrap_or_default().into(), left_key, right_key, left_pad, right_pad, ..Default::default() }
            }
            Some(v) => {
                let limit = *self.limit.get_or_insert_with(|| limit_of(b, game, side));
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
    a.charged_move == b.charged_move && (a.shown, a.active, a.left, a.right, a.switches, a.limit, &a.left_key, &a.right_key, &a.left_pad, &a.right_pad) == (b.shown, b.active, b.left, b.right, b.switches, b.limit, &b.left_key, &b.right_key, &b.left_pad, &b.right_pad) && members(a) == members(b)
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
        let mut state = PartyState::default();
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
