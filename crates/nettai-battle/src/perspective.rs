//! What each player is shown when two netplay peers present one
//! simulation.
//!
//! Both peers simulate from one perspective, `RoundSetup::local_side`
//! (shared setup), and each presents the result for its own player, the
//! *viewer*. Where the original keeps per-console state, the engine either
//! keeps it for both sides or derives it per viewer here:
//!
//! - sound: `Battle::sound_cues_for` (the engine records what each side
//!   hears: its charge sounds, its hit sound, its pinch music, its
//!   victory or defeat music);
//! - banners: [`Battle::banner_for`] (the telops say whose chip
//!   it is, the result banner shows the viewer's navi winning or losing)
//!   and [`Battle::telops_for`] (a hidden chip's telop names it only to its
//!   user, if to anyone; where telops run apart from the banners each
//!   console lays its own player's on the banner block) and
//!   [`Battle::used_chip_for`] (the other player's chip, named for a
//!   second); a screen of both consoles (a replay watched from both sides)
//!   names each telop as its user's console does
//!   ([`Battle::telops_for_both`]) and shows each player's own result banner
//!   ([`Battle::result_banner_for`]);
//! - the result: [`Battle::round_end_for`];
//! - what each player sees of the objects: [`Battle::visible_to`] (a blind
//!   player doesn't see the other side's objects, the Beast Out lock-on
//!   marker and the A-button charge glow show only to their owner). Where
//!   the original decides an object's `VISIBLE` flag by its console's
//!   rule, the engine decides it for both viewers ([`Battle::hide_from_blind`],
//!   [`Battle::hide_from_other_side`]) and keeps the local side's in the
//!   flag, which the recordings check;
//! - the custom screen's banner (a Program Advance's):
//!   [`Battle::banner_block_for`], each viewer's own screen's;
//! - how each console draws a sprite ([`Battle::look_for`]): the counter
//!   blink only the player in Full Synchro sees, a mark turned to each
//!   console's own side, a palette by whose panel it is as each console
//!   sees it, the parts a console hides; and the round intro's, where each
//!   console's own navi shows at once and the other side's fades in (the
//!   simulation runs the local side's console's; the other console's view
//!   is drawn from it, `kinds::player::entry`).

use crate::battle::{Battle, BattleResult, RoundEnd, fight, mode, top};
use crate::object::{ObjectFlags, ObjectRef, Sight};
use crate::content::{BannerId, BannerRole, Telops};
use crate::setup::SetScore;
use crate::dimming::telop_banner;
use crate::hud::{Banner, Telop, TelopHidden};
use nettai_content_api::ChipHandle;

/// What the flow tells a player between its fights: what its banners and the
/// damage judge say, for a host that says it its own way
/// ([`Battle::announcement_for`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Announcement {
    /// A later round of a set starts: its number.
    Round(u8),
    /// A turn starts, and the last.
    Turn(u8),
    FinalTurn,
    /// The last turn's time is up: the judge comes.
    TimeUp,
    /// The damage judge: the damage the viewer's side took and the other's.
    /// While it `rolls` they are any numbers; once it has `ruled` the numbers
    /// have been read, and the result is next.
    Judge { taken: [u16; 2], rolls: bool, ruled: bool },
    Result(ResultWords),
    Draw,
}

impl Announcement {
    /// It is of the fight's end: from its time running out to its result.
    pub fn ends_battle(self) -> bool {
        matches!(self, Announcement::TimeUp | Announcement::Judge { .. } | Announcement::Result(_) | Announcement::Draw)
    }
}

/// What a round's result says to a player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultWords {
    /// The viewer won: by their navi's name, or on the judge's ruling, or by
    /// the other navi's deletion.
    NaviWins,
    YouWin,
    EnemyDeleted,
    /// The viewer lost: their navi deleted, or on the judge's ruling.
    NaviDeleted,
    YouLose,
}

impl ResultWords {
    pub fn won(self) -> bool {
        matches!(self, ResultWords::NaviWins | ResultWords::YouWin | ResultWords::EnemyDeleted)
    }
}

/// A telop as one player's console shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShownTelop {
    /// It is the other player's chip (the banner on the right).
    pub remote: bool,
    pub name: TelopName,
    /// The damage after the name (0: none).
    pub damage: u16,
    /// "+N" after the damage (0: none).
    pub bonus: u16,
    /// "x2" after the numbers.
    pub doubled: bool,
}

/// The name a telop shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TelopName {
    Chip(ChipHandle),
    /// "????": a hidden chip (the game shows chip 0x171's name).
    Hidden,
    /// The engine wasn't told which chip the telop names.
    Unknown,
}

/// `t` as `viewer`'s console shows it: whose chip it is, and "????" for a
/// chip hidden from that player.
fn shown(t: Telop, viewer: u8) -> ShownTelop {
    let remote = t.side != viewer;
    let hidden = match t.hidden {
        TelopHidden::No => false,
        TelopHidden::FromOpponent => remote,
        TelopHidden::FromBoth => true,
    };
    if hidden {
        return ShownTelop { remote, name: TelopName::Hidden, damage: 0, bonus: 0, doubled: false };
    }
    let name = t.chip.map_or(TelopName::Unknown, TelopName::Chip);
    ShownTelop { remote, name, damage: t.damage, bonus: t.bonus, doubled: t.doubled }
}

impl BattleResult {
    /// The same result for the other side.
    pub fn for_other_side(self) -> BattleResult {
        match self {
            BattleResult::Won => BattleResult::Lost,
            BattleResult::Lost => BattleResult::Won,
            // The rest end the battle for both alike.
            r => r,
        }
    }
}

impl SetScore {
    /// The same score for the other side.
    pub fn for_other_side(self) -> SetScore {
        SetScore { wins: self.losses, losses: self.wins, ..self }
    }
}

