//! What a side's navi is about to be: the form it changes into or the member that comes in for it, from the moment it is
//! chosen until the change is over, which the battle itself only makes in the middle of its animation. A host shows it
//! at once. Read from the battle each frame; nothing of it reaches the simulation.

use nettai_battle::Battle;
use nettai_battle::actor::{ActorStatus, Requests};
use nettai_battle::battle::{fight, mode};
use nettai_battle::content::ButtonView;
use nettai_battle::custom::screen::SlotKind;
use nettai_content_api::{FormHandle, NaviHandle};

/// What a side's navi is about to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Coming {
    pub navi: NaviHandle,
    pub form: FormHandle,
    /// The form's alternate (EXE5's Chaos Unison).
    pub alternate: bool,
    /// The member of the side's party that comes in, where the navi is another.
    pub member: Option<u8>,
}

/// What side `side`'s navi is about to be, as far as side `viewer`'s player knows: a choice on the custom screen is its own
/// player's until the turn starts. None: it stays as it is.
pub fn coming(b: &Battle, side: u8, viewer: u8) -> Option<Coming> {
    let at = side as usize & 1;
    let into = |form: FormHandle, alternate: bool| Coming { navi: b.stats[at].navi, form, alternate, member: None };
    let party = &b.party[at];
    let member = |m: u8| {
        let stats = party.member(m).filter(|_| party.has_partners() && m != party.active)?;
        Some(Coming { navi: stats.navi, form: stats.form, alternate: false, member: Some(m) })
    };
    let asked = |r: &nettai_battle::transform::TransformRequest| match r.navi_switch {
        Some(navi) => party.member_of(navi).and_then(member),
        None => r.form.map(|form| into(form, r.alternate)),
    };
    if b.round.mode == mode::CUSTOM {
        if side & 1 != viewer & 1 {
            return None;
        }
        // (It is still there once it is sent.)
        let screen = b.custom.sides[at].screen.as_ref()?;
        // (A soul is the button's offer until OK makes it the screen's form.)
        let unites = |&&s: &&u8| match screen.slots[s as usize].kind {
            SlotKind::Button { button, .. } => b.content.defs.button(button).view == Some(ButtonView::FormOffer),
            _ => false,
        };
        let offered = || screen.selection().iter().find(unites).and_then(|_| b.offer(side)).and_then(|o| Some(into(o.form?, o.alternate)));
        let formed = || screen.form.map(|form| into(form, screen.form_alternate));
        return screen.member.and_then(member).or_else(formed).or_else(offered);
    }
    if b.round.mode != mode::FIGHTING {
        return None;
    }
    // (The turn's start: the sequencer drops a request once its change is over. EXE4 has none: its navi asks for the
    // change as the fight starts.)
    if b.fight.state == fight::SETUP {
        return asked(if b.fight.init == 0 { &b.transform_requests[at] } else { &b.transform_seq.requests[at] });
    }
    if !b.game_rules().flow.sequencer_at_turn_start && b.fight.state == fight::START_BANNER {
        return asked(&b.transform_requests[at]);
    }
    let actor = b.actors.get(b.objects.get(b.player(side)?).actor?);
    if actor.requests.contains(Requests::NAVI_SWITCH) || actor.status.contains(ActorStatus::SWITCHING_NAVI) {
        return actor.switch_member.and_then(member);
    }
    let r = &b.turn_transforms[at];
    // (EXE4's soul's chip is the hand's first, which the change uses up: till then it is still to come. The dark soul,
    // which the fight itself brings, has none.)
    let waits = !b.game_rules().flow.sequencer_at_turn_start && b.hands[at].cursor == 0 && r.form == b.transform_requests[at].form;
    let changes = waits || actor.requests.contains(Requests::FORM_CHANGE) || actor.status.contains(ActorStatus::FORM_CHANGE);
    r.form.filter(|_| changes).map(|form| into(form, r.alternate))
}
