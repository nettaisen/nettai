//! Hybrid Simulator + Neural Network search engine.
//!
//! Zero hand-tuned scoring heuristics:
//! - Exact engine rollouts answer "what happens if I press X?"
//! - [`HybridNet`] answers "how good is that resulting leaf state (`V`),
//!   which actions are worth trying (`fight`/`screen`), and what will the
//!   opponent likely press (`opp`)?"
//! - Interactive dimming chips (`dimmed_key_reads`) and held-A command chips
//!   (`probe_held_a_commands`) use exact protocol discovery, scored by `V(leaf)`.

use crate::act;
use crate::hybrid::net::{HybridHeads, HybridKnobs, HybridNet, HybridScratch, choose};
use crate::hybrid::observe::{self, HybridExtra, HybridNames, HybridObs, MatchMemory, legal_screen_actions, probe_screen_buttons};
use crate::hybrid::spec;
use crate::observe::AttackHistory;
use nettai_ai::protocol::{self, DIMMED_INTERACTIVE_KEYS};
use nettai_ai::sim;
use nettai_battle::battle::mode;
use nettai_battle::content::ChipFlags;
use nettai_battle::custom::screen::{Phase, SLOTS, Screen, SlotKind};
use nettai_battle::dimming::DimmingState;
use nettai_battle::input::{Keys, ScreenChoice};
use nettai_battle::{Battle, PlayerTick};
use nettai_content_api::ChipHandle;
use nettai_netplay::rng::SplitMix64;

/// Reusable per-round protocol cache (purely discovered held-A command codes, zero heuristics).
#[derive(Clone, Debug, Default)]
pub struct ProtocolCache {
    held_a_commands: Vec<(ChipHandle, Vec<Vec<Keys>>)>,
}

impl ProtocolCache {
    pub fn get(&self, chip: ChipHandle) -> Option<&[Vec<Keys>]> {
        self.held_a_commands.iter().find(|(c, _)| *c == chip).map(|(_, v)| v.as_slice())
    }

    pub fn insert(&mut self, chip: ChipHandle, seqs: Vec<Vec<Keys>>) {
        if let Some((_, v)) = self.held_a_commands.iter_mut().find(|(c, _)| *c == chip) {
            *v = seqs;
        } else if self.held_a_commands.len() < 40 {
            self.held_a_commands.push((chip, seqs));
        }
    }
}

/// Output of a hybrid fight decision (both for live play and for Expert Iteration self-play).
#[derive(Clone, Debug)]
pub struct HybridFightDecision {
    pub action: usize,
    pub first: Keys,
    pub after: Keys,
    pub first_ticks: u8,
    pub cmd_queue: Vec<(Keys, u8)>,
    pub cmd_dimmed_only: bool,
    /// Search-improved policy distribution over the 20 fight actions (for Expert Iteration).
    pub pi_search: [f32; spec::FIGHT_ACTIONS],
    /// Root search value estimate in `[-1, 1]` (`max_a Q(a)` or `V_root`).
    pub v_search: f32,
    pub protocol_cache: ProtocolCache,
}

/// Output of a hybrid custom-screen decision.
#[derive(Clone, Debug)]
pub struct HybridScreenDecision {
    pub action: usize,
    pub choice: ScreenChoice,
    pub pi_search: [f32; spec::SCREEN_ACTIONS],
    pub v_search: f32,
}

/// Map a direct custom-screen action index (`0..17`) to a [`ScreenChoice`].
pub fn action_to_screen_choice(action: usize, screen: &Screen) -> ScreenChoice {
    if action >= SLOTS {
        return ScreenChoice::ChooseForm((action - SLOTS) as u8);
    }
    match screen.slots[action].kind {
        SlotKind::Ok => ScreenChoice::Ok,
        SlotKind::Button { .. } => ScreenChoice::Press(action as u8),
        SlotKind::Chip { .. } | SlotKind::Offered(_) => ScreenChoice::Pick(action as u8),
        SlotKind::Empty | SlotKind::Hidden => ScreenChoice::Ok,
    }
}

/// Map a [`ScreenChoice`] back to its `0..17` action index (for Stage 0 imitation labels).
pub fn screen_choice_to_action(choice: ScreenChoice, screen: &Screen) -> Option<usize> {
    match choice {
        ScreenChoice::Pick(slot) | ScreenChoice::Press(slot) if (slot as usize) < SLOTS => Some(slot as usize),
        ScreenChoice::ChooseForm(entry) if (entry as usize) < spec::FORM_ENTRIES => Some(SLOTS + entry as usize),
        ScreenChoice::Ok => screen.slots.iter().position(|s| matches!(s.kind, SlotKind::Ok)),
        _ => None,
    }
}

/// Inputs for one fair delayed hybrid fight decision.
pub struct HybridFightCtx {
    pub snap: Battle,
    pub side: u8,
    pub past_inputs: Vec<Keys>,
    pub luck: u64,
    pub knobs: HybridKnobs,
    pub attack_log: AttackHistory,
    pub enemy_stationary_ticks: u32,
    pub own_stationary_ticks: u32,
    pub memory: MatchMemory,
    pub protocol_cache: ProtocolCache,
    /// Exploration temperature for `pi_search` target (and sampling when `train_sample` is true).
    pub search_temp: f32,
}

/// Evaluate a battle leaf state with `V(leaf)` (zero heuristics!).
fn eval_leaf(
    leaf: &Battle,
    side: u8,
    names: &HybridNames,
    delay: u16,
    log: AttackHistory,
    enemy_stationary_ticks: u32,
    net: &HybridNet,
    obs: &mut HybridObs,
    scratch: &mut HybridScratch,
) -> f32 {
    let term_v = net.pure_hp_value_scale().map_or(1.0, |s| s + 1.0);
    // Exact terminal outcomes take precedence over non-terminal HP evaluation.
    if leaf.round.mode == mode::FIGHTING {
        let local = leaf.round.local_side & 1;
        match leaf.fight.state {
            nettai_battle::battle::fight::WIN => return if local == side { term_v } else { -term_v },
            nettai_battle::battle::fight::LOSE => return if local == side { -term_v } else { term_v },
            nettai_battle::battle::fight::DRAW => return 0.0,
            _ => {}
        }
    }
    if let Some(hp_scale) = net.pure_hp_value_scale() {
        let me = side & 1;
        let them = me ^ 1;
        let (own_hp, own_frac) = leaf.player(me).filter(|&r| leaf.objects.is_allocated(r)).map_or((0u16, 0.0), |r| {
            let o = leaf.objects.get(r);
            (o.hp, if o.max_hp > 0 { o.hp as f32 / o.max_hp as f32 } else { 0.0 })
        });
        let other = leaf.player(them).filter(|&r| leaf.objects.is_allocated(r) && crate::observe::sees_object(leaf, me, r));
        let (other_hp, other_frac) = match other {
            Some(other_r) => {
                let o = leaf.objects.get(other_r);
                (o.hp, if o.max_hp > 0 { o.hp as f32 / o.max_hp as f32 } else { 0.0 })
            }
            // When blinded or opponent is hidden/submerged, still preserve own HP sensitivity so
            // search continues dodging incoming attacks without reading any hidden opponent state.
            None => (1u16, 1.0),
        };
        if own_hp == 0 && other_hp > 0 {
            return -(hp_scale + 1.0);
        }
        if other_hp == 0 && own_hp > 0 {
            return hp_scale + 1.0;
        }
        // Linear HP sensitivity avoids late-game `tanh` saturation so lethal finishes and
        // low-HP survival dodges remain crisp at every HP margin.
        return hp_scale * (own_frac - other_frac);
    }
    let extra = HybridExtra { delay, log, enemy_stationary_ticks, ..HybridExtra::default() };
    observe::encode(leaf, side, names, &extra, obs);
    net.forward(obs, HybridHeads::Value, scratch).value
}

/// Evaluate the neural network's learned 300-tick future HP return head (`hp_delta`) on a leaf state.
#[allow(clippy::too_many_arguments)]
fn eval_hp_delta(
    leaf: &Battle,
    side: u8,
    names: &HybridNames,
    delay: u16,
    log: AttackHistory,
    enemy_stationary_ticks: u32,
    memory: &MatchMemory,
    net: &HybridNet,
    obs: &mut HybridObs,
    scratch: &mut HybridScratch,
) -> f32 {
    let extra = HybridExtra { delay, log, enemy_stationary_ticks, memory: *memory, ..HybridExtra::default() };
    observe::encode(leaf, side, names, &extra, obs);
    net.forward(obs, HybridHeads::All, scratch).hp_delta.unwrap_or(0.0)
}

/// Count active `Pool::Attack` objects belonging to `side` (for pure quiescence extension).
fn count_side_attacks(b: &Battle, side: u8) -> u8 {
    let mut n = 0u8;
    for slot in 0..nettai_battle::object::SLOTS as u8 {
        let r = nettai_content_api::ObjectRef { pool: nettai_content_api::Pool::Attack, slot };
        if b.objects.is_allocated(r) && b.objects.get(r).alliance == side {
            n = n.saturating_add(1);
        }
    }
    n
}