impl Battle {
    /// `sub_800EB6C` on `viewer`'s console: its player sees `alliance`'s
    /// objects unless they are the other side's and its navi
    /// (`sub_80103BC`) is blind or not in yet. A navi whose init hasn't run
    /// has no collision data. That happens on a round's first tick, when
    /// the other side's navi inits first and its FirstBarrier's visual asks.
    /// The original reads the status through the null pointer, from the
    /// BIOS's open bus. EXE6's and EXE4's consoles, and EXE5's on a stage
    /// with objects, read a word with the blind bit; EXE5's on a stage
    /// without, one without it. The screen is black on that tick, and
    /// EXE5's trace comparison skips the visual's VISIBLE bit there. nettai
    /// takes the first in every game: not in yet, the other side unseen.
    pub fn sees(&self, viewer: u8, alliance: u8) -> bool {
        use crate::collision::StatusFlags;
        if alliance & 1 == viewer & 1 {
            return true;
        }
        let Some(navi) = self.player(viewer & 1) else { return true };
        let Some(c) = self.objects.get(navi).collision else { return false };
        !self.collision.get(c).f1.contains(StatusFlags::BLIND)
    }

    /// Whether `viewer`'s player sees object `r`: its `VISIBLE` flag, or
    /// what a rule decided for that viewer ([`Object::sight`]).
    ///
    /// [`Object::sight`]: crate::object::Object::sight
    pub fn visible_to(&self, r: ObjectRef, viewer: u8) -> bool {
        let o = self.objects.get(r);
        match o.sight {
            Sight::Shared => o.flags.contains(ObjectFlags::VISIBLE),
            Sight::ByViewer(shown) => shown[viewer as usize & 1],
        }
    }

    /// How `viewer`'s console draws `r`'s sprite: its look, or where the
    /// other side's console draws it otherwise, that console's
    /// ([`Look::other`]).
    ///
    /// [`Look::other`]: crate::object::sprite::Look::other
    pub fn look_for(&self, r: ObjectRef, viewer: u8) -> crate::object::sprite::Look {
        let look = &self.objects.sprite(r).look;
        if viewer & 1 == self.round.local_side & 1 { *look } else { look.for_other() }
    }

    /// `r`'s header flags as `viewer`'s console has them: its `VISIBLE`
    /// flag the viewer's (the others are the same for every viewer).
    pub fn flags_for(&self, r: ObjectRef, viewer: u8) -> ObjectFlags {
        let mut flags = self.objects.get(r).flags;
        flags.set(ObjectFlags::VISIBLE, self.visible_to(r, viewer));
        flags
    }

    /// `r` shown to the viewers `shown` says (by side). Its `VISIBLE` flag
    /// is the local side's.
    pub fn set_visible_by_viewer(&mut self, r: ObjectRef, shown: [bool; 2]) {
        let local = self.round.local_side as usize & 1;
        let o = self.objects.get_mut(r);
        o.set_visible(shown[local]);
        if shown[0] != shown[1] {
            o.sight = Sight::ByViewer(shown);
        }
    }

    /// `r` hidden from the viewers `hidden` names (by side), on top of what
    /// each sees of it now: where a console of the original clears
    /// `VISIBLE` by a rule of its own.
    pub fn hide_from(&mut self, r: ObjectRef, hidden: [bool; 2]) {
        let shown = [0u8, 1].map(|v| self.visible_to(r, v) && !hidden[v as usize]);
        self.set_visible_by_viewer(r, shown);
    }

    /// `r` hidden from a viewer blind to its side ([`Battle::sees`] on
    /// each console).
    pub fn hide_from_blind(&mut self, r: ObjectRef) {
        let alliance = self.objects.get(r).alliance;
        let hidden = [0u8, 1].map(|v| !self.sees(v, alliance));
        self.hide_from(r, hidden);
    }

    /// `r` shown on its own side's console only (`!is_remote` in the
    /// original: a Beast Out lock-on marker, an A-button charge glow).
    pub fn hide_from_other_side(&mut self, r: ObjectRef) {
        let alliance = self.objects.get(r).alliance & 1;
        self.hide_from(r, [0u8, 1].map(|v| v != alliance));
    }

    /// `to` seen by whoever sees `from`: an overlay or attachment that takes
    /// its owner's visibility.
    pub fn copy_visibility(&mut self, from: ObjectRef, to: ObjectRef) {
        let shown = [0u8, 1].map(|v| self.visible_to(from, v));
        self.set_visible_by_viewer(to, shown);
    }

    /// The other viewer's own custom screen's banner block while the custom
    /// screen is up (where its Program Advance's banner runs): the
    /// simulation's banner is the local side's screen's then, which only
    /// the local console shows.
    fn screen_banner(&self, viewer: u8) -> Option<&Banner> {
        let s = self.custom.sides[viewer as usize & 1].screen.as_ref()?;
        (viewer & 1 != self.round.local_side & 1 && self.round.mode == crate::battle::mode::CUSTOM).then_some(&s.hud)
    }

    /// The banner block as `viewer`'s console runs it (its step and timer:
    /// how far its banner has slid).
    pub fn banner_block_for(&self, viewer: u8) -> &Banner {
        self.screen_banner(viewer).unwrap_or(&self.banner)
    }

    /// The banner on screen as `viewer`'s console shows it.
    pub fn banner_for(&self, viewer: u8) -> Option<BannerId> {
        if let Some(block) = self.screen_banner(viewer) {
            return block.id.filter(|_| block.active);
        }
        let id = self.banner.id.filter(|_| self.banner.active)?;
        let local = self.round.local_side;
        if viewer == local {
            return Some(id);
        }
        let (telop, remote_telop) = (telop_banner(self, false), telop_banner(self, true));
        if let (Some(telop), Some(remote_telop)) = (telop, remote_telop) {
            if id == telop {
                return Some(remote_telop);
            }
            if id == remote_telop {
                return Some(telop);
            }
        }
        // (A result's banner is each console's own: its win's or its
        // loss's, as its own routine picks it.)
        if matches!(self.fight.state, fight::WIN | fight::LOSE) && id == self.result_banner(local, self.round.winner == local) {
            return Some(self.result_banner(viewer, self.round.winner == viewer));
        }
        Some(id)
    }

