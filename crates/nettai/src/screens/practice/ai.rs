//! The dummy that fights (its Action Fights, at Easy / Normal / Hard): `HybridWaitingAi`
//! backed by downloadable `nettai-hybrid-ai` weights (`weights.rs`), plugged into `LivePlayer`.
//! While weights are downloading (or unavailable), Practice mode waits (the dummy stands still).

use super::viz::{self, AiVizState};
use super::weights::Weights;
use super::{LEVEL_COUNT, Session};
use crate::screens::ScreenId;
use crate::shell::Shell;
use nettai_frontend::driver::{InFight, LivePlayer, OnCustomScreen, Opponent};
use nettai_training::hybrid::ai::{HybridArriving, HybridLevel, HybridStopped, HybridWaitingAi};
use nettai_training::hybrid::viz::HybridTelemetry;
use nettai_ui::PracticeView;
use slint::ComponentHandle;

pub(super) const LEVELS: [HybridLevel; LEVEL_COUNT] = [HybridLevel::Easy, HybridLevel::Normal, HybridLevel::Hard];

pub(crate) struct Plugged {
    pub(crate) level: usize,
    pub(crate) stopped: HybridStopped,
    pub(crate) telemetry: HybridTelemetry,
    pub(crate) viz: AiVizState,
}

pub(crate) fn plug(
    live: &mut LivePlayer,
    opponent: Opponent,
    level: usize,
    seed: u32,
    plugged: Option<Plugged>,
    weights: impl FnOnce() -> HybridArriving,
) -> Option<Plugged> {
    let wanted = (opponent.in_fight == InFight::Ai || opponent.on_custom_screen == OnCustomScreen::Ai).then_some(level);
    if wanted == plugged.as_ref().map(|p| p.level) {
        return plugged;
    }
    let Some(level) = wanted else {
        live.set_ai(None);
        return None;
    };
    // In practice mode, only the player opens the custom screen.
    let ai = HybridWaitingAi::new(weights(), LEVELS[level], seed as u64).with_open_custom(false);
    let stopped = ai.stopped();
    let telemetry = ai.telemetry();
    live.set_ai(Some(Box::new(ai)));
    Some(Plugged { level, stopped, telemetry, viz: AiVizState::default() })
}

pub(super) fn replug(live: &mut LivePlayer, session: &mut Session, weights: &mut Weights) {
    session.ai = plug(live, session.opponent, session.level, session.seed, session.ai.take(), || weights.wanted());
}

/// If the plugged-in AI stopped (download failed, incompatible spec, or worker error), log it and unplug.
/// Otherwise, sync its live neural-network telemetry into the `PracticeAiViz` overlay.
pub(super) fn watch(shell: &mut Shell) {
    let ui = shell.ui();
    let Some(session) = shell.practice.session.as_mut() else { return };
    let Some(plugged) = session.ai.as_mut() else {
        viz::hide(&ui);
        return;
    };
    if let Some(why) = plugged.stopped.why() {
        crate::errors::log("the practice dummy's AI", &why);
        session.ai = None;
        if let Some(b) = shell.battle.as_mut().filter(|b| b.owner == ScreenId::Practice)
            && let Some(live) = b.stage.player.live_mut()
        {
            live.set_ai(None);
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
        let level = |p: &Option<Plugged>| p.as_ref().map(|p| p.level);
        let pending = || HybridArriving::default();

        let plugged = plug(&mut live, still, NORMAL, 3, None, pending);
        assert_eq!(level(&plugged), None);
        let plugged = plug(&mut live, fights, NORMAL, 3, plugged, pending);
        assert_eq!(level(&plugged), Some(NORMAL));
        let plugged = plug(&mut live, fights, 2, 3, plugged, pending);
        assert_eq!(level(&plugged), Some(2), "another level: another AI");
        let plugged = plug(&mut live, picks, 2, 3, plugged, pending);
        assert_eq!(level(&plugged), Some(2), "the custom screen alone");
        let plugged = plug(&mut live, still, 2, 3, plugged, pending);
        assert_eq!(level(&plugged), None, "taken out");
    }
}