/// Roll out `(first, first_ticks, after)` for `side` against `opp_keys` (held for `k` ticks then idle)
/// for `horizon` undimmed ticks (capped at `cap` total ticks), with pure quiescence extension when
/// an attack spawned by this action is still in flight at `horizon`.
fn rollout_battle_delayed(
    sim: &Battle,
    side: u8,
    first: Keys,
    first_ticks: u32,
    after: Keys,
    opp_keys: Keys,
    opp_delay: u32,
    k: u32,
    horizon: u32,
    cap: u32,
    mut log: AttackHistory,
) -> (Battle, AttackHistory) {
    let mut c = sim.clone();
    let other = (side ^ 1) as usize;
    let me = side as usize;
    let opp_after = opp_keys & (Keys::B | Keys::A);
    let attacks0 = count_side_attacks(&c, side);
    let mut cur_after = after;
    let mut a_charge_wait = 0u32;
    let mut target_horizon = horizon;
    let mut undimmed = 0u32;
    let mut t = 0u32;
    while undimmed < target_horizon && t < cap {
        let mut press = [Keys::empty(); 2];
        press[me] = if t < first_ticks { first } else { cur_after };
        press[other] = if t >= opp_delay && t < opp_delay + k { opp_keys } else { opp_after };
        if !sim::step_battle(&mut c, press) {
            break;
        }
        log.push(&c);
        t += 1;
        if !c.is_dimmed() {
            undimmed += 1;
        }
        if c.round_end().is_some() || !sim::fight_runs(&c) {
            break;
        }
        // Pure-simulator A-charge resolution: when a branch intentionally holds `Keys::A` to
        // charge an A-chargeable chip, release `Keys::A` as soon as the engine reports `a_full`
        // (charge_source == 1 && charge_level >= 2) and observe the charged attack for `horizon`
        // undimmed ticks (zero heuristics).
        if cur_after.contains(Keys::A) && t >= first_ticks {
            let (a_charging_now, a_full_now) = sim::navi_ref(&c, side)
                .and_then(|r| c.objects.get(r).actor)
                .map_or((false, false), |aid| {
                    let a = c.actors.get(aid);
                    (a.charge_source == 1 && a.charge_level >= 1, a.charge_source == 1 && a.charge_level >= 2)
                });
            if a_full_now || a_charge_wait >= 56 || (t >= first_ticks + 8 && !a_charging_now) {
                cur_after.remove(Keys::A);
                if a_full_now {
                    target_horizon = undimmed + horizon;
                }
            } else if !c.is_dimmed() {
                a_charge_wait += 1;
                if undimmed + 1 >= target_horizon {
                    target_horizon = undimmed + 2;
                }
            }
        }
    }
    // Pure quiescence extension: if this action spawned a slow/lobbed or multi-hit attack still
    // in flight past `horizon`, follow it up to +32 undimmed ticks until it resolves, preserving
    // own HP from `horizon` so HP-drain/poison panels never create a horizon mismatch.
    if horizon >= 24
        && c.round_end().is_none()
        && sim::fight_runs(&c)
        && count_side_attacks(&c, side) > attacks0
    {
        let own_hp_h = sim::navi_hp(&c, side);
        let ext_horizon = undimmed + 32;
        let ext_cap = cap.max(t + 64);
        while undimmed < ext_horizon && t < ext_cap {
            let mut press = [Keys::empty(); 2];
            press[me] = cur_after;
            press[other] = opp_after;
            if !sim::step_battle(&mut c, press) {
                break;
            }
            log.push(&c);
            t += 1;
            if !c.is_dimmed() {
                undimmed += 1;
            }
            if c.round_end().is_some()
                || !sim::fight_runs(&c)
                || count_side_attacks(&c, side) <= attacks0
            {
                break;
            }
        }
        if let Some(r) = sim::navi_ref(&c, side) {
            let obj = c.objects.get_mut(r);
            if obj.hp < own_hp_h {
                obj.hp = own_hp_h;
            }
        }
    }
    (c, log)
}

#[allow(clippy::too_many_arguments)]
fn rollout_battle(
    sim: &Battle,
    side: u8,
    first: Keys,
    first_ticks: u32,
    after: Keys,
    opp_keys: Keys,
    k: u32,
    horizon: u32,
    cap: u32,
    log: AttackHistory,
) -> (Battle, AttackHistory) {
    rollout_battle_delayed(sim, side, first, first_ticks, after, opp_keys, 0, k, horizon, cap, log)
}

/// Evaluate a `Keys::A` rollout that may trigger an interactive dimming chip (`dimmed_key_reads`),
/// sampling confirm timings purely by `V(leaf)` so undimmed search sees interactive dimming value!
/// If `out_leaf` is `Some`, stores the final `(leaf, llog)` to avoid duplicate rollouts in §6c.
#[allow(clippy::too_many_arguments)]
fn rollout_and_eval_attack_delayed_leaf(
    sim: &Battle,
    side: u8,
    first: Keys,
    first_ticks: u32,
    after: Keys,
    opp_keys: Keys,
    opp_delay: u32,
    knobs: &HybridKnobs,
    horizon: u32,
    log: AttackHistory,
    enemy_stat: u32,
    names: &HybridNames,
    net: &HybridNet,
    obs: &mut HybridObs,
    scratch: &mut HybridScratch,
    out_leaf: Option<&mut Option<(Battle, AttackHistory)>>,
) -> f32 {
    if !first.contains(Keys::A) || after.contains(Keys::A) || sim.is_dimmed() || knobs.candidates < 4 {
        let (leaf, llog) = rollout_battle_delayed(sim, side, first, first_ticks, after, opp_keys, opp_delay, knobs.k, horizon, knobs.cap, log);
        let v = eval_leaf(&leaf, side, names, knobs.delay, llog, enemy_stat, net, obs, scratch);
        if let Some(slot) = out_leaf {
            *slot = Some((leaf, llog));
        }
        return v;
    }
    let mut c = sim.clone();
    let other = (side ^ 1) as usize;
    let me = side as usize;
    let opp_after = opp_keys & (Keys::B | Keys::A);
    let reads_a0 = c.dimmed_key_reads(side, Keys::A);
    let attacks0 = count_side_attacks(&c, side);
    let mut llog = log;
    let mut undimmed = 0u32;
    let mut t = 0u32;
    while undimmed < horizon && t < knobs.cap {
        let mut press = [Keys::empty(); 2];
        press[me] = if t < first_ticks { first } else { after };
        press[other] = if t >= opp_delay && t < opp_delay + knobs.k { opp_keys } else { opp_after };
        if !sim::step_battle(&mut c, press) {
            break;
        }
        llog.push(&c);
        t += 1;
        if !c.is_dimmed() {
            undimmed += 1;
        }
        // Interactive dimming chip detected via engine protocol (`dimmed_key_reads`): probe timed A|B confirms!
        if t >= 4 && c.is_dimmed() && c.dimmed_key_reads(side, Keys::A) != reads_a0 {
            let aim_cap = knobs.cap.saturating_sub(t).clamp(160, 260);
            let (base_leaf, base_log) = rollout_battle(&c, side, Keys::empty(), 2, Keys::empty(), Keys::empty(), knobs.k, 10, aim_cap, llog);
            let mut best_v = eval_leaf(&base_leaf, side, names, knobs.delay, base_log, enemy_stat, net, obs, scratch);
            let mut best_leaf = base_leaf;
            let mut best_log = base_log;
            let mut future = c;
            let mut flog = llog;
            let step = 6u32;
            let max_steps = if knobs.candidates >= 6 { 8u32 } else { 5u32 };
            for si in 0..max_steps {
                if si > 0 {
                    let mut ok = true;
                    for _ in 0..step {
                        if !sim::step_battle(&mut future, [Keys::empty(); 2]) || !future.is_dimmed() {
                            ok = false;
                            break;
                        }
                        flog.push(&future);
                    }
                    if !ok {
                        break;
                    }
                }
                let (leaf, lg) = rollout_battle(&future, side, Keys::A | Keys::B, 2, Keys::empty(), Keys::empty(), knobs.k, 10, aim_cap, flog);
                let v = eval_leaf(&leaf, side, names, knobs.delay, lg, enemy_stat, net, obs, scratch);
                if v > best_v {
                    best_v = v;
                    best_leaf = leaf;
                    best_log = lg;
                }
            }
            if let Some(slot) = out_leaf {
                *slot = Some((best_leaf, best_log));
            }
            return best_v;
        }
        if c.round_end().is_some() || !sim::fight_runs(&c) {
            break;
        }
    }
    if horizon >= 24
        && c.round_end().is_none()
        && sim::fight_runs(&c)
        && count_side_attacks(&c, side) > attacks0
    {
        let own_hp_h = sim::navi_hp(&c, side);
        let ext_horizon = undimmed + 32;
        let ext_cap = knobs.cap.max(t + 64);
        while undimmed < ext_horizon && t < ext_cap {
            let mut press = [Keys::empty(); 2];
            press[me] = after;
            press[other] = opp_after;
            if !sim::step_battle(&mut c, press) {
                break;
            }
            llog.push(&c);
            t += 1;
            if !c.is_dimmed() {
                undimmed += 1;
            }
            if c.round_end().is_some()
                || !sim::fight_runs(&c)
                || count_side_attacks(&c, side) <= attacks0
            {
                break;
            }
        }
        if let Some(r) = sim::navi_ref(&c, side) {
            let obj = c.objects.get_mut(r);
            if obj.hp < own_hp_h {
                obj.hp = own_hp_h;
            }
        }
    }
    let v = eval_leaf(&c, side, names, knobs.delay, llog, enemy_stat, net, obs, scratch);
    if let Some(slot) = out_leaf {
        *slot = Some((c, llog));
    }
    v
}

#[allow(clippy::too_many_arguments)]
fn rollout_and_eval_attack_delayed(
    sim: &Battle,
    side: u8,
    first: Keys,
    first_ticks: u32,
    after: Keys,
    opp_keys: Keys,
    opp_delay: u32,
    knobs: &HybridKnobs,
    horizon: u32,
    log: AttackHistory,
    enemy_stat: u32,
    names: &HybridNames,
    net: &HybridNet,
    obs: &mut HybridObs,
    scratch: &mut HybridScratch,
) -> f32 {
    rollout_and_eval_attack_delayed_leaf(
        sim, side, first, first_ticks, after, opp_keys, opp_delay, knobs, horizon, log, enemy_stat, names, net, obs, scratch, None,
    )
}

#[allow(clippy::too_many_arguments)]
fn rollout_and_eval_attack(
    sim: &Battle,
    side: u8,
    first: Keys,
    first_ticks: u32,
    after: Keys,
    opp_keys: Keys,
    knobs: &HybridKnobs,
    horizon: u32,
    log: AttackHistory,
    enemy_stat: u32,
    names: &HybridNames,
    net: &HybridNet,
    obs: &mut HybridObs,
    scratch: &mut HybridScratch,
) -> f32 {
    rollout_and_eval_attack_delayed(sim, side, first, first_ticks, after, opp_keys, 0, knobs, horizon, log, enemy_stat, names, net, obs, scratch)
}

/// Roll out a timed `(Keys, ticks)` command sequence, then hold `after` for `horizon` undimmed ticks.
fn rollout_sequence(
    sim: &Battle,
    side: u8,
    seq: &[(Keys, u8)],
    after: Keys,
    opp_keys: Keys,
    k: u32,
    horizon: u32,
    cap: u32,
    mut log: AttackHistory,
) -> (Battle, AttackHistory) {
    let mut c = sim.clone();
    let me = side as usize;
    let other = (side ^ 1) as usize;
    let opp_after = opp_keys & (Keys::B | Keys::A);
    let mut t = 0u32;
    for &(keys, dur) in seq {
        for _ in 0..dur {
            if t >= cap {
                return (c, log);
            }
            let mut press = [Keys::empty(); 2];
            press[me] = keys;
            press[other] = if t < k { opp_keys } else { opp_after };
            if !sim::step_battle(&mut c, press) {
                return (c, log);
            }
            log.push(&c);
            t += 1;
            if c.round_end().is_some() || !sim::fight_runs(&c) {
                return (c, log);
            }
        }
    }
    let mut undimmed = 0u32;
    while undimmed < horizon && t < cap {
        let mut press = [Keys::empty(); 2];
        press[me] = after;
        press[other] = if t < k { opp_keys } else { opp_after };
        if !sim::step_battle(&mut c, press) {
            break;
        }
        log.push(&c);
        t += 1;
        if !c.is_dimmed() {
            undimmed += 1;
        }
        if c.round_end().is_some() || !sim::fight_runs(&c) {
            break;
        }
    }
    (c, log)
}