    /// The telop on `viewer`'s console's banner block: either player's
    /// where a telop is a banner; the viewer's own where telops run apart
    /// (the rules' `effects.telops`; the other player's is the second of
    /// [`Battle::telops_for`]).
    pub fn telop_for(&self, viewer: u8) -> Option<ShownTelop> {
        self.telops_for(viewer)[0].map(|(t, _)| t)
    }

    /// The telops on screen as `viewer`'s console shows them, each with the
    /// block it runs on (its step and timer: how far it has slid): the one
    /// on the banner block, and the one on the other player's block (none
    /// where a telop is a banner). Where telops run apart each console lays
    /// its own player's on the banner block: the other viewer's are the
    /// simulation's two the other way round (beside the simulation's
    /// banner, which that console might not have started).
    pub fn telops_for(&self, viewer: u8) -> [Option<(ShownTelop, Banner)>; 2] {
        self.telops_named(viewer, |_| viewer)
    }

    /// The telops on a screen of both consoles (a replay watched from both
    /// sides at once), each on its own player's side: laid as `left`'s
    /// console lays them ([`Battle::telops_for`]), each named as its user's
    /// console names it. A chip hidden from the other player alone is
    /// named; one hidden from both stays "????", as both consoles show it.
    pub fn telops_for_both(&self, left: u8) -> [Option<(ShownTelop, Banner)>; 2] {
        self.telops_named(left, |t| t.side)
    }

    /// The telops as `viewer`'s console lays them, each named as the
    /// console `namer` says names it.
    fn telops_named(&self, viewer: u8, namer: impl Fn(&Telop) -> u8) -> [Option<(ShownTelop, Banner)>; 2] {
        let on = |block: &Banner| {
            block.telop.filter(|_| block.active).map(|t| (ShownTelop { remote: t.side != viewer, ..shown(t, namer(&t)) }, *block))
        };
        let (banner, other) = (on(&self.banner), on(&self.remote_telop));
        match self.game_rules().effects.telops {
            Telops::Apart if viewer != self.round.local_side => [other, banner],
            _ => [banner, other],
        }
    }

    /// The round's result's banner on `viewer`'s console while it shows
    /// (its win's or its loss's, [`Battle::banner_for`]); none while
    /// another banner shows, or none.
    pub fn result_banner_for(&self, viewer: u8) -> Option<BannerId> {
        let id = self.banner_for(viewer)?;
        let decided = matches!(self.fight.state, fight::WIN | fight::LOSE);
        (decided && id == self.result_banner(viewer, self.round.winner == viewer)).then_some(id)
    }

    /// What the banner on `viewer`'s console announces, from its first tick
    /// to its last; none where there is none, or it is no announcement (a
    /// telop's, a Program Advance's). The judge's is its own state's.
    pub fn banner_announces(&self, viewer: u8) -> Option<Announcement> {
        let id = self.banner_for(viewer)?;
        let is = |role| self.roles().try_banner(role) == Some(id);
        if self.result_banner_for(viewer).is_some() {
            let navi = self.content.navi(self.stats[viewer as usize & 1].navi);
            return Some(Announcement::Result(match self.round.winner == viewer {
                true if id == navi.win_banner => ResultWords::NaviWins,
                true if is(BannerRole::WinJudged) => ResultWords::YouWin,
                true => ResultWords::EnemyDeleted,
                false if id == navi.lose_banner => ResultWords::NaviDeleted,
                false => ResultWords::YouLose,
            }));
        }
        [
            (BannerRole::RoundStart, Announcement::Round(self.round.round)),
            (BannerRole::TurnStart, Announcement::Turn(self.round.turn)),
            (BannerRole::FinalTurn, Announcement::FinalTurn),
            (BannerRole::Draw, Announcement::Draw),
            (BannerRole::Judge, self.judge_for(viewer)),
        ]
        .into_iter()
        .find_map(|(role, says)| is(role).then_some(says))
    }

    /// What `viewer` is told now: the banner's, until it slides out, or while
    /// the time is up and the judge runs, theirs, up to the result's banner.
    pub fn announcement_for(&self, viewer: u8) -> Option<Announcement> {
        let f = &self.fight;
        if self.round.mode == mode::FIGHTING {
            if f.state == fight::JUDGE {
                let starts = f.sub == 0 || f.init == 0 || (f.judge.state <= 4 && f.judge.step == 0);
                return Some(if starts { Announcement::TimeUp } else { self.judge_for(viewer) });
            }
            // (The tick between the judge and the result it rules.)
            if matches!(f.state, fight::WIN | fight::LOSE | fight::DRAW) && f.init == 0 && self.banner.id == self.roles().try_banner(BannerRole::Judge) {
                return Some(self.judge_for(viewer));
            }
        }
        self.banner_announces(viewer).filter(|_| self.banner_block_for(viewer).step < 8)
    }

    /// The set's result for `viewer`, once its last banner has said it and slides out: the battle has only its end left
    /// to play. The banner is up longer than a netplay peer runs ahead of the other's inputs, so none of it is a
    /// prediction by then.
    pub fn result_told(&self, viewer: u8) -> Option<BattleResult> {
        let f = &self.fight;
        let said = match self.round.mode {
            mode::FIGHTING => {
                let ends = matches!(f.state, fight::WIN | fight::LOSE | fight::DRAW) && f.init != 0;
                // (A drawn round that decides the set has the set's result after it.)
                let more = f.state == fight::DRAW && self.set_result().is_some_and(|r| r != BattleResult::Drawn);
                ends && !more && self.banner_announces(viewer).is_some() && self.banner_block_for(viewer).step >= 8
            }
            m => m == mode::FADE_OUT,
        };
        let result = self.set_result().filter(|_| said)?;
        Some(if viewer & 1 == self.round.local_side & 1 { result } else { result.for_other_side() })
    }

