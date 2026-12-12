//! The dummy that fights (Fights or AI vs AI, at Easy / Normal / Hard): `HybridWaitingAi`
//! backed by downloadable `nettai-ai` weights (`weights.rs`), plugged into `LivePlayer`.
//! While weights are downloading (or unavailable), Practice mode waits cleanly.

use super::viz::{self, AiVizState};
use super::weights::Weights;
use super::{LEVEL_COUNT, Session};
use crate::screens::ScreenId;
use crate::shell::Shell;
use nettai_ai::ai::{HybridArriving, HybridLevel, HybridStopped, HybridWaitingAi};
use nettai_ai::viz::HybridTelemetry;
use nettai_frontend::driver::{InFight, LivePlayer, OnCustomScreen, Opponent};
use nettai_ui::PracticeView;
use slint::ComponentHandle;

pub(super) const LEVELS: [HybridLevel; LEVEL_COUNT] = [HybridLevel::Easy, HybridLevel::Normal, HybridLevel::Hard];

pub(crate) struct Plugged {
    pub(crate) level: usize,
    pub(crate) your_level: Option<usize>,
    pub(crate) open_custom: bool,
    pub(crate) stopped: HybridStopped,
    pub(crate) local_stopped: Option<HybridStopped>,
    pub(crate) telemetry: HybridTelemetry,
    pub(crate) viz: AiVizState,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn plug(
    live: &mut LivePlayer,
    opponent: Opponent,
    level: usize,
    ai_vs_ai: bool,
    your_level: usize,
    open_custom: bool,
    seed: u32,
    plugged: Option<Plugged>,
    mut weights: impl FnMut() -> HybridArriving,
) -> Option<Plugged> {
    let want_dummy = (opponent.in_fight == InFight::Ai || opponent.on_custom_screen == OnCustomScreen::Ai).then_some(level);
    let want_local = (want_dummy.is_some() && ai_vs_ai).then_some(your_level);
    let current = plugged.as_ref().map(|p| (p.level, p.your_level, p.open_custom));
    let Some(level) = want_dummy else {
        if plugged.is_some() {
            live.set_ai(None);
            live.set_local_ai(None);
        }
        return None;
    };
    if current == Some((level, want_local, open_custom)) {
        return plugged;
    }
    let dummy_ai = HybridWaitingAi::new(weights(), LEVELS[level], seed as u64).with_open_custom(open_custom);
    let stopped = dummy_ai.stopped();
    let telemetry = dummy_ai.telemetry();
    live.set_ai(Some(Box::new(dummy_ai)));

    let local_stopped = if let Some(yl) = want_local {
        let local_ai = HybridWaitingAi::new(weights(), LEVELS[yl], (seed as u64) ^ 0xA100_0001).with_open_custom(open_custom);
        let st = local_ai.stopped();
        live.set_local_ai(Some(Box::new(local_ai)));
        Some(st)
    } else {
        live.set_local_ai(None);
        None
    };

    Some(Plugged {
        level,
        your_level: want_local,
        open_custom,
        stopped,
        local_stopped,
        telemetry,
        viz: AiVizState::default(),
    })
}

pub(super) fn replug(live: &mut LivePlayer, session: &mut Session, weights: &mut Weights) {
    session.ai = plug(
        live,
        session.opponent,
        session.level,
        session.ai_vs_ai,
        session.your_level,
        session.ai_opens_custom,
        session.seed,
        session.ai.take(),
        || weights.wanted(),
    );
}

/// If a plugged-in AI stopped (download failed, incompatible spec, or worker error), log it and unplug.
/// Otherwise, sync the dummy AI's live neural-network telemetry into the `PracticeAiViz` overlay.
pub(super) fn watch(shell: &mut Shell) {
    let ui = shell.ui();
    let Some(session) = shell.practice.session.as_mut() else { return };
    let Some(plugged) = session.ai.as_mut() else {
        viz::hide(&ui);
        return;
    };
    let failure = plugged.stopped.why().or_else(|| plugged.local_stopped.as_ref().and_then(HybridStopped::why));
    if let Some(why) = failure {
        crate::errors::log("the practice AI", &why);
        session.ai = None;
        if let Some(b) = shell.battle.as_mut().filter(|b| b.owner == ScreenId::Practice)
            && let Some(live) = b.stage.player.live_mut()
        {
            live.set_ai(None);
            live.set_local_ai(None);
        }
        viz::hide(&ui);
        return;
    }
    let view = ui.global::<PracticeView>();
    plugged.viz.sync(&view, &plugged.telemetry);
}

#[cfg(test)]
mod tests {
    use super::super::NORMAL;
    use super::*;
    use nettai_match::Set;

    #[test]
    fn the_levels_are_easy_normal_and_hard() {
        assert_eq!(LEVELS, [HybridLevel::Easy, HybridLevel::Normal, HybridLevel::Hard]);
        assert_eq!(LEVELS[NORMAL], HybridLevel::Normal, "Normal at first");
    }

    #[test]
    fn the_dummys_ai_is_plugged_in_while_its_choices_are_the_ais() {
        let content = nettai_match::testing::exe6_content();
        let m = nettai_match::pick::live(&content, "exe6", 3, None).unwrap();
        let mut live = LivePlayer::new(Set::of(&content, &m, 3));
        let still = Opponent::default();
        let fights = Opponent { in_fight: InFight::Ai, ..still };
        let picks = Opponent { on_custom_screen: OnCustomScreen::Ai, ..still };
        let state = |p: &Option<Plugged>| p.as_ref().map(|p| (p.level, p.your_level, p.open_custom));
        let pending = || HybridArriving::default();

        let plugged = plug(&mut live, still, NORMAL, false, NORMAL, false, 3, None, pending);
        assert_eq!(state(&plugged), None);
        let plugged = plug(&mut live, fights, NORMAL, false, NORMAL, false, 3, plugged, pending);
        assert_eq!(state(&plugged), Some((NORMAL, None, false)));
        let plugged = plug(&mut live, fights, 2, false, NORMAL, false, 3, plugged, pending);
        assert_eq!(state(&plugged), Some((2, None, false)), "another level: another AI");
        let plugged = plug(&mut live, fights, 2, true, 0, true, 3, plugged, pending);
        assert_eq!(state(&plugged), Some((2, Some(0), true)), "AI vs AI with custom opening enabled");
        let plugged = plug(&mut live, picks, 2, false, NORMAL, false, 3, plugged, pending);
        assert_eq!(state(&plugged), Some((2, None, false)), "the custom screen alone");
        let plugged = plug(&mut live, still, 2, false, NORMAL, false, 3, plugged, pending);
        assert_eq!(state(&plugged), None, "taken out");
    }
}