fn softmax_probs(logits: &[f32], temp: f32) -> Vec<f32> {
    let inv = 1.0 / temp.max(1e-4);
    let mx = logits.iter().copied().filter(|v| v.is_finite()).fold(f32::NEG_INFINITY, f32::max);
    if !mx.is_finite() {
        return vec![0.0; logits.len()];
    }
    let mut out = vec![0.0; logits.len()];
    let mut sum = 0.0f32;
    for (i, &l) in logits.iter().enumerate() {
        if l.is_finite() {
            let e = ((l - mx) * inv).exp();
            out[i] = e;
            sum += e;
        }
    }
    if sum > 0.0 {
        for v in &mut out {
            *v /= sum;
        }
    }
    out
}

fn log_softmax(logits: &[f32]) -> Vec<f32> {
    let mx = logits.iter().copied().filter(|v| v.is_finite()).fold(f32::NEG_INFINITY, f32::max);
    if !mx.is_finite() {
        return vec![f32::NEG_INFINITY; logits.len()];
    }
    let sum: f32 = logits.iter().copied().filter(|v| v.is_finite()).map(|v| (v - mx).exp()).sum();
    let lse = mx + sum.ln();
    logits.iter().map(|&v| if v.is_finite() { v - lse } else { f32::NEG_INFINITY }).collect()
}

/// Interactive dimming protocol handler scored purely by `V(leaf)` (zero heuristics).
fn try_interactive_dimming(
    sim: &Battle,
    side: u8,
    held_ab_before: bool,
    snap_was_dimmed: bool,
    knobs: &HybridKnobs,
    log: AttackHistory,
    enemy_stat: u32,
    names: &HybridNames,
    net: &HybridNet,
    obs: &mut HybridObs,
    scratch: &mut HybridScratch,
) -> Option<(Keys, u8, Keys, Vec<(Keys, u8)>, f32)> {
    let mut probe = sim.clone();
    let r0_all = probe.dimmed_key_reads(side, DIMMED_INTERACTIVE_KEYS);
    let r0 = [
        probe.dimmed_key_reads(side, Keys::A),
        probe.dimmed_key_reads(side, Keys::B),
        probe.dimmed_key_reads(side, Keys::UP),
        probe.dimmed_key_reads(side, Keys::DOWN),
        probe.dimmed_key_reads(side, Keys::LEFT),
        probe.dimmed_key_reads(side, Keys::RIGHT),
        probe.dimmed_key_reads(side, Keys::L),
        probe.dimmed_key_reads(side, Keys::R),
    ];
    for _ in 0..2 {
        if !sim::step_battle(&mut probe, [Keys::empty(); 2]) || !probe.is_dimmed() {
            break;
        }
    }
    if probe.dimmed_key_reads(side, DIMMED_INTERACTIVE_KEYS) == r0_all {
        return None;
    }
    let reads_a = probe.dimmed_key_reads(side, Keys::A) != r0[0];
    let reads_b = probe.dimmed_key_reads(side, Keys::B) != r0[1];
    let reads_u = probe.dimmed_key_reads(side, Keys::UP) != r0[2];
    let reads_d = probe.dimmed_key_reads(side, Keys::DOWN) != r0[3];
    let reads_l = probe.dimmed_key_reads(side, Keys::LEFT) != r0[4];
    let reads_r = probe.dimmed_key_reads(side, Keys::RIGHT) != r0[5];
    let reads_lb = probe.dimmed_key_reads(side, Keys::L) != r0[6];
    let reads_rb = probe.dimmed_key_reads(side, Keys::R) != r0[7];
    let reads_dirs = reads_u || reads_d || reads_l || reads_r;

    // Case 1: Timed single-button aiming (Magnum, EraseMan, ElementMan, etc.)
    if reads_a && !reads_dirs && !reads_lb && !reads_rb {
        let aim_cap = knobs.cap.clamp(180, 260);
        let (base_leaf, base_log) = rollout_battle(sim, side, Keys::empty(), 2, Keys::empty(), Keys::empty(), knobs.k, 8, aim_cap, log);
        let base_v = eval_leaf(&base_leaf, side, names, knobs.delay, base_log, enemy_stat, net, obs, scratch);

        let step = 5u32;
        let max_steps = if knobs.candidates >= 6 { 12u32 } else { 6u32 };
        let mut future = sim.clone();
        let mut flog = log;
        let mut best_v = base_v;
        let mut best_dt: Option<u32> = None;
        let mut best_key = Keys::empty();
        let mut best_state: Option<(Battle, AttackHistory)> = None;

        for step_idx in 0..max_steps {
            if step_idx > 0 {
                let mut ok = true;
                for _ in 0..step {
                    if !sim::step_battle(&mut future, [Keys::empty(); 2]) || !future.is_dimmed() {
                        ok = false;
                        break;
                    }
                    flog.push(&future);
                }
                if !ok {
                    break;
                }
            }
            let (leaf, llog) = rollout_battle(&future, side, Keys::A | Keys::B, 2, Keys::empty(), Keys::empty(), knobs.k, 8, aim_cap, flog);
            let v = eval_leaf(&leaf, side, names, knobs.delay, llog, enemy_stat, net, obs, scratch);
            if v > best_v + 0.005 {
                best_v = v;
                best_dt = Some(step_idx * step);
                best_key = Keys::A | Keys::B;
                best_state = Some((future.clone(), flog));
            }
        }
        if let Some((ref st, st_log)) = best_state {
            let (leaf, llog) = rollout_battle(st, side, Keys::A, 2, Keys::empty(), Keys::empty(), knobs.k, 8, aim_cap, st_log);
            let va = eval_leaf(&leaf, side, names, knobs.delay, llog, enemy_stat, net, obs, scratch);
            if va > best_v + 0.005 {
                best_v = va;
                best_key = Keys::A;
            }
        } else if reads_b {
            let (leaf, llog) = rollout_battle(sim, side, Keys::B, 2, Keys::empty(), Keys::empty(), knobs.k, 8, aim_cap, log);
            let vb = eval_leaf(&leaf, side, names, knobs.delay, llog, enemy_stat, net, obs, scratch);
            if vb > best_v + 0.005 {
                best_v = vb;
                best_dt = Some(0);
                best_key = Keys::B;
            }
        }

        if let Some(dt) = best_dt
            && !best_key.is_empty()
        {
            if dt > 0 && !snap_was_dimmed {
                let wait = dt.min(knobs.delay as u32) as u8;
                return Some((Keys::empty(), wait, Keys::empty(), vec![(Keys::empty(), wait)], best_v));
            }
            let mut queue = Vec::with_capacity(3);
            if dt > 0 {
                queue.push((Keys::empty(), dt as u8));
            } else if held_ab_before {
                queue.push((Keys::empty(), 1));
            }
            queue.push((best_key, 2));
            queue.push((Keys::empty(), 2));
            let (first, first_ticks) = queue[0];
            return Some((first, first_ticks, Keys::empty(), queue, best_v));
        }
        return Some((Keys::empty(), 20, Keys::empty(), vec![(Keys::empty(), 20)], base_v));
    }

    // Case 2: Directional / multi-step command discovery scored by V(leaf).
    let dim_cap = knobs.cap.max(360);
    let (base_leaf, base_log) = rollout_battle(sim, side, Keys::empty(), 2, Keys::empty(), Keys::empty(), knobs.k, 8, dim_cap, log);
    let mut best_v = eval_leaf(&base_leaf, side, names, knobs.delay, base_log, enemy_stat, net, obs, scratch);
    let mut seqs: Vec<Vec<(Keys, u8)>> = Vec::new();
    for (rd, dir) in [(reads_u, Keys::UP), (reads_d, Keys::DOWN), (reads_l, Keys::LEFT), (reads_r, Keys::RIGHT)] {
        if rd {
            seqs.push(vec![(dir, 32)]);
            seqs.push(vec![(Keys::B | dir, 8)]);
            if reads_a {
                seqs.push(vec![(Keys::A | dir, 4)]);
            }
        }
    }
    if reads_a {
        seqs.push(vec![(Keys::A, 2)]);
        seqs.push(vec![(Keys::A | Keys::B, 2)]);
    }
    if reads_b {
        seqs.push(vec![(Keys::B, 4)]);
    }
    if reads_lb {
        seqs.push(vec![(Keys::L, 2)]);
    }
    if reads_rb {
        seqs.push(vec![(Keys::R, 2)]);
    }
    if knobs.candidates >= 4 {
        for seq in protocol::discover_dimmed_commands(sim, side) {
            if !seqs.contains(&seq) {
                seqs.push(seq);
            }
        }
    }
    let mut best_seq: Option<Vec<(Keys, u8)>> = None;
    for seq in seqs {
        let (leaf, llog) = rollout_sequence(sim, side, &seq, Keys::empty(), Keys::empty(), knobs.k, 8, dim_cap, log);
        let v = eval_leaf(&leaf, side, names, knobs.delay, llog, enemy_stat, net, obs, scratch);
        if v > best_v + 0.005 {
            best_v = v;
            best_seq = Some(seq);
        }
    }
    if let Some(mut seq) = best_seq {
        let (first, first_ticks) = seq[0];
        seq.push((Keys::empty(), 2));
        return Some((first, first_ticks, Keys::empty(), seq, best_v));
    }
    Some((Keys::empty(), knobs.k as u8, Keys::empty(), Vec::new(), best_v))
}