    /// The round is decided, or its time is up: nothing more is played in it.
    /// It stays so once it has ended, when its mode is the first again.
    pub fn is_decided(&self) -> bool {
        self.round.top == top::END || match self.round.mode {
            mode::FIGHTING => matches!(self.fight.state, fight::WIN | fight::LOSE | fight::DRAW | fight::JUDGE),
            m => m == mode::FADE_OUT,
        }
    }

    fn judge_for(&self, viewer: u8) -> Announcement {
        let j = &self.fight.judge;
        let ruled = j.state == 8 || j.step == 8;
        let rolls = !ruled && (j.sub != 8 || !j.sub_init);
        // (`Judge::damage` has side 1's first.)
        let of = |side: u8| if rolls { j.rolled[side as usize & 1] } else { j.damage[1 - (side as usize & 1)] };
        Announcement::Judge { taken: [of(viewer), of(viewer ^ 1)], rolls, ruled }
    }

    /// Whether the chip `side`'s telop names is one that can be cut in on, for as long as the telop is up (whether there
    /// is time to now is [`Battle::cut_in_left`]).
    pub fn telop_takes_cut_in(&self, side: u8) -> bool {
        use crate::dimming::DimmingState;
        let of = &self.dimming[side as usize & 1];
        // (One named while a chip's effect runs is past it.)
        self.setup.settings.effects.contains(crate::setup::BattleEffects::LINK) && !of.no_cut_in && matches!(of.state, DimmingState::ShowingName | DimmingState::Waiting)
    }

    /// The side whose cut-in is taken and whose telop is still to come: it waits for the other's to end.
    pub fn cutting_in(&self) -> Option<u8> {
        use crate::dimming::DimmingState;
        let side = self.dimming[0].owner & 1;
        let (own, other) = (&self.dimming[side as usize], &self.dimming[side as usize ^ 1]);
        // (Its controller's telop starts as its phase does.)
        let to_come = match own.state {
            DimmingState::Registered => true,
            DimmingState::ShowingName => own.controller.is_some_and(|c| self.objects.get(c).phase_init == 0),
            _ => false,
        };
        (self.is_dimmed() && to_come && matches!(other.state, DimmingState::ShowingName | DimmingState::Waiting)).then_some(side)
    }

    /// The chip that was cut in on and is still to attack once the cut-in has, as its telop named it on `viewer`'s console;
    /// none while either's telop is still to end.
    pub fn attacks_after(&self, viewer: u8) -> Option<ShownTelop> {
        use crate::dimming::DimmingState::{Ending, Running, Waiting};
        let side = [0usize, 1].into_iter().find(|&side| self.is_dimmed() && self.dimming[side].state == Waiting && matches!(self.dimming[side ^ 1].state, Running | Ending))?;
        let controller = self.dimming[side].controller?;
        let hidden = self.objects.get(controller).telop_chip.map(|c| c.hidden).unwrap_or_default();
        Some(shown(crate::dimming::telop_of(self, controller, hidden), viewer))
    }

    /// `side`'s player is setting a trap or the like, in the place of any set before: from when it is set until its
    /// dimming ends.
    pub fn sets_trap(&self, side: u8) -> bool {
        let of = &self.dimming[side as usize & 1];
        of.state == crate::dimming::DimmingState::Running && of.controller.is_some() && of.controller == self.trap_set[side as usize & 1].by
    }

    /// The ticks `side`'s player still has to cut in on the other side's chip,
    /// of all its telop gave; none while a cut-in isn't taken (its chip can't
    /// be cut in on, or its telop isn't up). Whether the player's next chip
    /// is one that cuts in isn't asked.
    pub fn cut_in_left(&self, side: u8) -> Option<(u16, u16)> {
        let navi = self.player(side)?;
        if !self.is_dimmed() || !self.setup.settings.effects.contains(crate::setup::BattleEffects::LINK) || !crate::kinds::player::status::can_cut_in(self, navi) {
            return None;
        }
        [&self.banner, &self.remote_telop].into_iter().find(|block| block.active && block.telop.is_some_and(|t| t.side & 1 != side & 1))?.left()
    }

    /// `side`'s next chip would cut in now: there is time to
    /// ([`Battle::cut_in_left`]), it dims the battle, and the side's rules
    /// don't bar it. (They are asked on a copy of the battle: ask once as the
    /// time starts, not every tick.)
    pub fn next_chip_cuts_in(&self, side: u8) -> bool {
        let Some(navi) = self.player(side) else { return false };
        let chip = self.hands[side as usize & 1].next_chip();
        self.cut_in_left(side).is_some()
            && chip.is_some_and(|c| self.content.chip(c).flags.contains(crate::content::ChipFlags::DIMMING))
            && !self.clone().rules_cut_in_barred(side, navi, chip)
    }

    /// A press for `side`'s next chip uses it, at once or as the navi's step ends: its chips are enabled, no attack is asked
    /// for already, its player has the navi, which stands or steps (what is asked for in an attack goes as that ends, and in a
    /// flinch or the like), and the battle isn't dimmed (where only a cut-in is taken: [`Battle::next_chip_cuts_in`]).
    pub fn takes_chip(&self, side: u8) -> bool {
        use crate::actor::Requests;
        use crate::kinds::player::NaviAction;
        let Some(navi) = self.player(side) else { return false };
        let Some(actor) = self.player_actor(side).map(|a| self.actors.get(a)) else { return false };
        let form = self.content.form(self.stats[side as usize & 1].form);
        // (A step is an attack's slot 4, whose end keeps what is asked for.)
        let free = match actor.navi_action {
            NaviAction::Idle => true,
            NaviAction::Engine(_) | NaviAction::Content(_) => actor.attack.kind == 4,
            _ => false,
        };
        free && !self.paused
            && !self.is_dimmed()
            && self.hands[side as usize & 1].next_chip().is_some()
            && crate::kinds::player::chips_enabled(self, navi)
            && !actor.requests.intersects(Requests::ATTACKS)
            && !form.traits.contains(crate::content::FormTraits::CONTROLLED)
    }

