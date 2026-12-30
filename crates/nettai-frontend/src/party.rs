//! A side's party as a host shows it beside the battle: what EXE5 DS draws on its bottom screen for the party battle
//! (docs/design/exe5ds-map.md §4.2, the party panel), read from the battle each frame. Nothing here is kept in the
//! battle, and nothing of it reaches the simulation but the switch the player asks for (`Player::ask_switch`), which
//! is input.
//!
//! **The members** ([`view`]): each with its navi and its HP: the navi on the field's its object's, live; a benched
//! member's its block's (the party's member blocks keep a member's stats while it is benched); the member on the field,
//! and the custom screen's while it is open (the member the player switched to there, which the turn's start fields).
//!
//! **The member shown on the field** ([`Panel::active`]) is the custom screen's choice from the moment it is made, as
//! the DS's panel takes it then (state 0x40), and stays so after the screen closes until the turn's start has fielded
//! it (the party's member on the field is the choice): the screen's choice is a member the battle has no field for
//! once the screen is gone (its transform record is), so the panel holds it.
//!
//! A switch in the fight is shown from the moment the navi takes it on ([`crate::coming`]), where the DS's panel waits for
//! its middle, as the plate over the battle is.
//!
//! **The panel's two buttons** ([`Panel`]): the DS's party panel has a left and a right button, each naming the member
//! a press switches to (its +5 and +6), Y the left and X the right (the panel's state 0x02083254), a touch on either
//! the same. A party starts with member 1 on the left and member 2 on the right (none where it has one partner); a
//! switch puts the member that leaves on the button that named the one that came (0x02036EEC), so which member a
//! button names follows the round's switches. The panel follows the member on the field from frame to frame: a change
//! from `a` to `b` puts `a` on the button that named `b` (whatever made the change: a switch in battle, one on the
//! custom screen, the knockout's take-back), and a new round (the switches counted from none again) starts it over.
//! A change undone (a rollback's wrong prediction shown, then taken back) is undone on the buttons too: the change is
//! its own inverse.

use nettai_battle::Battle;
use nettai_content_api::NaviHandle;
use nettai_render::hud::PartyTabs;

/// A member of a party, as the panel shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Member {
    pub navi: NaviHandle,
    pub hp: u16,
    pub max_hp: u16,
}

/// A side's party, as the panel shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartyView {
    /// The members, in order: the side's own navi first.
    pub members: Vec<Member>,
    /// The member on the field.
    pub active: u8,
    /// The member that comes in for it, from the moment the switch is asked for until it is made.
    pub coming: Option<u8>,
    /// While the custom screen is open, the member the player switched to there (none: the one on the field).
    pub screen: Option<Option<u8>>,
    /// The switches the side made this round.
    pub switches: u8,
}

/// Side `side`'s party as the battle stands, where it has partners (none: a side of one, which has no panel).
pub fn view(b: &Battle, side: u8) -> Option<PartyView> {
    let party = &b.party[side as usize & 1];
    if !party.has_partners() {
        return None;
    }
    // (The battle keeps the last screen through the fight.)
    let opened = b.round.mode == nettai_battle::battle::mode::CUSTOM;
    let screen = b.custom.sides[side as usize & 1].screen.as_ref().filter(|_| opened).map(|s| s.member);
    let live = b.player(side).map(|r| b.objects.get(r).hp);
    let members = party
        .members()
        .iter()
        .enumerate()
        .map(|(m, s)| {
            // (The navi on the field: its object's HP and the side's stats, whatever the custom screen chose; a benched
            // member: its block.)
            if m as u8 == party.active {
                let stats = &b.stats[side as usize & 1];
                Member { navi: s.navi, hp: live.unwrap_or(stats.hp), max_hp: stats.max_hp }
            } else {
                Member { navi: s.navi, hp: s.hp, max_hp: s.max_hp }
            }
        })
        .collect();
    let coming = crate::coming::coming(b, side, side).and_then(|c| c.member);
    Some(PartyView { members, active: party.active, coming, screen, switches: party.switches })
}