/// Execute one fair delayed hybrid fight decision.
pub fn decide_fight(
    mut ctx: HybridFightCtx,
    names: &HybridNames,
    net: &HybridNet,
    obs: &mut HybridObs,
    scratch: &mut HybridScratch,
) -> HybridFightDecision {
    let mut rng = SplitMix64::new(ctx.luck ^ 0xA1_B2C3_D4E5);
    let side = ctx.side;
    let other = side ^ 1;
    let knobs = &ctx.knobs;

    // 1. Fair sanitized delayed snapshot + replay our own recorded inputs.
    // Hold opponent's publicly visible B-charge during replay so we never hallucinate
    // a phantom opponent charge-shot release on tick 0!
    let mut sim = sim::sanitize_battle(&ctx.snap, side, rng.next_u64());
    let opp_replay_hold = sim::opp_visible_hold(&sim, side);
    let mut log = ctx.attack_log;
    for &held in &ctx.past_inputs {
        let mut both = [Keys::empty(); 2];
        both[side as usize] = held;
        both[other as usize] = opp_replay_hold;
        if !sim::step_battle(&mut sim, both) {
            break;
        }
        log.push(&sim);
        if !sim::fight_runs(&sim) {
            break;
        }
    }

    let can_b_charge = sim::navi_ref(&sim, side)
        .and_then(|r| sim.objects.get(r).actor)
        .is_some_and(|aid| {
            let a = sim.actors.get(aid);
            !a.status.contains(nettai_battle::actor::ActorStatus::NO_CHARGE)
                && (a.charge_shot.is_some() || a.b_charge_time.is_some())
        });
    let keep_b = ctx.past_inputs.last().copied().unwrap_or(Keys::empty()) & Keys::B;
    let keep_a = ctx.past_inputs.last().copied().unwrap_or(Keys::empty()) & Keys::A;
    let charging_a = keep_a.contains(Keys::A) && sim::a_chargeable(&sim, side);
    let keep_hold = if charging_a {
        Keys::A
    } else if can_b_charge {
        keep_b
    } else {
        Keys::empty()
    };
    let stand_action = act::fight_action(keep_hold) as usize;
    let fallback_pi = {
        let mut p = [0.0f32; spec::FIGHT_ACTIONS];
        p[stand_action] = 1.0;
        p
    };

    if !sim::fight_runs(&sim) || sim::navi_ref(&sim, side).is_none() {
        return HybridFightDecision {
            action: stand_action,
            first: keep_b,
            after: keep_b,
            first_ticks: knobs.k as u8,
            cmd_queue: Vec::new(),
            cmd_dimmed_only: false,
            pi_search: fallback_pi,
            v_search: 0.0,
            protocol_cache: ctx.protocol_cache,
        };
    }

    // 2. Dimming: exact interactive protocol OR dimming counter cut-in scored purely by V(leaf).
    if sim.is_dimmed() {
        if knobs.candidates > 0 {
            let held_ab = ctx.past_inputs.last().is_some_and(|k| k.intersects(Keys::A | Keys::B));
            if let Some((first, first_ticks, after, cmd_queue, v)) = try_interactive_dimming(
                &sim,
                side,
                held_ab,
                ctx.snap.is_dimmed(),
                knobs,
                log,
                ctx.enemy_stationary_ticks,
                names,
                net,
                obs,
                scratch,
            ) {
                let a = act::fight_action(first) as usize;
                let mut pi = [0.0f32; spec::FIGHT_ACTIONS];
                pi[a] = 1.0;
                return HybridFightDecision {
                    action: a,
                    first,
                    after,
                    first_ticks,
                    cmd_queue,
                    cmd_dimmed_only: true,
                    pi_search: pi,
                    v_search: v,
                    protocol_cache: ctx.protocol_cache,
                };
            }
            // Counter cut-in check via V(leaf).
            let can_cut = matches!(sim.dimming[side as usize].state, DimmingState::Idle | DimmingState::Waiting)
                && !sim.dimming[other as usize].no_cut_in
                && sim.dimming[other as usize].state == DimmingState::ShowingName
                && sim.hands[side as usize]
                    .next_chip()
                    .is_some_and(|c| sim.content.chip(c).flags.contains(ChipFlags::DIMMING));
            if can_cut {
                let cut_cap = knobs.cap.max(760);
                let (b_leaf, b_log) = rollout_battle(&sim, side, keep_b, 2, keep_b, Keys::empty(), knobs.k, 20, cut_cap, log);
                let v_base = eval_leaf(&b_leaf, side, names, knobs.delay, b_log, ctx.enemy_stationary_ticks, net, obs, scratch);
                let (c_leaf, c_log) = rollout_battle(&sim, side, Keys::A | keep_b, 2, keep_b, Keys::empty(), knobs.k, 24, cut_cap, log);
                let v_cut = eval_leaf(&c_leaf, side, names, knobs.delay, c_log, ctx.enemy_stationary_ticks, net, obs, scratch);
                let cut_action = act::fight_action(Keys::A | keep_b) as usize;
                let mut q = [f32::NEG_INFINITY; spec::FIGHT_ACTIONS];
                q[stand_action] = v_base;
                q[cut_action] = v_cut;
                let pi_v = softmax_probs(&q, ctx.search_temp);
                let mut pi = [0.0f32; spec::FIGHT_ACTIONS];
                pi.copy_from_slice(&pi_v);
                if !c_leaf.is_dimmed() && v_cut > v_base + 0.01 {
                    return HybridFightDecision {
                        action: cut_action,
                        first: Keys::A | keep_b,
                        after: keep_b,
                        first_ticks: 2,
                        cmd_queue: Vec::new(),
                        cmd_dimmed_only: false,
                        pi_search: pi,
                        v_search: v_cut,
                        protocol_cache: ctx.protocol_cache,
                    };
                }
                return HybridFightDecision {
                    action: stand_action,
                    first: keep_b | keep_a,
                    after: keep_b | keep_a,
                    first_ticks: knobs.k as u8,
                    cmd_queue: Vec::new(),
                    cmd_dimmed_only: false,
                    pi_search: pi,
                    v_search: v_base,
                    protocol_cache: ctx.protocol_cache,
                };
            }
        }
        // Passive wait while dimmed.
        let root_extra = HybridExtra {
            delay: knobs.delay,
            log,
            enemy_stationary_ticks: ctx.enemy_stationary_ticks,
            own_stationary_ticks: ctx.own_stationary_ticks,
            memory: ctx.memory,
            ..HybridExtra::default()
        };
        observe::encode(&sim, side, names, &root_extra, obs);
        let root_out = net.forward(obs, HybridHeads::Value, scratch);
        return HybridFightDecision {
            action: stand_action,
            first: keep_b | keep_a,
            after: keep_b | keep_a,
            first_ticks: knobs.k as u8,
            cmd_queue: Vec::new(),
            cmd_dimmed_only: false,
            pi_search: fallback_pi,
            v_search: root_out.value,
            protocol_cache: ctx.protocol_cache,
        };
    }

    // 3. Normal fight: root NN pass -> (V_root, fight prior, opponent action predictor).
    let root_extra = HybridExtra {
        delay: knobs.delay,
        log,
        enemy_stationary_ticks: ctx.enemy_stationary_ticks,
        own_stationary_ticks: ctx.own_stationary_ticks,
        memory: ctx.memory,
        ..HybridExtra::default()
    };
    observe::encode(&sim, side, names, &root_extra, obs);
    let root = net.forward(obs, HybridHeads::FightRoot, scratch);
    let fight_logits = root.fight.unwrap();
    let opp_logits = root.opp.unwrap();

    // Easy / pure-policy mode (zero rollouts).
    if knobs.candidates == 0 {
        let a = choose(&fight_logits, knobs.temperature, knobs.epsilon, knobs.greedy, &mut rng).unwrap_or(stand_action);
        let held = act::fight_buttons(a as i32);
        let pi_v = softmax_probs(&fight_logits, knobs.temperature);
        let mut pi = [0.0f32; spec::FIGHT_ACTIONS];
        pi.copy_from_slice(&pi_v);
        return HybridFightDecision {
            action: a,
            first: held,
            after: held & (Keys::B | Keys::A),
            first_ticks: knobs.k as u8,
            cmd_queue: Vec::new(),
            cmd_dimmed_only: false,
            pi_search: pi,
            v_search: root.value,
            protocol_cache: ctx.protocol_cache,
        };
    }

    // 4. Build opponent rollout branches from `opp_logits`:
    //    - Primary branch is always stationary (`Keys::empty()`) so 2-ply/3-ply never misses stationary
    //      targets and never triggers phantom held-B rapid-fire loops.
    //    - When `opp_branches >= 2`, add a secondary movement-only branch from `opp_logits` (summing
    //      probabilities across button combos for each cardinal direction) whenever `p_dir >= 0.25`.
    let opp_branches: Vec<(Keys, f32)> = if knobs.opp_branches < 2 {
        vec![(Keys::empty(), 1.0)]
    } else {
        let opp_probs = softmax_probs(&opp_logits, 1.0);
        let dirs = [Keys::UP, Keys::DOWN, Keys::LEFT, Keys::RIGHT];
        let mut dir_p = [0.0f32; 4];
        for (a, &p) in opp_probs.iter().enumerate() {
            let k = act::fight_buttons(a as i32);
            for (di, &d) in dirs.iter().enumerate() {
                if k.contains(d) {
                    dir_p[di] += p;
                }
            }
        }
        let (best_di, &best_p) = dir_p.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap();
        if best_p >= 0.25 {
            let w1 = best_p.min(0.45);
            vec![(Keys::empty(), 1.0 - w1), (dirs[best_di], w1)]
        } else {
            vec![(Keys::empty(), 1.0)]
        }
    };

    // 5. Select top-K candidate fight actions from `fight_logits` (+ stand + A if holding chip).
    let log_pi = log_softmax(&fight_logits);
    let mut order: Vec<usize> = (0..spec::FIGHT_ACTIONS).collect();
    order.sort_by(|&a, &b| fight_logits[b].total_cmp(&fight_logits[a]).then(a.cmp(&b)));
    let mut cands: Vec<usize> = order.iter().copied().take(knobs.candidates).collect();
    if !cands.contains(&stand_action) {
        cands.push(stand_action);
    }
    if sim.hands[side as usize].remaining() > 0 {
        let fire_a = act::fight_action(Keys::A | keep_b) as usize;
        if !cands.contains(&fire_a) {
            cands.push(fire_a);
        }
    }
    let (b_full, a_full) = sim::navi_ref(&sim, side)
        .and_then(|r| sim.objects.get(r).actor)
        .map_or((false, false), |aid| {
            let a = sim.actors.get(aid);
            // Engine convention (input.rs): charge_source == 2 is B-charge, charge_source == 1 is A-charge.
            (a.charge_level >= 2 && a.charge_source == 2, a.charge_level >= 2 && a.charge_source == 1)
        });
    // Always let V(leaf) consider releasing A when A-charge is full (avoid force-aborting mid-charge!).
    if charging_a && a_full {
        let release_a = act::fight_action(keep_b) as usize;
        if !cands.contains(&release_a) {
            cands.push(release_a);
        }
    }
    // Always let V(leaf) consider releasing a FULL B-charge (action 0), releasing a stuck B when
    // `!can_b_charge` (e.g. Beast Out / NO_CHARGE forms that need a rising edge to rapid-fire!),
    // or pressing B (action 1). Never force-inject action 0 mid-B-charge!
    if keep_b.contains(Keys::B) && (b_full || !can_b_charge) && !cands.contains(&0) {
        cands.push(0);
    } else if !keep_b.contains(Keys::B) && !cands.contains(&1) {
        cands.push(1);
    }
    // On Hard (candidates >= 6), never prune away a cardinal dodge/step or B+Back special
    // before V(leaf) gets to roll it out. (`LEFT` is always Back for both sides!)
    if knobs.candidates >= 6 {
        for dir in [Keys::UP, Keys::DOWN, Keys::LEFT, Keys::RIGHT] {
            let ma = act::fight_action(dir | keep_hold) as usize;
            if !cands.contains(&ma) {
                cands.push(ma);
            }
        }
        let back_b = act::fight_action(Keys::LEFT | Keys::B) as usize;
        if !cands.contains(&back_b) {
            cands.push(back_b);
        }
    }

    let mut q_scores = [f32::NEG_INFINITY; spec::FIGHT_ACTIONS];
    let mut best_v_per_a = [f32::NEG_INFINITY; spec::FIGHT_ACTIONS];
    let mut primary_v = [f32::NEG_INFINITY; spec::FIGHT_ACTIONS];
    let mut best_v_only = f32::NEG_INFINITY;

    // Pass 1: evaluate all K candidates against primary opponent branch (caching leaves for stand +
    // pure state-changing actions so §6c does zero duplicate rollouts!).
    const HP_ALPHA: f32 = 0.60;
    const HP_CLAMP: f32 = 0.035;
    let mut cached_leaves: [Option<(Battle, AttackHistory)>; spec::FIGHT_ACTIONS] = std::array::from_fn(|_| None);
    let (opp0, wt0) = opp_branches[0];
    let action_plan = |a: usize| -> (Keys, u32, Keys) {
        let h = act::fight_buttons(a as i32);
        if charging_a {
            let after = if h.contains(Keys::A) { Keys::A } else if can_b_charge { h & Keys::B } else { Keys::empty() };
            (h, knobs.k, after)
        } else if !can_b_charge && h.contains(Keys::B) {
            // Non-B-chargeable form (e.g. Beast Out / NO_CHARGE): crisp 2-tick rising-edge tap so
            // `B` releases before the next `k`-tick decision and rapid-fire buster can re-trigger!
            (h, 2, Keys::empty())
        } else {
            (h, knobs.k, if can_b_charge { h & Keys::B } else { Keys::empty() })
        }
    };
    let dir_mask = Keys::UP | Keys::DOWN | Keys::LEFT | Keys::RIGHT;
    for &a in &cands {
        let (held, fticks, after) = action_plan(a);
        let pure_action = !held.intersects(dir_mask) || held == (Keys::LEFT | Keys::B);
        let want_cache = knobs.candidates >= 6
            && (a == stand_action
                || (pure_action
                    && (held.contains(Keys::A)
                        || (keep_b.contains(Keys::B) && !held.contains(Keys::B) && (b_full || !can_b_charge))
                        || held == (Keys::LEFT | Keys::B))));
        let v0 = rollout_and_eval_attack_delayed_leaf(
            &sim,
            side,
            held,
            fticks,
            after,
            opp0,
            0,
            knobs,
            knobs.horizon,
            log,
            ctx.enemy_stationary_ticks,
            names,
            net,
            obs,
            scratch,
            if want_cache { Some(&mut cached_leaves[a]) } else { None },
        );
        primary_v[a] = v0;
        best_v_per_a[a] = v0;
        q_scores[a] = v0 + knobs.prior * log_pi[a];
        best_v_only = best_v_only.max(v0);
    }

    // Pass 2: refine only the top-3 candidates against secondary opponent branch (prunes wasted rollouts).
    if opp_branches.len() >= 2 {
        let (opp1, wt1) = opp_branches[1];
        let mut top3 = cands.clone();
        top3.sort_by(|&a, &b| q_scores[b].total_cmp(&q_scores[a]));
        for &a in top3.iter().take(3) {
            let (held, fticks, after) = action_plan(a);
            let v1 = rollout_and_eval_attack(&sim, side, held, fticks, after, opp1, knobs, knobs.horizon, log, ctx.enemy_stationary_ticks, names, net, obs, scratch);
            let ev = wt0 * primary_v[a] + wt1 * v1;
            best_v_per_a[a] = ev;
            q_scores[a] = ev + knobs.prior * log_pi[a];
            best_v_only = best_v_only.max(ev);
        }
    }

    // 6. Deduplicated shortest-path BFS lookahead over reachable walkable panels (`dist = 1..=3`),
    // discovering exact multi-step chip/charge-shot alignments (and 2-3 step threat escapes when
    // every 1-ply action takes damage) purely via V(leaf) with temporal discounting (`0.96`, `0.92`, `0.88`).
    if knobs.two_ply
        && sim::navi_idle(&sim, side)
        && let Some(start_panel) = sim::navi_panel(&sim, side)
    {
        let root_v = eval_leaf(&sim, side, names, knobs.delay, log, ctx.enemy_stationary_ticks, net, obs, scratch);
        let under_threat = best_v_only < root_v - 0.01;
        let has_chip = sim.hands[side as usize].remaining() > 0;
        let b_mid_or_full = keep_b.contains(Keys::B)
            && sim::navi_ref(&sim, side)
                .and_then(|r| sim.objects.get(r).actor)
                .is_some_and(|aid| {
                    let a = sim.actors.get(aid);
                    a.charge_source == 2 && a.charge_level >= 1
                });
        let ready_a = charging_a;
        if has_chip || b_mid_or_full || ready_a || under_threat {
            let max_dist: u8 = if knobs.candidates >= 6 { 3 } else { 1 };
            let me = side as usize;
            let other_idx = other as usize;
            let opp0_hold = opp0 & (Keys::B | Keys::A);
            let mut visited = [[false; 4]; 7];
            if (start_panel.x as usize) < 7 && (start_panel.y as usize) < 4 {
                visited[start_panel.x as usize][start_panel.y as usize] = true;
            }
            let mut queue: std::collections::VecDeque<(Keys, u8, Battle, AttackHistory)> = std::collections::VecDeque::with_capacity(10);
            queue.push_back((Keys::empty(), 0, sim.clone(), log));

            while let Some((first_dir, dist, cur, cur_log)) = queue.pop_front() {
                if dist >= max_dist {
                    continue;
                }
                // Only expand dist 2 -> 3 when no hit (or safe escape under threat) was found yet.
                if dist >= 2 {
                    if under_threat {
                        if best_v_only >= root_v - 0.005 {
                            continue;
                        }
                    } else if best_v_only > primary_v[stand_action] + 0.02 {
                        continue;
                    }
                }
                let Some(cp) = sim::navi_panel(&cur, side) else { continue };
                let air_shoe = sim::navi_status(&cur, side).contains(nettai_battle::collision::StatusFlags::AIRSHOE);
                for dir in [Keys::UP, Keys::DOWN, Keys::LEFT, Keys::RIGHT] {
                    let Some((nx, ny)) = sim::stepped_pos(side, cp, dir) else { continue };
                    if (nx as usize) >= 7 || (ny as usize) >= 4 || visited[nx as usize][ny as usize] {
                        continue;
                    }
                    if !sim::walkable_panel(&cur, side, nx, ny, air_shoe) {
                        continue;
                    }
                    let step_keys = dir | keep_hold;
                    let mut mid = cur.clone();
                    let mut mid_log = cur_log;
                    let mut moved = false;
                    let mut t = 0u32;
                    while t < 14 {
                        let mut press = [Keys::empty(); 2];
                        press[me] = if t < knobs.k { step_keys } else { keep_hold };
                        press[other_idx] = if dist == 0 && t < knobs.k { opp0 } else { opp0_hold };
                        if !sim::step_battle(&mut mid, press) {
                            break;
                        }
                        mid_log.push(&mid);
                        t += 1;
                        if mid.round_end().is_some() || !sim::fight_runs(&mid) || mid.is_dimmed() {
                            moved = false;
                            break;
                        }
                        if sim::navi_panel(&mid, side) != Some(cp) {
                            moved = true;
                        }
                        if moved && sim::navi_idle(&mid, side) {
                            break;
                        }
                    }
                    if !moved || !sim::navi_idle(&mid, side) {
                        continue;
                    }
                    let Some(mp) = sim::navi_panel(&mid, side) else { continue };
                    if (mp.x as usize) >= 7 || (mp.y as usize) >= 4 || visited[mp.x as usize][mp.y as usize] {
                        continue;
                    }
                    visited[mp.x as usize][mp.y as usize] = true;

                    let fdir = if dist == 0 { dir } else { first_dir };
                    let ndist = dist + 1;
                    let move_a = act::fight_action(fdir | keep_hold) as usize;
                    let (mid_b_full, mid_a_full) = sim::navi_ref(&mid, side)
                        .and_then(|r| mid.objects.get(r).actor)
                        .map_or((false, false), |aid| {
                            let a = mid.actors.get(aid);
                            (a.charge_level >= 2 && a.charge_source == 2, a.charge_level >= 2 && a.charge_source == 1)
                        });
                    let mut follow_keys_list = [Keys::empty(); 3];
                    let mut n_follow = 0usize;
                    if under_threat && ndist >= 2 {
                        follow_keys_list[n_follow] = keep_hold;
                        n_follow += 1;
                    }
                    if charging_a && mid_a_full {
                        follow_keys_list[n_follow] = keep_b;
                        n_follow += 1;
                    } else {
                        if has_chip && !charging_a && mid.hands[side as usize].remaining() > 0 {
                            follow_keys_list[n_follow] = Keys::A | keep_b;
                            n_follow += 1;
                        }
                        if keep_b.contains(Keys::B) && mid_b_full {
                            follow_keys_list[n_follow] = Keys::empty();
                            n_follow += 1;
                        }
                    }
                    let follow_horizon = knobs.horizon.saturating_sub(4 * ndist as u32).max(24);
                    let gamma = match ndist {
                        1 => 0.96,
                        2 => 0.92,
                        _ => 0.88,
                    };
                    for &follow_keys in &follow_keys_list[..n_follow] {
                        let v_step = rollout_and_eval_attack(
                            &mid,
                            side,
                            follow_keys,
                            knobs.k,
                            follow_keys & Keys::B,
                            opp0_hold,
                            knobs,
                            follow_horizon,
                            mid_log,
                            ctx.enemy_stationary_ticks,
                            names,
                            net,
                            obs,
                            scratch,
                        );
                        let vd = if v_step > primary_v[move_a] {
                            primary_v[move_a] + gamma * (v_step - primary_v[move_a])
                        } else {
                            v_step
                        };
                        let qd = vd + knobs.prior * log_pi[move_a];
                        if qd > q_scores[move_a] {
                            best_v_per_a[move_a] = vd;
                            q_scores[move_a] = qd;
                            best_v_only = best_v_only.max(vd);
                        }
                    }
                    if ndist < max_dist {
                        queue.push_back((fdir, ndist, mid, mid_log));
                    }
                }
            }
        }
    }

    // 6b. Pure-simulator 2-chip combo lookahead (`A -> A` and `A -> Forward -> A`):
    // When holding >= 2 chips and chip #1 deals no direct HP damage on its own (e.g. AreaGrab,
    // PanelGrab, IceSeed, WindRack, stun/setup chips) without taking damage, roll out chip #1
    // until recovery finishes and test chip #2 immediately or after 1 forward step into any
    // newly walkable panel. Scored purely by V(leaf) with temporal discount (`0.85`), zero heuristics.
    if knobs.candidates >= 6
        && knobs.two_ply
        && !charging_a
        && sim::navi_idle(&sim, side)
        && sim.hands[side as usize].remaining() >= 2
    {
        let fire_a = act::fight_action(Keys::A | keep_b) as usize;
        let base_v = primary_v[stand_action];
        if primary_v[fire_a].is_finite()
            && primary_v[fire_a] <= base_v + 0.02
            && primary_v[fire_a] >= base_v - 0.015
        {
            let rem0 = sim.hands[side as usize].remaining();
            let own_hp0 = sim::navi_hp(&sim, side);
            let me = side as usize;
            let other_idx = other as usize;
            let opp0_hold = opp0 & (Keys::B | Keys::A);
            let mut mid = sim.clone();
            let mut mid_log = log;
            let mut undimmed = 0u32;
            let mut t = 0u32;
            let mut ready_for_c2 = false;
            while undimmed < 44 && t < 320 {
                let mut press = [Keys::empty(); 2];
                press[me] = if t < knobs.k { Keys::A | keep_b } else { keep_b };
                press[other_idx] = if t < knobs.k { opp0 } else { opp0_hold };
                if !sim::step_battle(&mut mid, press) {
                    break;
                }
                mid_log.push(&mid);
                t += 1;
                if !mid.is_dimmed() {
                    undimmed += 1;
                }
                if mid.round_end().is_some() || !sim::fight_runs(&mid) {
                    break;
                }
                if mid.hands[me].remaining() < rem0 && !mid.is_dimmed() && sim::navi_idle(&mid, side) {
                    ready_for_c2 = true;
                    break;
                }
            }
            if ready_for_c2 && mid.hands[me].remaining() > 0 && sim::navi_hp(&mid, side) >= own_hp0 {
                let follow_h = knobs.horizon.saturating_sub(12).max(28);
                let mut best_c2 = rollout_and_eval_attack(
                    &mid,
                    side,
                    Keys::A | keep_b,
                    knobs.k,
                    keep_b,
                    opp0_hold,
                    knobs,
                    follow_h,
                    mid_log,
                    ctx.enemy_stationary_ticks,
                    names,
                    net,
                    obs,
                    scratch,
                );
                if let Some(mp) = sim::navi_panel(&mid, side) {
                    let air_shoe = sim::navi_status(&mid, side).contains(nettai_battle::collision::StatusFlags::AIRSHOE);
                    if let Some((nx, ny)) = sim::stepped_pos(side, mp, Keys::RIGHT)
                        && sim::walkable_panel(&mid, side, nx, ny, air_shoe)
                    {
                        let mut mid2 = mid.clone();
                        let mut mid2_log = mid_log;
                        let mut moved = false;
                        for st in 0..14u32 {
                            let mut press = [Keys::empty(); 2];
                            press[me] = if st < knobs.k { Keys::RIGHT | keep_b } else { keep_b };
                            press[other_idx] = opp0_hold;
                            if !sim::step_battle(&mut mid2, press) {
                                break;
                            }
                            mid2_log.push(&mid2);
                            if mid2.round_end().is_some() || !sim::fight_runs(&mid2) || mid2.is_dimmed() {
                                moved = false;
                                break;
                            }
                            if sim::navi_panel(&mid2, side) != Some(mp) {
                                moved = true;
                            }
                            if moved && sim::navi_idle(&mid2, side) {
                                break;
                            }
                        }
                        if moved && sim::navi_idle(&mid2, side) {
                            let v_fwd = rollout_and_eval_attack(
                                &mid2,
                                side,
                                Keys::A | keep_b,
                                knobs.k,
                                keep_b,
                                opp0_hold,
                                knobs,
                                follow_h.saturating_sub(4).max(24),
                                mid2_log,
                                ctx.enemy_stationary_ticks,
                                names,
                                net,
                                obs,
                                scratch,
                            );
                            best_c2 = best_c2.max(v_fwd);
                        }
                    }
                }
                if best_c2 > base_v + 0.06 {
                    let vd = base_v + 0.85 * (best_c2 - base_v);
                    let qd = vd + knobs.prior * log_pi[fire_a];
                    if qd > q_scores[fire_a] {
                        best_v_per_a[fire_a] = vd;
                        q_scores[fire_a] = qd;
                        best_v_only = best_v_only.max(vd);
                    }
                }
            }
        }
    }

    // 6d. Pure-simulator Wait-Out-Invuln guard (zero heuristics):
    // ONLY fires when the visibly observed opponent is flashing/invulnerable (`FLASHING | INVULNERABLE`),
    // no immediate HP hit exists (`best_v_only <= stand_v + 0.02`), AND the current top action would
    // actually fire a chip (`fire_a`) or release a full B-charge (`rel_b`) into invuln frames.
    // Steps forward up to 36 undimmed ticks until visible invulnerability clears and tests firing then:
    // if waiting deals strictly more HP damage than firing immediately, penalizes ONLY that specific
    // wasted attack action (`-0.025`) — NEVER boosting `stand_action`, so movement/repositioning/dodging
    // remain completely unobstructed!
    let stand_v = primary_v[stand_action];
    if knobs.candidates >= 6
        && sim::navi_idle(&sim, side)
        && best_v_only <= stand_v + 0.02
    {
        let fire_a = act::fight_action(Keys::A | keep_b) as usize;
        let rel_b = act::fight_action(Keys::empty()) as usize;
        let has_chip = !charging_a && sim.hands[side as usize].remaining() > 0 && primary_v[fire_a].is_finite();
        let has_b_full = keep_b.contains(Keys::B) && b_full && primary_v[rel_b].is_finite();
        let top_a_now = (0..spec::FIGHT_ACTIONS)
            .filter(|&i| q_scores[i].is_finite())
            .max_by(|&a, &b| q_scores[a].total_cmp(&q_scores[b]).then(b.cmp(&a)));
        let about_to_fire_a = has_chip && top_a_now == Some(fire_a);
        let about_to_rel_b = has_b_full && top_a_now == Some(rel_b);
        if about_to_fire_a || about_to_rel_b {
            let invuln_flags = nettai_battle::collision::StatusFlags::FLASHING | nettai_battle::collision::StatusFlags::INVULNERABLE;
            let enemy_invuln = sim
                .player(other)
                .filter(|&r| sim.objects.is_allocated(r) && crate::observe::sees_object(&sim, side, r))
                .is_some_and(|_| sim::navi_status(&sim, other).intersects(invuln_flags));
            if enemy_invuln {
                let own_hp0 = sim::navi_hp(&sim, side);
                let me = side as usize;
                let other_idx = other as usize;
                let opp0_hold = opp0 & (Keys::B | Keys::A);
                let mut wsim = sim.clone();
                let mut wlog = log;
                let mut wait_u = 0u32;
                let mut cleared = false;
                for _ in 0..48u32 {
                    let mut press = [Keys::empty(); 2];
                    press[me] = keep_hold;
                    press[other_idx] = opp0_hold;
                    if !sim::step_battle(&mut wsim, press) {
                        break;
                    }
                    wlog.push(&wsim);
                    if wsim.round_end().is_some() || !sim::fight_runs(&wsim) || wsim.is_dimmed() {
                        break;
                    }
                    wait_u += 1;
                    if sim::navi_hp(&wsim, side) < own_hp0 {
                        break;
                    }
                    let still_inv = wsim
                        .player(other)
                        .filter(|&r| wsim.objects.is_allocated(r) && crate::observe::sees_object(&wsim, side, r))
                        .is_some_and(|_| sim::navi_status(&wsim, other).intersects(invuln_flags));
                    if !still_inv && sim::navi_idle(&wsim, side) {
                        cleared = true;
                        break;
                    }
                    if wait_u >= 36 {
                        break;
                    }
                }
                if cleared {
                    let follow_h = knobs.horizon.saturating_sub(wait_u).max(28);
                    if about_to_fire_a && wsim.hands[me].remaining() > 0 {
                        let va = rollout_and_eval_attack(
                            &wsim,
                            side,
                            Keys::A | keep_b,
                            knobs.k,
                            keep_b,
                            opp0_hold,
                            knobs,
                            follow_h,
                            wlog,
                            ctx.enemy_stationary_ticks,
                            names,
                            net,
                            obs,
                            scratch,
                        );
                        if va > stand_v + 0.04 && primary_v[fire_a] < va - 0.04 {
                            q_scores[fire_a] -= 0.025;
                        }
                    }
                    if about_to_rel_b {
                        let vb = rollout_and_eval_attack(
                            &wsim,
                            side,
                            Keys::empty(),
                            knobs.k,
                            Keys::empty(),
                            opp0_hold,
                            knobs,
                            follow_h,
                            wlog,
                            ctx.enemy_stationary_ticks,
                            names,
                            net,
                            obs,
                            scratch,
                        );
                        if vb > stand_v + 0.04 && primary_v[rel_b] < vb - 0.04 {
                            q_scores[rel_b] -= 0.025;
                        }
                    }
                }
            }
        }
    }

    // 6c. Post-BFS zero-heuristic action-only future-HP tie-breaker (`hp_delta`):
    // ONLY fires when NO real HP hit exists anywhere in 1-ply, BFS3 (`dist=1..3`), or §6b 2-chip
    // combo (`best_v_only <= stand_v + 0.015`), and ONLY compares non-movement state-changing
    // actions (`Keys::A`, full B-release, B+Back) against `stand_action` using cached Pass-1
    // leaves (zero duplicate rollouts!) and the network's own learned 300-tick future HP head.
    if knobs.candidates >= 6
        && best_v_only <= stand_v + 0.015
        && let Some((ref sleaf, slog)) = cached_leaves[stand_action]
    {
        let mut stand_hd: Option<f32> = None;
        for &a in &cands {
            if a == stand_action {
                continue;
            }
            if (best_v_per_a[a] - stand_v).abs() > 0.015 {
                continue;
            }
            let Some((ref aleaf, alog)) = cached_leaves[a] else { continue };
            let shd = *stand_hd.get_or_insert_with(|| {
                eval_hp_delta(sleaf, side, names, knobs.delay, slog, ctx.enemy_stationary_ticks, &ctx.memory, net, obs, scratch)
            });
            let ahd = eval_hp_delta(aleaf, side, names, knobs.delay, alog, ctx.enemy_stationary_ticks, &ctx.memory, net, obs, scratch);
            let bonus = (HP_ALPHA * (ahd - shd)).clamp(-HP_CLAMP, HP_CLAMP);
            q_scores[a] += bonus;
        }
    }

    // 7. Exact held-A command code check (e.g. VarSwrd / NeoVari) and B+Back special protocol
    // (Shield / Reflect / AntiDmg when B is already held, needing a 1-tick release edge) —
    // both scored purely by V(leaf) with zero heuristics.
    let mut best_cmd: Option<(Vec<(Keys, u8)>, f32, usize)> = None;
    if knobs.candidates >= 4
        && sim::navi_idle(&sim, side)
        && let Some(chip_id) = sim.hands[side as usize].next_chip()
        && !sim.content.chip(chip_id).flags.contains(ChipFlags::DIMMING)
    {
        if ctx.protocol_cache.get(chip_id).is_none() {
            let seqs = protocol::probe_held_a_commands(&sim, side);
            ctx.protocol_cache.insert(chip_id, seqs);
        }
        if let Some(seqs) = ctx.protocol_cache.get(chip_id) {
            let held_a_prev = ctx.past_inputs.last().is_some_and(|k| k.contains(Keys::A));
            let opp0 = opp_branches[0].0;
            let cmd_a = act::fight_action(Keys::A | keep_b) as usize;
            for seq in seqs {
                let mut queue: Vec<(Keys, u8)> = Vec::with_capacity(seq.len() + 3);
                if held_a_prev {
                    queue.push((Keys::empty(), 1));
                }
                queue.push((Keys::A, 2));
                for &k in seq {
                    queue.push((k, 1));
                }
                queue.push((Keys::A, 2));
                let (leaf, llog) = rollout_sequence(&sim, side, &queue, keep_b, opp0, knobs.k, knobs.horizon.max(52), knobs.cap, log);
                let v = eval_leaf(&leaf, side, names, knobs.delay, llog, ctx.enemy_stationary_ticks, net, obs, scratch);
                if best_cmd.as_ref().is_none_or(|(_, bv, _)| v > *bv) {
                    best_cmd = Some((queue, v, cmd_a));
                }
            }
        }
    }
    if knobs.candidates >= 6
        && keep_b.contains(Keys::B)
        && sim::navi_idle(&sim, side)
        && sim::navi_ref(&sim, side)
            .and_then(|r| sim.objects.get(r).actor)
            .is_some_and(|aid| {
                let a = sim.actors.get(aid);
                a.back_special.is_some() && a.back_special_cooldown == 0
            })
    {
        // Console inputs map `Keys::LEFT` to Back for both sides (the engine flips Side 1 internally).
        let queue = vec![(Keys::empty(), 1), (Keys::LEFT | Keys::B, 2)];
        let opp0 = opp_branches[0].0;
        let (leaf, llog) = rollout_sequence(&sim, side, &queue, keep_b, opp0, knobs.k, knobs.horizon, knobs.cap, log);
        let v = eval_leaf(&leaf, side, names, knobs.delay, llog, ctx.enemy_stationary_ticks, net, obs, scratch);
        if best_cmd.as_ref().is_none_or(|(_, bv, _)| v > *bv) {
            let act_idx = act::fight_action(Keys::LEFT | Keys::B) as usize;
            best_cmd = Some((queue, v, act_idx));
        }
    }

    let chosen_a = choose(&q_scores, knobs.temperature, knobs.epsilon, knobs.greedy, &mut rng).unwrap_or(stand_action);
    let chosen_q = q_scores[chosen_a];

    // Record exact executed action (`one_hot(chosen_a)`), matching `decide_screen`:
    // Positive-advantage-gated AWR (`adv > 0` on 300-tick future HP return + round outcome)
    // reinforces search-discovered moves that actually win long-term without blurring `logit_std`
    // or distilling short-sighted 52-tick stationary-opponent traps into `fight_logits`.
    let mut pi_search = [0.0f32; spec::FIGHT_ACTIONS];
    pi_search[chosen_a] = 1.0;
    let _ = best_v_per_a;

    // If an exact protocol sequence strictly beats the best base action, execute it!
    if let Some((queue, cmd_v, cmd_a)) = best_cmd
        && cmd_v > chosen_q + 0.01
    {
        let (first, first_ticks) = queue[0];
        return HybridFightDecision {
            action: cmd_a,
            first,
            after: keep_b,
            first_ticks,
            cmd_queue: queue,
            cmd_dimmed_only: false,
            pi_search,
            v_search: cmd_v,
            protocol_cache: ctx.protocol_cache,
        };
    }

    // Pure-simulator A-charge check: when the next chip is A-chargeable (Crosses / Souls /
    // Beast Out), let V(leaf) compare holding `Keys::A` until `a_full` and releasing vs tapping `A`.
    // Discount strongly (`0.72` + `0.04` margin) to reflect the ~40-tick stationary charge risk.
    if knobs.candidates >= 6
        && !charging_a
        && sim::a_chargeable(&sim, side)
        && sim::navi_idle(&sim, side)
    {
        let root_v = eval_leaf(&sim, side, names, knobs.delay, log, ctx.enemy_stationary_ticks, net, obs, scratch);
        if primary_v[stand_action] >= root_v - 0.01 {
            let (leaf, llog) = rollout_battle(&sim, side, Keys::A, knobs.k, Keys::A, opp0, knobs.k, knobs.horizon, knobs.cap, log);
            let v_ac = eval_leaf(&leaf, side, names, knobs.delay, llog, ctx.enemy_stationary_ticks, net, obs, scratch);
            let base_v = primary_v[stand_action];
            let vd_ac = if v_ac > base_v { base_v + 0.72 * (v_ac - base_v) } else { v_ac };
            let ac_act = act::fight_action(Keys::A) as usize;
            let q_ac = vd_ac + knobs.prior * log_pi[ac_act];
            if q_ac > chosen_q + 0.04 {
                let mut pi_ac = [0.0f32; spec::FIGHT_ACTIONS];
                pi_ac[ac_act] = 1.0;
                return HybridFightDecision {
                    action: ac_act,
                    first: Keys::A,
                    after: Keys::A,
                    first_ticks: knobs.k as u8,
                    cmd_queue: Vec::new(),
                    cmd_dimmed_only: false,
                    pi_search: pi_ac,
                    v_search: vd_ac,
                    protocol_cache: ctx.protocol_cache,
                };
            }
        }
    }

    let (held, fticks, after) = action_plan(chosen_a);
    HybridFightDecision {
        action: chosen_a,
        first: held,
        after,
        first_ticks: fticks as u8,
        cmd_queue: Vec::new(),
        cmd_dimmed_only: false,
        pi_search,
        v_search: if best_v_only.is_finite() { best_v_only } else { root.value },
        protocol_cache: ctx.protocol_cache,
    }
}