    /// What `viewer`'s console shows of its navi's chips.
    pub fn chip_hud_for(&self, viewer: u8) -> crate::hud::ChipHud {
        self.chip_hud[viewer as usize & 1]
    }

    /// The chip the other player just used, while `viewer`'s console names
    /// it.
    pub fn used_chip_for(&self, viewer: u8) -> Option<crate::hud::UsedChip> {
        self.used_chips[(viewer ^ 1) as usize & 1]
    }

    /// How the round ended, for `viewer` (the result and the score are
    /// the local side's in `round_end`).
    pub fn round_end_for(&self, viewer: u8) -> Option<RoundEnd> {
        let end = self.round_end()?.clone();
        if viewer == self.round.local_side {
            return Some(end);
        }
        Some(match end {
            RoundEnd::Over(r) => RoundEnd::Over(r.for_other_side()),
            RoundEnd::NextRound { settings, score } => RoundEnd::NextRound { settings, score: score.for_other_side() },
            RoundEnd::Error(message) => RoundEnd::Error(message),
        })
    }

    /// The set's round wins so far, for `viewer`: theirs, then the other
    /// side's (the round's count is the local side's; a round's own is in it
    /// once the round is decided).
    pub fn wins_for(&self, viewer: u8) -> (u8, u8) {
        let r = &self.round;
        if viewer & 1 == r.local_side & 1 { (r.wins, r.losses) } else { (r.losses, r.wins) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::content::testing;

    fn battle() -> Battle {
        Battle::new(testing::round_setup(testing::LINK_BATTLE, testing::stats(100)), testing::content())
    }

    #[test]
    fn each_viewer_sees_its_own_name_and_result_banners() {
        let mut b = battle();
        let (telop, remote_telop) = (telop_banner(&b, false).unwrap(), telop_banner(&b, true).unwrap());
        b.start_banner(telop);
        assert_eq!((b.banner_for(0), b.banner_for(1)), (Some(telop), Some(remote_telop)));
        b.banner = Default::default();
        b.fight.state = fight::WIN;
        b.round.winner = 0;
        let navi = b.content.navi(b.content.navi_by_key(testing::MEGAMAN)).clone();
        b.start_banner(navi.win_banner);
        assert_eq!((b.banner_for(0), b.banner_for(1)), (Some(navi.win_banner), Some(navi.lose_banner)));
    }

    /// The set's result is told once its banner slides out, to each side its own, and well past what a netplay peer
    /// predicts; a round that leaves the set open tells none.
    #[test]
    fn the_result_is_told_as_its_banner_slides_out() {
        const PREDICTED: u32 = 30;
        for (set, later, told) in [(false, 0, true), (true, 0, true), (true, 2, false)] {
            let mut b = battle();
            let stage = crate::setup::Stage { stage: b.content.stage_by_key(testing::ROCK_BATTLE), background: crate::content::BackgroundId(3) };
            b.setup.later_stages = vec![stage; later];
            (b.round.mode, b.round.init) = (mode::FIGHTING, 4);
            b.setup.settings.effects.set(crate::setup::BattleEffects::SET, set);
            (b.round.round, b.round.wins, b.round.losses) = (set as u8, 1, 0);
            b.fight.state = fight::WIN;
            let mut ticks = 0;
            while b.round.mode == mode::FIGHTING && b.result_told(0).is_none() {
                b.tick(&[crate::input::PlayerTick::default(); 2], Default::default());
                ticks += 1;
                assert!(ticks < 600);
            }
            assert_eq!(b.round.mode == mode::FIGHTING, told);
            let results = told.then_some((BattleResult::Won, BattleResult::Lost)).unzip();
            assert_eq!((b.result_told(0), b.result_told(1)), results);
            assert!(ticks > PREDICTED && b.announcement_for(0).is_none(), "{ticks}");
        }
    }

    /// A Program Advance's banner runs on its player's own custom screen:
    /// the other console shows none of it, whichever side the simulation's
    /// local side is.
    #[test]
    fn a_program_advances_banner_shows_only_to_its_player() {
        use crate::battle::mode;
        use crate::content::BannerRole;
        let mut b = battle();
        let no_buttons = [crate::input::PlayerTick::default(); 2];
        for _ in 0..600 {
            if b.round.mode == mode::CUSTOM && b.round.init != 0 {
                break;
            }
            b.tick(&no_buttons, Default::default());
        }
        assert!(b.round.mode == mode::CUSTOM && b.custom.sides.iter().all(|s| s.screen.is_some()), "the custom screens open");
        let pa = b.roles().banner(BannerRole::ProgramAdvance);
        let steps = b.content.rules().effects.banner;
        for side in [0u8, 1] {
            let mut b = b.clone();
            assert!(b.custom.sides[side as usize].screen.as_mut().unwrap().hud.start(pa, true, steps));
            b.tick(&no_buttons, Default::default());
            assert_eq!(b.round.mode, mode::CUSTOM);
            assert_eq!((b.banner_for(side), b.banner_for(side ^ 1)), (Some(pa), None), "side {side}'s Program Advance");
            assert_eq!(b.banner_block_for(side).id, Some(pa));
        }
    }

    /// A navi that can be countered blinks blue on the other player's
    /// console alone, while that player is in Full Synchro, whichever side
    /// the simulation's local side is.
    #[test]
    fn the_counter_blink_shows_only_to_the_player_in_full_synchro() {
        use crate::battle::{TickEvents, mode};
        use crate::input::PlayerTick;
        use crate::kinds::player::{EmotionRole, hold_emotion};
        let mut b = Battle::new(crate::scenario::setup(), crate::scenario::content());
        let mut last = [None; 2];
        for _ in 0..2000 {
            if b.round.mode == mode::FIGHTING && b.fight.state == fight::FIGHTING {
                break;
            }
            let input = [0, 1].map(|side| {
                last[side] = crate::scenario::custom_choice(&b, side, last[side]);
                PlayerTick::buttons(crate::input::Keys::empty()).with_choice(last[side])
            });
            b.tick(&input, TickEvents::default());
        }
        assert_eq!(b.fight.state, fight::FIGHTING, "the fight starts");
        let emotions = &b.game_rules().emotion;
        let synchro = emotions.holdable().into_iter().map(|(e, _)| e).find(|&e| emotions.role(e) == Some(EmotionRole::FullSynchro));
        let synchro = synchro.expect("the game has Full Synchro");
        for (watcher, blinker) in [(0u8, 1u8), (1, 0)] {
            let mut b = b.clone();
            let r = b.player(blinker).expect("the navi is in");
            let mut shown = Vec::new();
            for _ in 0..4 {
                assert!(hold_emotion(&mut b, watcher, synchro));
                let c = b.objects.get(r).collision.expect("the navi has its collision");
                b.collision.get_mut(c).counter_timer = 30;
                b.tick(&[PlayerTick::default(); 2], TickEvents::default());
                shown.push([0u8, 1].map(|v| b.look_for(r, v).color_shader));
            }
            assert!(shown.iter().any(|s| s[watcher as usize] == 0x7C00), "side {watcher} sees side {blinker}'s navi blink: {shown:x?}");
            assert!(shown.iter().all(|s| s[blinker as usize] != 0x7C00), "side {blinker} never sees its own navi blink: {shown:x?}");
        }
    }

    /// The round intro as each console draws it: its own navi shows at
    /// once and the other side's fades in, so the other side's console sees
    /// the local side's view with the navis the other way round.
    #[test]
    fn each_console_shows_its_own_navi_at_once_and_fades_the_other_in() {
        // (Either side the simulation's: the navis update in either order.)
        for local in [0usize, 1] {
            let mut setup = testing::round_setup(testing::LINK_BATTLE, testing::stats(100));
            setup.local_side = local as u8;
            let mut b = Battle::new(setup, testing::content());
            let no_buttons = [crate::input::PlayerTick::default(); 2];
            // By viewer, by navi: each tick's visibility, alpha and mosaic.
            let mut seen: [[Vec<(bool, Option<u8>, Option<u8>)>; 2]; 2] = Default::default();
            for _ in 0..200 {
                b.tick(&no_buttons, Default::default());
                let (Some(n0), Some(n1)) = (b.player(0), b.player(1)) else { continue };
                for v in 0..2u8 {
                    for (k, n) in [n0, n1].into_iter().enumerate() {
                        let look = b.look_for(n, v);
                        seen[v as usize][k].push((b.visible_to(n, v), look.alpha, look.mosaic));
                    }
                }
            }
            let other = local ^ 1;
            let fades = seen[local][other].iter().any(|&(_, alpha, _)| alpha.is_some_and(|a| a > 0 && a < 16));
            assert!(fades, "local side {local}: the other side's navi fades in");
            assert!(seen[local][local].iter().all(|&(_, alpha, _)| alpha.is_none()), "local side {local}: its own shows at once");
            assert_eq!(seen[other][local], seen[local][other], "local side {local}: the other console fades the local navi in alike");
            assert_eq!(seen[other][other], seen[local][local], "local side {local}: and shows its own at once");
        }
    }

    /// A mark each console turns to its own side faces each console's way,
    /// and a field set on one console is that console's.
    #[test]
    fn a_look_set_on_one_console_is_that_consoles() {
        use crate::content::EffectRole;
        use nettai_content_api::{CoreApi, SpriteField, Value};
        let mut b = battle();
        let look = b.roles().effect(EffectRole::TrapMark);
        let e = crate::kinds::effect::spawn_by_console(&mut b, Default::default(), look, [0, 1], 0, 0).expect("a slot");
        b.run_objects();
        assert_eq!([0u8, 1].map(|v| b.look_for(e, v).hflip), [false, true]);
        b.sprite_set_for(e, SpriteField::Palette, 0, Value::Int(2)).unwrap();
        b.sprite_set_for(e, SpriteField::Palette, 1, Value::Int(3)).unwrap();
        assert_eq!([0u8, 1].map(|v| b.look_for(e, v).palette), [2, 3]);
        assert_eq!([0u8, 1].map(|v| b.sprite_get_for(e, SpriteField::Palette, v)), [Value::Int(2), Value::Int(3)]);
        // Setting the local side's keeps the other's, and the other's back to
        // the local side's makes them alike again.
        b.sprite_set_for(e, SpriteField::Palette, 0, Value::Int(4)).unwrap();
        assert_eq!([0u8, 1].map(|v| b.look_for(e, v).palette), [4, 3]);
        b.sprite_set_for(e, SpriteField::Palette, 1, Value::Int(4)).unwrap();
        assert_eq!(b.objects.sprite(e).look.other.palette, None);
        // Set without a side, it is every console's.
        b.sprite_set_for(e, SpriteField::Palette, 1, Value::Int(3)).unwrap();
        b.sprite_set(e, SpriteField::Palette, Value::Int(5)).unwrap();
        assert_eq!([0u8, 1].map(|v| b.look_for(e, v).palette), [5, 5]);
        assert!(b.sprite_set_for(e, SpriteField::VFlip, 1, Value::Bool(true)).is_err());
    }

    /// An object shown on one console is that console's: setting one keeps
    /// what the other shows, its `VISIBLE` flag is the local side's, and
    /// set without a side it is every console's again.
    #[test]
    fn visibility_set_on_one_console_is_that_consoles() {
        use crate::content::EffectRole;
        use nettai_content_api::{CoreApi, ObjectField, Value};
        let mut b = battle();
        let look = b.roles().effect(EffectRole::TrapMark);
        let e = crate::kinds::effect::spawn(&mut b, Default::default(), look, 0, 0, 0).expect("a slot");
        b.set(e, ObjectField::Visible, Value::Bool(true)).unwrap();
        let local = b.round.local_side & 1;
        b.set_for(e, ObjectField::Visible, local ^ 1, Value::Bool(false)).unwrap();
        let shown = |b: &Battle| [0u8, 1].map(|v| b.get_for(e, ObjectField::Visible, v).unwrap());
        let mut expected = [Value::Bool(true); 2];
        expected[local as usize ^ 1] = Value::Bool(false);
        assert_eq!(shown(&b), expected);
        assert_eq!(b.get(e, ObjectField::Visible).unwrap(), Value::Bool(true));
        // The local side's hidden too: the flag follows it, and the two are
        // alike again.
        b.set_for(e, ObjectField::Visible, local, Value::Bool(false)).unwrap();
        assert!(!b.objects.get(e).flags.contains(ObjectFlags::VISIBLE));
        assert_eq!(b.objects.get(e).sight, Sight::Shared);
        b.set_for(e, ObjectField::Visible, local ^ 1, Value::Bool(true)).unwrap();
        b.set(e, ObjectField::Visible, Value::Bool(false)).unwrap();
        assert_eq!(shown(&b), [Value::Bool(false); 2]);
        assert!(b.set_for(e, ObjectField::Hp, 1, Value::Int(1)).is_err());
    }

    /// A HUD field set for one side is that side's, set without a side
    /// every side's; what every console shows alike takes no side.
    #[test]
    fn a_hud_field_is_each_sides() {
        use nettai_content_api::{CoreApi, HudField, Value};
        let mut b = battle();
        b.set_hud(HudField::ChipWindow, None, Value::Bool(true)).unwrap();
        b.set_hud(HudField::ChipWindow, Some(1), Value::Bool(false)).unwrap();
        assert_eq!([0u8, 1].map(|s| b.hud(HudField::ChipWindow, s)), [Value::Bool(true), Value::Bool(false)]);
        assert_eq!([b.chip_hud[0].window, b.chip_hud[1].window], [true, false]);
        b.set_hud(HudField::FaceVariantAnyForm, Some(0), Value::Bool(true)).unwrap();
        assert_eq!([b.looks[0].face_variant_any_form, b.looks[1].face_variant_any_form], [true, false]);
        b.set_hud(HudField::Gauge, None, Value::Bool(false)).unwrap();
        assert!(b.hud_hidden.gauge);
        assert_eq!([0u8, 1].map(|s| b.hud(HudField::Gauge, s)), [Value::Bool(false); 2]);
        assert!(b.set_hud(HudField::Gauge, Some(0), Value::Bool(true)).is_err());
    }

    /// The result's banner as each game's routine picks it (`sub_80081A4`,
    /// `sub_800825A`; EXE5's 0x080074D2): the winner's navi's in the link
    /// battles the flow names, else "ENEMY DELETED", and the judge's
    /// ruling's "YOU WIN" and "YOU LOSE".
    #[test]
    fn a_results_banner_is_the_navis_or_the_roles() {
        use crate::battle::BattleFlags;
        use crate::content::{BannerRole, NaviWinBanner};
        let content = |rule: NaviWinBanner| {
            let mut c: crate::content::Content = testing::build();
            c.define().unwrap_or_else(|e| panic!("{e}"));
            c.rules_mut().flow.navi_win_banner = rule;
            std::sync::Arc::new(c)
        };
        let with = |c: &std::sync::Arc<crate::content::Content>, link: bool| {
            let mut setup = testing::round_setup(testing::LINK_BATTLE, testing::megaman_on(c));
            crate::content::testing::on(&mut setup, &c);
            if !link {
                setup.settings.effects.remove(crate::setup::BattleEffects::LINK);
            }
            Battle::new(setup, c.clone())
        };
        let exe6 = content(NaviWinBanner::LinkBattle);
        let mut b = with(&exe6, true);
        let navi = b.content.navi(b.content.navi_by_key(testing::MEGAMAN)).clone();
        let role = |b: &Battle, r: BannerRole| b.roles().banner(r);
        // A deletion: EXE6's link battle shows the navi's on both consoles.
        b.round.actor_count = [1, 0];
        assert_eq!((b.result_banner(0, true), b.result_banner(1, false)), (navi.win_banner, navi.lose_banner));
        // The judge's ruling: the navi's still for the winner, "YOU LOSE"
        // for the loser.
        b.round.actor_count = [1, 1];
        b.round.time_up = 1;
        assert_eq!((b.result_banner(0, true), b.result_banner(1, false)), (navi.win_banner, role(&b, BannerRole::LoseJudged)));
        // Outside a link battle a win is "ENEMY DELETED", or "YOU WIN".
        let mut b = with(&exe6, false);
        b.round.actor_count = [1, 0];
        assert_eq!(b.result_banner(0, true), role(&b, BannerRole::Win));
        b.round.actor_count = [1, 1];
        b.round.time_up = 1;
        assert_eq!(b.result_banner(0, true), role(&b, BannerRole::WinJudged));
        // EXE5's: the same in a link battle that is no operation battle,
        // on each console its own.
        let mut b = with(&content(NaviWinBanner::OperationBattle), true);
        b.round.actor_count = [1, 0];
        assert_eq!((b.result_banner(0, true), b.result_banner(1, false)), (role(&b, BannerRole::Win), navi.lose_banner));
        b.fight.state = fight::WIN;
        b.round.winner = 0;
        b.start_banner(b.result_banner(0, true));
        assert_eq!((b.banner_for(0), b.banner_for(1)), (Some(role(&b, BannerRole::Win)), Some(navi.lose_banner)));
        b.round.actor_count = [1, 1];
        b.round.time_up = 1;
        assert_eq!((b.result_banner(0, true), b.result_banner(1, false)), (role(&b, BannerRole::WinJudged), role(&b, BannerRole::LoseJudged)));
        // And the navi's in an operation battle, whatever the result.
        b.round.flags.insert(BattleFlags::OWN_GAUGES);
        assert_eq!(b.result_banner(0, true), navi.win_banner);
        b.round.time_up = 0;
        b.round.actor_count = [1, 0];
        assert_eq!(b.result_banner(0, true), navi.win_banner);
        // EXE4's: "ENEMY DELETED" in every link battle, operation battle
        // or not.
        let mut b = with(&content(NaviWinBanner::Never), true);
        b.round.actor_count = [1, 0];
        b.round.flags.insert(BattleFlags::OWN_GAUGES);
        assert_eq!((b.result_banner(0, true), b.result_banner(1, false)), (role(&b, BannerRole::Win), navi.lose_banner));
    }

    /// Each viewer sees the objects as its own console would: a blind
    /// player doesn't see the other side's, whoever the local side is, and
    /// a marker shows on its owner's console only. The `VISIBLE` flag stays
    /// the local side's.
    #[test]
    fn each_viewer_sees_what_its_console_would() {
        use crate::collision::StatusFlags;
        let mut b = battle();
        let no_buttons = [crate::input::PlayerTick::default(); 2];
        for _ in 0..4 {
            b.tick(&no_buttons, Default::default());
        }
        let navi = |b: &Battle, side: u8| b.player(side).expect("both navis are in");
        let (n0, n1) = (navi(&b, 0), navi(&b, 1));
        let blind = |b: &mut Battle, side: u8, on: bool| {
            let c = b.objects.get(navi(b, side)).collision.unwrap();
            let f = &mut b.collision.get_mut(c).f1;
            *f = if on { *f | StatusFlags::BLIND } else { *f & !StatusFlags::BLIND };
        };
        for r in [n0, n1] {
            b.objects.get_mut(r).set_visible(true);
        }
        // Side 1's player is blind: on its console, side 0's navi is gone.
        blind(&mut b, 1, true);
        assert!(!b.sees(1, 0) && b.sees(1, 1) && b.sees(0, 1));
        for r in [n0, n1] {
            b.hide_from_blind(r);
        }
        let seen = |b: &Battle| [n0, n1].map(|r| [0, 1].map(|viewer| b.visible_to(r, viewer)));
        assert_eq!(seen(&b), [[true, false], [true, true]]);
        // The flag is the local side's (side 0, who sees both).
        assert!(b.objects.get(n0).flags.contains(ObjectFlags::VISIBLE));
        assert!(!b.flags_for(n0, 1).contains(ObjectFlags::VISIBLE));
        // Showing it again shows it to everyone.
        b.objects.get_mut(n0).set_visible(true);
        blind(&mut b, 1, false);
        blind(&mut b, 0, true);
        for r in [n0, n1] {
            b.hide_from_blind(r);
        }
        assert_eq!(seen(&b), [[true, true], [false, true]]);
        assert!(!b.objects.get(n1).flags.contains(ObjectFlags::VISIBLE));
        // Something following side 1's navi is seen by whoever sees it.
        let follower = n0;
        b.copy_visibility(n1, follower);
        assert_eq!(seen(&b)[0], [false, true]);
        // A marker of side 1's shows on side 1's console only.
        b.objects.get_mut(follower).set_visible(true);
        b.objects.get_mut(follower).alliance = 1;
        b.hide_from_other_side(follower);
        assert_eq!(seen(&b)[0], [false, true]);
    }

    /// A screen of both consoles names a chip hidden from the other player
    /// (its user's console names it) and keeps "????" for one hidden from
    /// both, each telop on its own player's side.
    #[test]
    fn both_consoles_name_a_chip_its_user_sees() {
        let mut b = battle();
        let chip = crate::content::testing::chip_in(&b.content, crate::content::testing::SUN_GUN_3);
        b.start_banner(telop_banner(&b, true).unwrap());
        for (hidden, named) in [(TelopHidden::FromOpponent, TelopName::Chip(chip)), (TelopHidden::FromBoth, TelopName::Hidden)] {
            b.banner.telop = Some(Telop { side: 1, chip: Some(chip), damage: 0, doubled: false, bonus: 0, hidden });
            let [t, _] = b.telops_for_both(0);
            let (t, _) = t.unwrap();
            assert_eq!((t.name, t.remote), (named, true), "{hidden:?}");
            assert_eq!(b.telops_for(0)[0].unwrap().0.name, TelopName::Hidden);
        }
    }

    #[test]
    fn the_other_side_lost_what_the_local_side_won() {
        assert_eq!(BattleResult::Won.for_other_side(), BattleResult::Lost);
        let s = SetScore { wins: 2, losses: 1, round: 3, max_combo: 4 };
        assert_eq!(s.for_other_side(), SetScore { wins: 1, losses: 2, round: 3, max_combo: 4 });
        // The round wins so far, each viewer's first.
        let mut b = battle();
        (b.round.wins, b.round.losses) = (2, 1);
        let local = b.round.local_side;
        assert_eq!((b.wins_for(local), b.wins_for(local ^ 1)), ((2, 1), (1, 2)));
    }
}