/// The charged move side `side`'s navi has on, by its place (0 its first, 1 its second), where it has two to switch
/// between (`NaviDef::weapons`' `second_charge_shot`): a navi without partners, whose player's switch asks for the other
/// (`Player::ask_switch`). None: it has one, or partners.
pub fn charged_move(b: &Battle, side: u8) -> Option<u8> {
    let of = side as usize & 1;
    let second = b.navi(of).weapons.second_charge_shot.filter(|_| !b.party[of].has_partners())?;
    Some((b.stats[of].weapons.charge_shot == Some(second)) as u8)
}

/// The B+Back special he has on, likewise, where he has two of them besides (`second_back_special`).
pub fn back_special(b: &Battle, side: u8) -> Option<u8> {
    charged_move(b, side)?;
    let of = side as usize & 1;
    let second = b.navi(of).weapons.second_back_special?;
    Some((b.stats[of].weapons.back_special == Some(second)) as u8)
}

/// The party panel's two buttons, left and right, as they follow a side's party.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Panel {
    /// The member each button names, left and right.
    buttons: [Option<u8>; 2],
    /// The party it followed last: its members, the member shown on the field, the switches made.
    count: u8,
    active: u8,
    switches: u8,
    /// The custom screen's choice, held from the screen's closing until the turn's start fields it.
    chosen: Option<u8>,
}

impl Panel {
    /// The buttons a party of `count` members starts with: member 1 on the left, member 2 on the right.
    fn fresh(count: u8) -> [Option<u8>; 2] {
        [(count > 1).then_some(1), (count > 2).then_some(2)]
    }

    /// Follow the party as this frame shows it (none: the side has no partners now).
    pub fn follow(&mut self, party: Option<&PartyView>) {
        let Some(p) = party else {
            *self = Panel::default();
            return;
        };
        let count = p.members.len() as u8;
        // (A new party, or a new round: the switches counted from none again. A party that has made no switch is at
        // its start, whatever was shown before: a switch shown and taken back by a rollback too.)
        if count != self.count || (p.switches == 0 && self.switches != 0) {
            *self = Panel { buttons: Panel::fresh(count), count, ..Panel::default() };
        }
        // (The member shown on the field: the screen's choice while it is open, and after until it is fielded.)
        let shown = match p.screen {
            Some(chosen) => {
                self.chosen = chosen;
                chosen.unwrap_or(p.active)
            }
            None => match p.coming.or(self.chosen) {
                Some(m) if m != p.active => m,
                _ => {
                    self.chosen = None;
                    p.active
                }
            },
        };
        if shown != self.active {
            for b in &mut self.buttons {
                if *b == Some(shown) {
                    *b = Some(self.active);
                }
            }
            self.active = shown;
        }
        self.switches = p.switches;
    }

    /// The member shown on the field.
    pub fn active(&self) -> u8 {
        self.active
    }

    /// The member button `button` (0 the left, Y; 1 the right, X) names, if any.
    pub fn member(&self, button: usize) -> Option<u8> {
        self.buttons.get(button).copied().flatten()
    }
}

/// What the rules of `b` say side `side`'s setup comes to.
pub fn overview(b: &Battle, side: u8) -> Option<nettai_match::build::Overview> {
    let block = b.setup.players[side as usize & 1].rules.clone()?;
    let side = nettai_match::Side { facts: nettai_match::facts::Facts::of_block(block) };
    nettai_match::build::Checked::of(&b.content, b.content.game(), &side).overview(&b.content, &side)
}

/// The switches side `side` of `b` may make in a round, as its rules say (none: without a limit).
pub fn limit(b: &Battle, side: u8) -> Option<u32> {
    overview(b, side)?.switches
}

/// A side's partners as the battle's own picture has them ([`PartyTabs`]), followed from tick to tick or frame to
/// frame: the panel, but for a switch in the fight, which is made there when the emotion window's navi changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tabs {
    panel: Panel,
    coming: Option<u8>,
}