/// Step a cloned battle after applying a direct `ScreenChoice` on `side`.
/// If `choice == ScreenChoice::Ok`, also sends `Ok` for the sanitized opponent and steps
/// until fight start (up to 60 ticks) so `V(after)` evaluates the built hand/PA/form!
pub(crate) fn preview_screen_choice(b: &Battle, side: u8, choice: ScreenChoice, luck: u64) -> Battle {
    let mut c = sim::sanitize_battle(b, side, luck);
    let other = (side ^ 1) as usize;
    if matches!(choice, ScreenChoice::Ok) {
        // `sanitize_battle` cleared the opponent's hidden screen; mark the sanitized opponent
        // as having confirmed an empty custom screen (reading zero hidden opponent info!) so
        // the battle engine cleanly exits `mode::CUSTOM` into `mode::FIGHTING` with our built hand/form!
        c.custom.sides[other].in_custom = false;
        c.custom.sides[other].selecting = false;
        c.custom.sides[other].built = Some((None, nettai_battle::transform::TransformRequest::NONE));
        c.custom.sides[other].sent = Some(nettai_battle::custom::Sent {
            result: nettai_battle::battle::CustomResult {
                hand: None,
                navi_stats: c.stats[other],
                transform: nettai_battle::transform::TransformRequest::NONE,
            },
            sent_at: 0,
            arrives: 0,
        });
    }
    let mut both = [PlayerTick::default(); 2];
    both[side as usize] = PlayerTick::default().with_choice(Some(choice));
    let _ = sim::step_ticks(&mut c, both);
    let max_wait = if matches!(choice, ScreenChoice::Ok) { 420 } else { 40 };
    for _ in 0..max_wait {
        if matches!(choice, ScreenChoice::Ok) {
            if sim::fight_runs(&c) {
                break;
            }
            let mut ticks = [PlayerTick::default(); 2];
            if c.round.mode == mode::CUSTOM
                && c.custom.sides[side as usize].screen.is_some_and(|scr| scr.phase == Phase::Choosing)
            {
                ticks[side as usize] = PlayerTick::default().with_choice(Some(ScreenChoice::Ok));
            }
            if !sim::step_ticks(&mut c, ticks) {
                break;
            }
        } else {
            let ready = c.custom.sides[side as usize]
                .screen
                .is_some_and(|s| s.phase == Phase::Choosing && !s.fade.active());
            if ready || c.round.mode != mode::CUSTOM {
                break;
            }
            if !sim::step_ticks(&mut c, [PlayerTick::default(); 2]) {
                break;
            }
        }
    }
    c
}