impl Tabs {
    /// Follow side `side`'s party as `b` has it now.
    pub fn follow(&mut self, b: &Battle, side: u8) {
        let view = view(b, side);
        self.coming = view.as_ref().and_then(|v| v.coming);
        self.panel.follow(view.map(|v| PartyView { coming: None, ..v }).as_ref());
    }

    /// What the picture is to show, with the round's limit of switches as `limit` says it, asked only where there are
    /// partners (none: there are none).
    pub fn shown(&self, limit: impl FnOnce() -> Option<u32>) -> Option<PartyTabs> {
        let members = [0, 1].map(|k| self.panel.member(k));
        let limit = members.iter().any(Option::is_some).then(limit)?;
        Some(PartyTabs { members, coming: self.coming, limit: limit.map(|l| l.min(u8::MAX as u32) as u8) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn party(count: usize, active: u8, switches: u8) -> PartyView {
        let member = Member { navi: NaviHandle(0), hp: 1, max_hp: 1 };
        PartyView { members: vec![member; count], active, coming: None, screen: None, switches }
    }

    /// The DS's panel: member 1 on the left (Y) and 2 on the right (X); a switch puts the member leaving on the
    /// button that named the one coming; the take-back to member 0 the same; a new round starts it over; one partner
    /// has the left button alone.
    #[test]
    fn the_panel_follows_the_switches() {
        let mut panel = Panel::default();
        let at = |p: &Panel| [p.member(0), p.member(1)];
        panel.follow(Some(&party(3, 0, 0)));
        assert_eq!(at(&panel), [Some(1), Some(2)]);
        // Y to 1: the left button names MegaMan.
        panel.follow(Some(&party(3, 1, 1)));
        assert_eq!(at(&panel), [Some(0), Some(2)]);
        // X to 2: the right button names 1.
        panel.follow(Some(&party(3, 2, 2)));
        assert_eq!(at(&panel), [Some(0), Some(1)]);
        // 2 deleted, MegaMan taken back: the left button names 2.
        panel.follow(Some(&party(3, 0, 2)));
        assert_eq!(at(&panel), [Some(2), Some(1)]);
        // A change shown and taken back (a rollback) leaves it as it was.
        panel.follow(Some(&party(3, 1, 3)));
        panel.follow(Some(&party(3, 0, 2)));
        assert_eq!(at(&panel), [Some(2), Some(1)]);
        // The next round.
        panel.follow(Some(&party(3, 0, 0)));
        assert_eq!(at(&panel), [Some(1), Some(2)]);
        // On the custom screen: Y to 1, shown at once; the screen closes and the turn's start fields 1 later.
        let mut screen = Panel::default();
        screen.follow(Some(&party(3, 0, 0)));
        let on_screen = |chosen: Option<u8>, switches: u8| PartyView { screen: Some(chosen), ..party(3, 0, switches) };
        screen.follow(Some(&on_screen(Some(1), 1)));
        assert_eq!((screen.active(), at(&screen)), (1, [Some(0), Some(2)]));
        screen.follow(Some(&party(3, 0, 1)));
        assert_eq!((screen.active(), at(&screen)), (1, [Some(0), Some(2)]));
        screen.follow(Some(&party(3, 1, 1)));
        screen.follow(Some(&party(3, 1, 1)));
        assert_eq!((screen.active(), at(&screen)), (1, [Some(0), Some(2)]));
        // A switch back on the screen: none chosen, the member on the field shown.
        screen.follow(Some(&PartyView { screen: Some(Some(2)), ..party(3, 1, 2) }));
        screen.follow(Some(&PartyView { screen: Some(None), ..party(3, 1, 3) }));
        screen.follow(Some(&party(3, 1, 3)));
        assert_eq!((screen.active(), at(&screen)), (1, [Some(0), Some(2)]));
        // One partner.
        let mut one = Panel::default();
        one.follow(Some(&party(2, 0, 0)));
        assert_eq!(at(&one), [Some(1), None]);
        one.follow(Some(&party(2, 1, 1)));
        assert_eq!(at(&one), [Some(0), None]);
        one.follow(None);
        assert_eq!(at(&one), [None, None]);
    }
}