/// Greedily complete a custom screen (after an initial choice) to `OK -> mode::FIGHTING`
/// using `net`'s own screen policy so every candidate hand is evaluated in the exact same
/// post-screen fight-start distribution (zero heuristics!).
#[allow(clippy::too_many_arguments)]
pub(crate) fn complete_screen_to_fight(
    mut cur: Battle,
    side: u8,
    extra: &HybridExtra,
    knobs: &HybridKnobs,
    rng: &mut SplitMix64,
    names: &HybridNames,
    net: &HybridNet,
    obs: &mut HybridObs,
    scratch: &mut HybridScratch,
) -> Battle {
    let max_dec = net.screen_decisions();
    let mut ref_s = extra.refused_slots;
    let mut ref_f = extra.refused_forms;
    let mut dec_count = extra.screen_decisions + 1;
    for _ in 0..12 {
        if cur.round.mode != mode::CUSTOM {
            break;
        }
        let Some(cur_scr) = cur.custom.sides[side as usize].screen.filter(|s| s.phase == Phase::Choosing) else {
            break;
        };
        let only_ok = dec_count >= max_dec;
        let cur_legal = legal_screen_actions(&cur, side, ref_s, ref_f, only_ok);
        if !cur_legal.iter().any(|&v| v) {
            break;
        }
        let cur_extra = HybridExtra {
            delay: knobs.delay,
            log: extra.log,
            refused_slots: ref_s,
            refused_forms: ref_f,
            screen_decisions: dec_count,
            only_ok,
            button_effects: probe_screen_buttons(&cur, side),
            enemy_stationary_ticks: extra.enemy_stationary_ticks,
            own_stationary_ticks: extra.own_stationary_ticks,
            memory: extra.memory,
        };
        observe::encode(&cur, side, names, &cur_extra, obs);
        let step_out = net.forward(obs, HybridHeads::Screen, scratch);
        let mut step_logits = step_out.screen.unwrap();
        for i in 0..spec::SCREEN_ACTIONS {
            if !cur_legal[i] {
                step_logits[i] = f32::NEG_INFINITY;
            }
        }
        let Some(next_a) = step_logits
            .iter()
            .enumerate()
            .filter(|(_, l)| l.is_finite())
            .max_by(|(_, a), (_, b)| a.total_cmp(b))
            .map(|(i, _)| i)
        else {
            break;
        };
        let prev_sel = cur_scr.selected;
        let prev_form = cur_scr.form;
        let prev_trade = cur_scr.trade.is_some();
        let prev_att: u16 = cur_scr
            .slots
            .iter()
            .enumerate()
            .fold(0u16, |m, (i, sl)| if sl.attached.is_some() { m | (1 << i) } else { m });
        let next_choice = action_to_screen_choice(next_a, &cur_scr);
        cur = preview_screen_choice(&cur, side, next_choice, rng.next_u64());
        dec_count = dec_count.saturating_add(1);
        if cur.round.mode == mode::CUSTOM
            && let Some(after_scr) = cur.custom.sides[side as usize].screen.filter(|s| s.phase == Phase::Choosing)
        {
            let after_att: u16 = after_scr
                .slots
                .iter()
                .enumerate()
                .fold(0u16, |m, (i, sl)| if sl.attached.is_some() { m | (1 << i) } else { m });
            if after_scr.selected == prev_sel
                && after_scr.form == prev_form
                && after_scr.trade.is_some() == prev_trade
                && after_att == prev_att
            {
                if next_a < SLOTS {
                    ref_s |= 1 << next_a;
                } else if next_a - SLOTS < spec::FORM_ENTRIES {
                    ref_f |= 1 << (next_a - SLOTS);
                }
            }
        }
    }
    if cur.round.mode == mode::CUSTOM {
        cur = preview_screen_choice(&cur, side, ScreenChoice::Ok, rng.next_u64());
    }
    cur
}

/// Execute one direct custom-screen decision using the Hybrid Network (+ optional complete-hand search).
#[allow(clippy::too_many_arguments)]
pub fn decide_screen(
    b: &Battle,
    side: u8,
    extra: &HybridExtra,
    knobs: &HybridKnobs,
    search_temp: f32,
    luck: u64,
    names: &HybridNames,
    net: &HybridNet,
    obs: &mut HybridObs,
    scratch: &mut HybridScratch,
) -> Option<HybridScreenDecision> {
    let screen = b.custom.sides[side as usize].screen.as_ref().filter(|s| b.round.mode == mode::CUSTOM && s.phase == Phase::Choosing)?;
    let legal = legal_screen_actions(b, side, extra.refused_slots, extra.refused_forms, extra.only_ok);
    if !legal.iter().any(|&v| v) {
        return None;
    }

    observe::encode(b, side, names, extra, obs);
    let out = net.forward(obs, HybridHeads::Screen, scratch);
    let mut logits = out.screen.unwrap();
    for i in 0..spec::SCREEN_ACTIONS {
        if !legal[i] {
            logits[i] = f32::NEG_INFINITY;
        }
    }

    let mut rng = SplitMix64::new(luck ^ 0x5C8E_E170);
    let legal_count = legal.iter().filter(|&&v| v).count();
    if knobs.screen_lookahead == 0 || screen.selected > 1 || legal_count <= 1 {
        // Opening form-list diversity (zero heuristics, zero game-specific rules):
        // When the network chooses a form-list entry before any chips are picked and the
        // opponent's visible element is neutral (`0`, e.g. Turn 1 before either player
        // transforms), normalize the top-3 legal form logits by their own spread so sharp
        // checkpoints still mix among their top competitive forms instead of locking onto one
        // form every match. Whenever the opponent has a visible element (or the network prefers
        // a chip/button over a form), stay greedy so elemental counter-picks stay crisp.
        let enemy_has_elem = {
            let other = side ^ 1;
            sim::navi_ref(b, other)
                .filter(|&r| sim::seen_to(b, r, side))
                .is_some_and(|r| (b.objects.get(r).element & 0x0F) != 0)
        };
        let best_a = (0..spec::SCREEN_ACTIONS)
            .filter(|&i| logits[i].is_finite())
            .max_by(|&a, &b| logits[a].total_cmp(&logits[b]).then(b.cmp(&a)));
        let opening_form_choice = screen.selected == 0
            && screen.form.is_none()
            && screen.trade.is_none()
            && best_a.is_some_and(|a| a >= SLOTS)
            && !enemy_has_elem;
        let a = if opening_form_choice && knobs.candidates >= 4 {
            let mut form_cands: Vec<(usize, f32)> = (SLOTS..spec::SCREEN_ACTIONS)
                .filter(|&i| logits[i].is_finite())
                .map(|i| (i, logits[i]))
                .collect();
            form_cands.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
            let k_forms = form_cands.len().min(3);
            if k_forms >= 2 {
                let mx = form_cands[0].1;
                let spread = (mx - form_cands[k_forms - 1].1).max(1.0);
                let mut fl = [f32::NEG_INFINITY; spec::SCREEN_ACTIONS];
                for &(i, v) in &form_cands[..k_forms] {
                    fl[i] = (v - mx) / spread;
                }
                choose(&fl, 0.90, 0.0, false, &mut rng)?
            } else {
                choose(&logits, knobs.temperature, knobs.epsilon, knobs.greedy, &mut rng)?
            }
        } else {
            choose(&logits, knobs.temperature, knobs.epsilon, knobs.greedy, &mut rng)?
        };
        let mut pi = [0.0f32; spec::SCREEN_ACTIONS];
        pi[a] = 1.0;
        return Some(HybridScreenDecision {
            action: a,
            choice: action_to_screen_choice(a, screen),
            pi_search: pi,
            v_search: out.value,
        });
    }

    // Complete-hand rollout search on opening clicks (`selected <= 1`, covering click #1 code-chain
    // selection AND click #2 FormOffer / Soul Unison confirmation): roll out each candidate action to
    // `OK -> mode::FIGHTING` (`fight_start`) and combine the learned ListNet completed-hand log-score
    // (`hp_delta`) with the click policy log-prior (`log_pi`) as an exact Bayesian product of experts.
    let screen_prior = 1.0;
    let log_pi = log_softmax(&logits);
    let mut order: Vec<usize> = (0..spec::SCREEN_ACTIONS).filter(|&i| logits[i].is_finite()).collect();
    order.sort_by(|&a, &b| logits[b].total_cmp(&logits[a]).then(a.cmp(&b)));
    let take_m = if screen.selected == 0 {
        knobs.screen_lookahead
    } else {
        knobs.screen_lookahead.min(4)
    };
    let mut top_m: Vec<usize> = order.iter().copied().take(take_m).collect();
    if screen.selected > 0
        && let Some(ok_slot) = (0..SLOTS).find(|&i| legal[i] && matches!(screen.slots[i].kind, SlotKind::Ok))
        && !top_m.contains(&ok_slot)
    {
        top_m.push(ok_slot);
    }
    if let Some(&best_btn) = order.iter().find(|&&i| i < SLOTS && matches!(screen.slots[i].kind, SlotKind::Button { .. }))
        && !top_m.contains(&best_btn)
    {
        top_m.push(best_btn);
    }
    if let Some(&best_form) = order.iter().find(|&&i| i >= SLOTS)
        && !top_m.contains(&best_form)
    {
        top_m.push(best_form);
    }

    let score_fight_start = |end_b: &Battle, obs: &mut HybridObs, scratch: &mut HybridScratch| -> f32 {
        let end_extra = HybridExtra {
            delay: knobs.delay,
            log: extra.log,
            enemy_stationary_ticks: extra.enemy_stationary_ticks,
            own_stationary_ticks: extra.own_stationary_ticks,
            memory: extra.memory,
            ..HybridExtra::default()
        };
        observe::encode(end_b, side, names, &end_extra, obs);
        let out_after = net.forward(obs, HybridHeads::All, scratch);
        out_after.v_hand.or(out_after.hp_delta).unwrap_or(out_after.value)
    };

    let mut q_scores = [f32::NEG_INFINITY; spec::SCREEN_ACTIONS];
    let mut imp_logits = [f32::NEG_INFINITY; spec::SCREEN_ACTIONS];
    let screen_beta = (search_temp * 4.0).max(0.06);
    let mut best_v = f32::NEG_INFINITY;
    for &a in &top_m {
        let choice = action_to_screen_choice(a, screen);
        let after_first = preview_screen_choice(b, side, choice, rng.next_u64());
        // If picking a chip at selected == 0 newly unlocked a FormOffer button (EXE4 Double Soul /
        // EXE5 Soul Unison), also evaluate taking that form offer via `hp_delta(fight_start)`!
        let mut form_branch_v = f32::NEG_INFINITY;
        if screen.selected == 0
            && after_first.round.mode == mode::CUSTOM
            && matches!(choice, ScreenChoice::Pick(_))
        {
            let effs = probe_screen_buttons(&after_first, side);
            if let Some(btn_slot) = effs.iter().position(|e| matches!(e, protocol::ButtonEffect::Form(_))) {
                let after_btn = preview_screen_choice(&after_first, side, ScreenChoice::Press(btn_slot as u8), rng.next_u64());
                let end_soul = complete_screen_to_fight(after_btn, side, extra, knobs, &mut rng, names, net, obs, scratch);
                form_branch_v = score_fight_start(&end_soul, obs, scratch);
            }
        }
        let end_b = complete_screen_to_fight(after_first, side, extra, knobs, &mut rng, names, net, obs, scratch);
        let v = score_fight_start(&end_b, obs, scratch).max(form_branch_v);
        q_scores[a] = v + screen_prior * log_pi[a];
        imp_logits[a] = log_pi[a] + v / screen_beta;
        best_v = best_v.max(v);
    }

    let pi_v = softmax_probs(&imp_logits, 1.0);
    let mut pi = [0.0f32; spec::SCREEN_ACTIONS];
    pi.copy_from_slice(&pi_v);
    let enemy_has_elem = {
        let other = side ^ 1;
        sim::navi_ref(b, other)
            .filter(|&r| sim::seen_to(b, r, side))
            .is_some_and(|r| (b.objects.get(r).element & 0x0F) != 0)
    };
    let best_q_a = (0..spec::SCREEN_ACTIONS)
        .filter(|&i| q_scores[i].is_finite())
        .max_by(|&a, &b| q_scores[a].total_cmp(&q_scores[b]).then(b.cmp(&a)));
    let opening_form_choice = screen.selected == 0
        && screen.form.is_none()
        && screen.trade.is_none()
        && best_q_a.is_some_and(|a| a >= SLOTS)
        && !enemy_has_elem;
    let a = if opening_form_choice && knobs.candidates >= 4 {
        let mut form_cands: Vec<(usize, f32)> = (SLOTS..spec::SCREEN_ACTIONS)
            .filter(|&i| logits[i].is_finite())
            .map(|i| (i, if q_scores[i].is_finite() { q_scores[i] } else { log_pi[i] }))
            .collect();
        form_cands.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let k_forms = form_cands.len().min(3);
        if k_forms >= 2 {
            let mx = form_cands[0].1;
            let spread = (mx - form_cands[k_forms - 1].1).max(1.0);
            let mut fl = [f32::NEG_INFINITY; spec::SCREEN_ACTIONS];
            for &(i, v) in &form_cands[..k_forms] {
                fl[i] = (v - mx) / spread;
            }
            choose(&fl, 0.90, 0.0, false, &mut rng)?
        } else {
            choose(&q_scores, knobs.temperature, knobs.epsilon, knobs.greedy, &mut rng)?
        }
    } else {
        choose(&q_scores, knobs.temperature, knobs.epsilon, knobs.greedy, &mut rng)?
    };
    Some(HybridScreenDecision {
        action: a,
        choice: action_to_screen_choice(a, screen),
        pi_search: pi,
        v_search: if best_v.is_finite() { best_v } else { out.value },
    })
}
