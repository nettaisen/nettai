//! Neural search with battle simulation.
//!
//! Zero hand-tuned scoring heuristics:
//! - Exact engine rollouts answer "what happens if I press X?"
//! - [`Network`] answers "how good is that resulting leaf state (`V`),
//!   which actions are worth trying (`fight`/`screen`), and what will the
//!   opponent likely press (`opp`)?"
//! - Interactive dimming chips (`dimmed_key_reads`) and held-A command chips
//!   (`probe_held_a_commands`) use exact protocol discovery, scored by `V(leaf)`.

use crate::act;
use crate::net::{Heads, Network, Scratch, SearchConfig, choose};
use crate::observe::{self, MatchMemory, Names, Observation, ObservationExtras, legal_custom_screen_actions, probe_custom_screen_buttons};
use crate::spec;
use crate::viz::{Telemetry, TelemetrySnapshot, TOP_ACTIONS, VizAction, VizPhase};
use crate::observe::AttackHistory;
use crate::protocol::{self, DIMMED_INTERACTIVE_KEYS};
use crate::sim;
use nettai_battle::battle::mode;
use nettai_battle::content::{ChipCode, ChipFlags, ChipTraits};
use nettai_battle::custom::builder;
use nettai_battle::custom::screen::{MAX_SELECTIONS, Phase, SLOTS, Screen, SlotKind};
use nettai_battle::dimming::DimmingState;
use nettai_battle::input::{Keys, CustomScreenChoice};
use nettai_battle::{Battle, PlayerTick};
use nettai_content_api::ChipHandle;
use nettai_netplay::rng::SplitMix64;

/// Randomized delay (0..600 ticks, quadratic) before opening the custom screen once full.
pub fn opener_wait(draw: u64) -> u32 {
    let u = (draw >> 11) as f64 / (1u64 << 53) as f64;
    (600.0 * u * u) as u32
}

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

/// Output of a fight decision (both for live play and for Expert Iteration self-play).
#[derive(Clone, Debug)]
pub struct FightDecision {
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
    /// Bitmask of safe actions when this decision was sampled strictly on-policy from `fight_logits`
    /// on a neutral fight frame (`0` whenever search chose greedily or tactically).
    pub onpolicy_safe_mask: u32,
    pub protocol_cache: ProtocolCache,
}

/// Output of a custom-screen decision.
#[derive(Clone, Debug)]
pub struct CustomScreenDecision {
    pub action: usize,
    pub choice: CustomScreenChoice,
    pub pi_search: [f32; spec::SCREEN_ACTIONS],
    pub v_search: f32,
}

/// Map a direct custom-screen action index (`0..17`) to a [`CustomScreenChoice`].
pub fn action_to_custom_screen_choice(action: usize, screen: &Screen) -> CustomScreenChoice {
    if action >= SLOTS {
        return CustomScreenChoice::ChooseForm((action - SLOTS) as u8);
    }
    match screen.slots[action].kind {
        SlotKind::Ok => CustomScreenChoice::Ok,
        SlotKind::Button { .. } => CustomScreenChoice::Press(action as u8),
        SlotKind::Chip { .. } | SlotKind::Offered(_) => CustomScreenChoice::Pick(action as u8),
        SlotKind::Empty | SlotKind::Hidden => CustomScreenChoice::Ok,
    }
}

/// Map a [`CustomScreenChoice`] back to its `0..17` action index (for Stage 0 imitation labels).
pub fn custom_screen_choice_to_action(choice: CustomScreenChoice, screen: &Screen) -> Option<usize> {
    match choice {
        CustomScreenChoice::Pick(slot) | CustomScreenChoice::Press(slot) if (slot as usize) < SLOTS => Some(slot as usize),
        CustomScreenChoice::ChooseForm(entry) if (entry as usize) < spec::FORM_ENTRIES => Some(SLOTS + entry as usize),
        CustomScreenChoice::Ok => screen.slots.iter().position(|s| matches!(s.kind, SlotKind::Ok)),
        _ => None,
    }
}

struct Snapshot {
    tick: u32,
    battle: Box<Battle>,
    log: AttackHistory,
    memory: MatchMemory,
}

/// Delayed public observations for both the live controller and the collector.
/// During startup we can plan from the turn banner. Never substitute a newer
/// fight state if the requested observation isn't available.
pub struct FightHistory {
    delay: u32,
    cadence: u32,
    slots: Vec<Option<Snapshot>>,
    opening: Option<Snapshot>,
}

impl FightHistory {
    pub fn new(delay: u16, cadence: u32) -> Self {
        let delay = u32::from(delay);
        let cadence = cadence.max(1);
        Self { delay, cadence, slots: (0..delay / cadence + 2).map(|_| None).collect(), opening: None }
    }

    pub fn clear(&mut self) {
        self.slots.fill_with(|| None);
        self.opening = None;
    }

    /// Save the first banner frame and count how long it has been visible.
    /// Replay only that sanitized frame, with no knowledge of actual inputs.
    pub fn banner(&mut self, b: &Battle, side: u8, rng: &SplitMix64, log: AttackHistory, memory: MatchMemory) {
        if self.delay == 0 || b.round.mode != mode::FIGHTING || b.fight.state != nettai_battle::battle::fight::START_BANNER {
            return;
        }
        let opening = self.opening.get_or_insert_with(|| Snapshot {
            tick: 0,
            battle: Box::new(sim::sanitize_battle(b, side, rng.clone().next_u64())),
            log,
            memory,
        });
        opening.tick += 1;
        self.advance_banner(1);
    }

    /// Give the live worker a head start on tick zero. Only simulate the saved
    /// banner once it is old enough. Extra simulated ticks never age the snapshot.
    #[cfg(feature = "live")]
    pub(crate) fn prime_opening(&mut self, lead: u32) {
        if self.opening.as_ref().is_some_and(|s| s.tick == self.delay) {
            self.advance_banner(lead);
        }
    }

    fn advance_banner(&mut self, ticks: u32) {
        let Some(opening) = self.opening.as_mut() else { return };
        for _ in 0..ticks {
            if sim::fight_runs(&opening.battle) {
                break;
            }
            if !sim::step_battle(&mut opening.battle, [Keys::empty(); 2]) {
                self.opening = None;
                return;
            }
            opening.log.push(&opening.battle);
        }
    }

    pub fn record(&mut self, tick: u32, b: &Battle, log: AttackHistory, memory: MatchMemory) {
        let due = tick + self.delay;
        if due.is_multiple_of(self.cadence) {
            let slot = (due / self.cadence) as usize % self.slots.len();
            self.slots[slot] = Some(Snapshot { tick, battle: Box::new(b.clone()), log, memory });
        }
    }

    /// `due` is when the buttons will be applied, including any worker lead.
    /// Return the first fight tick whose own inputs still need replaying.
    pub fn take(&mut self, due: u32) -> Option<(u32, Battle, AttackHistory, MatchMemory)> {
        if due < self.delay {
            let start = self.opening.as_ref()?;
            if start.tick < self.delay - due || !sim::fight_runs(&start.battle) {
                return None;
            }
            return Some((0, (*start.battle).clone(), start.log, start.memory));
        }
        let slot = (due / self.cadence) as usize % self.slots.len();
        let snap = self.slots[slot].take_if(|s| s.tick == due - self.delay)?;
        Some((snap.tick, *snap.battle, snap.log, snap.memory))
    }
}

/// Inputs for one fair delayed fight decision.
pub struct FightContext {
    pub snap: Battle,
    pub side: u8,
    pub past_inputs: Vec<Keys>,
    pub luck: u64,
    pub knobs: SearchConfig,
    pub attack_log: AttackHistory,
    pub enemy_stationary_ticks: u32,
    pub own_stationary_ticks: u32,
    pub memory: MatchMemory,
    pub protocol_cache: ProtocolCache,
    /// Exploration temperature for `pi_search` target (and sampling when `train_sample` is true).
    pub search_temp: f32,
    /// Optional live telemetry sink (zero overhead when `None` or disabled).
    pub telemetry: Option<Telemetry>,
}

/// Pure public-information effective HP+barrier fraction difference for `side` (zero heuristics).
fn eff_hp_diff_only(leaf: &Battle, side: u8) -> f32 {
    if leaf.round.mode == mode::FIGHTING {
        let local = leaf.round.local_side & 1;
        match leaf.fight.state {
            nettai_battle::battle::fight::WIN => return if local == side { 1.5 } else { -1.5 },
            nettai_battle::battle::fight::LOSE => return if local == side { -1.5 } else { 1.5 },
            nettai_battle::battle::fight::DRAW => return 0.0,
            _ => {}
        }
    }
    let me = side & 1;
    let them = me ^ 1;
    let (own_hp, own_frac) = leaf.player(me).filter(|&r| leaf.objects.is_allocated(r)).map_or((0u16, 0.0), |r| {
        let o = leaf.objects.get(r);
        let eff = o.hp as f32 + 0.50 * sim::navi_barrier_hp(leaf, me) as f32;
        (o.hp, if o.max_hp > 0 { eff / o.max_hp as f32 } else { 0.0 })
    });
    let other = leaf.player(them).filter(|&r| leaf.objects.is_allocated(r) && crate::observe::sees_object(leaf, me, r));
    let (other_hp, other_frac) = match other {
        Some(other_r) => {
            let o = leaf.objects.get(other_r);
            let eff = o.hp as f32 + 0.50 * sim::navi_barrier_hp(leaf, them) as f32;
            (o.hp, if o.max_hp > 0 { eff / o.max_hp as f32 } else { 0.0 })
        }
        None => (1u16, 1.0),
    };
    if own_hp == 0 && other_hp > 0 {
        return -1.5;
    }
    if other_hp == 0 && own_hp > 0 {
        return 1.5;
    }
    own_frac - other_frac
}

/// Evaluate a battle leaf state with `V(leaf)` (zero heuristics!).
#[allow(clippy::too_many_arguments)]
fn eval_leaf(
    leaf: &Battle,
    side: u8,
    names: &Names,
    knobs: &SearchConfig,
    log: AttackHistory,
    enemy_stationary_ticks: u32,
    memory: Option<&MatchMemory>,
    net: &Network,
    obs: &mut Observation,
    scratch: &mut Scratch,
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
            let eff = o.hp as f32 + 0.50 * sim::navi_barrier_hp(leaf, me) as f32;
            (o.hp, if o.max_hp > 0 { eff / o.max_hp as f32 } else { 0.0 })
        });
        let other = leaf.player(them).filter(|&r| leaf.objects.is_allocated(r) && crate::observe::sees_object(leaf, me, r));
        let (other_hp, other_frac) = match other {
            Some(other_r) => {
                let o = leaf.objects.get(other_r);
                let eff = o.hp as f32 + 0.50 * sim::navi_barrier_hp(leaf, them) as f32;
                (o.hp, if o.max_hp > 0 { eff / o.max_hp as f32 } else { 0.0 })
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
        let mut v = hp_scale * (own_frac - other_frac);
        if net.has_state_eval() && (knobs.eval_win_weight > 0.0 || knobs.leaf_v_weight > 0.0 || knobs.eval_lt_fight_weight > 0.0) {
            let extra = ObservationExtras {
                delay: knobs.delay,
                log,
                enemy_stationary_ticks,
                memory: memory.copied().unwrap_or_default(),
                ..ObservationExtras::default()
            };
            observe::encode_fast_leaf(leaf, side, names, &extra, obs);
            if let Some([_, se_win, se_cf, _, lt_fight]) = net.eval_state_eval_full(obs) {
                let clamp = if knobs.leaf_v_clamp > 0.0 { knobs.leaf_v_clamp } else { 1.50 };
                let cf_val = if knobs.state_eval_blend > 0.0
                    && knobs.state_eval_blend < 1.0
                    && net.has_fast_leaf_fight()
                    && let Some((_, fl_s)) = net.eval_fast_leaf(obs)
                {
                    let b = knobs.state_eval_blend;
                    b * se_cf + (1.0 - b) * (fl_s - 2.0)
                } else {
                    se_cf
                };
                // Keep `se_win` / decoupled `lt_fight` (full-game win logit) outside `leaf_v_clamp`
                // so long-term resource conservation and low-HP risk aversion stay smooth.
                let lt_term = if knobs.eval_lt_fight_weight > 0.0 && net.has_state_eval_lt() {
                    knobs.eval_lt_fight_weight * (lt_fight * 0.5).tanh()
                } else {
                    0.0
                };
                v += knobs.eval_win_weight * se_win.clamp(-4.0, 4.0)
                    + lt_term
                    + (knobs.leaf_v_weight * cf_val).clamp(-clamp, clamp);
            }
        } else if knobs.leaf_v_weight > 0.0 && net.has_fast_leaf_fight() {
            // Ultra-fast (~25us) HP-masked strategic leaf critic (`fl_out[1] - 2.0`) when present:
            // scores chip conservation, AreaGrab/panel control, buffs/barriers, and positioning
            // symmetrically across every rollout leaf (Pass 1 moves/attacks, Evasion, Pass 2, BFS, combos).
            let extra = ObservationExtras {
                delay: knobs.delay,
                log,
                enemy_stationary_ticks,
                memory: memory.copied().unwrap_or_default(),
                ..ObservationExtras::default()
            };
            observe::encode_fast_leaf(leaf, side, names, &extra, obs);
            if let Some((_, fl_s)) = net.eval_fast_leaf(obs) {
                let clamp = if knobs.leaf_v_clamp > 0.0 { knobs.leaf_v_clamp } else { 0.40 };
                v += (knobs.leaf_v_weight * (fl_s - 2.0)).clamp(-clamp, clamp);
            }
        }
        return v;
    }
    let extra = ObservationExtras { delay: knobs.delay, log, enemy_stationary_ticks, ..ObservationExtras::default() };
    observe::encode(leaf, side, names, &extra, obs);
    net.forward(obs, Heads::Value, scratch).value
}

/// Evaluate the neural network's learned 300-tick future HP return head (`hp_delta`) on a leaf state.
#[allow(clippy::too_many_arguments)]
fn eval_hp_delta(
    leaf: &Battle,
    side: u8,
    names: &Names,
    delay: u16,
    log: AttackHistory,
    enemy_stationary_ticks: u32,
    memory: &MatchMemory,
    net: &Network,
    obs: &mut Observation,
    scratch: &mut Scratch,
) -> f32 {
    let extra = ObservationExtras { delay, log, enemy_stationary_ticks, memory: *memory, ..ObservationExtras::default() };
    observe::encode(leaf, side, names, &extra, obs);
    net.forward(obs, Heads::All, scratch).hp_delta.unwrap_or(0.0)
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

/// Whether `side`'s navi is still executing a content-defined chip action (e.g. multi-phase
/// attacks like GroundMan's RC Brakr that dig before spawning rocks), used for pure quiescence.
fn chip_action_active(b: &Battle, side: u8) -> bool {
    sim::navi_ref(b, side)
        .and_then(|r| b.objects.get(r).actor)
        .is_some_and(|aid| matches!(b.actors.get(aid).navi_action, nettai_battle::kinds::player::NaviAction::Content(_)))
}

mod continuations;
use std::ops::ControlFlow;
use continuations::Continuations;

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
    log: AttackHistory,
) -> (Battle, AttackHistory) {
    rollout_with_reuse(sim, side, first, first_ticks, after, opp_keys, opp_delay, k, horizon, cap, log, None)
        .continue_value().expect("no stored result without a cache")
}

#[allow(clippy::too_many_arguments)]
fn rollout_with_reuse(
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
    mut reuse: Option<&mut Continuations>,
) -> ControlFlow<f32, (Battle, AttackHistory)> {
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
        // Check only after both input edges have cleared. The caller restricts
        // reuse to non-A inputs with a common root and stationary opponent.
        if t == k.saturating_add(2) && undimmed == t
            && let Some(cache) = reuse.as_deref_mut()
            && sim::navi_panel(&c, side) == sim::navi_panel(sim, side)
            && let Some(v) = cache.probe(&c, cur_after, log) {
            return ControlFlow::Break(v);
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
    ControlFlow::Continue((c, log))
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
    knobs: &SearchConfig,
    horizon: u32,
    log: AttackHistory,
    enemy_stat: u32,
    memory: &MatchMemory,
    names: &Names,
    net: &Network,
    obs: &mut Observation,
    scratch: &mut Scratch,
    out_leaf: Option<&mut Option<(Battle, AttackHistory)>>,
    mut reuse: Option<&mut Continuations>,
) -> f32 {
    if !first.contains(Keys::A) || after.contains(Keys::A) || sim.is_dimmed() || knobs.candidates < 4 {
        let (leaf, llog) = match rollout_with_reuse(
            sim, side, first, first_ticks, after, opp_keys, opp_delay, knobs.k, horizon, knobs.cap, log, reuse.as_deref_mut(),
        ) {
            ControlFlow::Continue(leaf) => leaf,
            ControlFlow::Break(score) => return score,
        };
        let v = eval_leaf(&leaf, side, names, knobs, llog, enemy_stat, Some(memory), net, obs, scratch);
        if let Some(cache) = reuse {
            cache.save(v);
        }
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
    // Allow long dimming chips (e.g. GroundMan off-row rockfall, Gregar/Falzar) to finish cleanly
    // without relaxing `knobs.cap` for undimmed rollouts.
    let eff_cap = if knobs.candidates >= 4 { knobs.cap.max(540) } else { knobs.cap };
    let mut ever_dimmed = false;
    while undimmed < horizon && t < eff_cap {
        let mut press = [Keys::empty(); 2];
        press[me] = if t < first_ticks { first } else { after };
        press[other] = if t >= opp_delay && t < opp_delay + knobs.k { opp_keys } else { opp_after };
        if !sim::step_battle(&mut c, press) {
            break;
        }
        llog.push(&c);
        t += 1;
        if c.is_dimmed() {
            ever_dimmed = true;
        } else {
            undimmed += 1;
            if !ever_dimmed && t >= knobs.cap {
                break;
            }
        }
        // Interactive dimming chip detected via engine protocol (`dimmed_key_reads`): probe timed A|B confirms
        // at fine 6-tick cadence across ~66 dimmed ticks so both narrow crosshair windows (Magnum/EraseMan)
        // and 4-element cycles (ElementMan at 16 ticks/element -> Wood at 48..63) are sampled cleanly!
        if t >= 4 && c.is_dimmed() && c.dimmed_key_reads(side, Keys::A) != reads_a0 {
            let aim_cap = knobs.cap.saturating_sub(t).clamp(160, 260);
            let (base_leaf, base_log) = rollout_battle(&c, side, Keys::empty(), 2, Keys::empty(), Keys::empty(), knobs.k, 10, aim_cap, llog);
            let mut best_v = eval_leaf(&base_leaf, side, names, knobs, base_log, enemy_stat, Some(memory), net, obs, scratch);
            let mut best_leaf = base_leaf;
            let mut best_log = base_log;
            let mut future = c;
            let mut flog = llog;
            let (step, max_steps) = if knobs.candidates >= 6 { (6u32, 12u32) } else { (8u32, 9u32) };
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
                let v = eval_leaf(&leaf, side, names, knobs, lg, enemy_stat, Some(memory), net, obs, scratch);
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
    // Pure quiescence extension:
    // - Normal attacks still in flight (`count_side_attacks > attacks0`): exact `+32` undimmed ticks.
    // - Delayed multi-phase navi chip actions that have NOT spawned an attack yet at `horizon`
    //   (`chip_action_active && count_side_attacks <= attacks0`, e.g. GroundMan RC Brakr digging):
    //   follow until the action finishes (up to `+110` undimmed ticks, WITHOUT shielding own HP
    //   during the windup), then allow `+32` ticks for its spawned projectiles/rocks to resolve.
    let has_attack = count_side_attacks(&c, side) > attacks0;
    let delayed_content = !has_attack && chip_action_active(&c, side);
    if horizon >= 24 && c.round_end().is_none() && sim::fight_runs(&c) && (has_attack || delayed_content) {
        let mut own_hp_h = sim::navi_hp(&c, side);
        let mut ext_horizon = if delayed_content {
            undimmed + if knobs.candidates >= 6 { 110 } else { 72 }
        } else {
            undimmed + 32
        };
        let ext_cap = eff_cap.max(t + if delayed_content { 160 } else { 64 });
        let mut in_windup = delayed_content;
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
            let still_content = chip_action_active(&c, side);
            if in_windup && !still_content {
                in_windup = false;
                own_hp_h = sim::navi_hp(&c, side);
                ext_horizon = ext_horizon.min(undimmed + 32);
            }
            if c.round_end().is_some()
                || !sim::fight_runs(&c)
                || (count_side_attacks(&c, side) <= attacks0 && !still_content)
            {
                break;
            }
        }
        if !in_windup && let Some(r) = sim::navi_ref(&c, side) {
            let obj = c.objects.get_mut(r);
            if obj.hp < own_hp_h {
                obj.hp = own_hp_h;
            }
        }
    }
    let v = eval_leaf(&c, side, names, knobs, llog, enemy_stat, Some(memory), net, obs, scratch);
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
    knobs: &SearchConfig,
    horizon: u32,
    log: AttackHistory,
    enemy_stat: u32,
    memory: &MatchMemory,
    names: &Names,
    net: &Network,
    obs: &mut Observation,
    scratch: &mut Scratch,
) -> f32 {
    rollout_and_eval_attack_delayed_leaf(
        sim, side, first, first_ticks, after, opp_keys, opp_delay, knobs, horizon, log, enemy_stat, memory, names, net, obs, scratch, None,
        None,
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
    knobs: &SearchConfig,
    horizon: u32,
    log: AttackHistory,
    enemy_stat: u32,
    memory: &MatchMemory,
    names: &Names,
    net: &Network,
    obs: &mut Observation,
    scratch: &mut Scratch,
) -> f32 {
    rollout_and_eval_attack_delayed(sim, side, first, first_ticks, after, opp_keys, 0, knobs, horizon, log, enemy_stat, memory, names, net, obs, scratch)
}

/// Pure-simulator adversarial evasion check (zero heuristics, 100% fair):
/// When an attack beats `baseline_v` against a stationary opponent, tests whether the visibly
/// observed opponent can react after fair human delay (`opp_react = 8`) and step to an adjacent
/// publicly-owned panel to escape it. Blends stationary and worst-case evaded value by `evade_weight`.
#[allow(clippy::too_many_arguments)]
fn evasion_checked_attack(
    sim: &Battle,
    side: u8,
    first: Keys,
    first_ticks: u32,
    after: Keys,
    opp_hold: Keys,
    v_stat: f32,
    baseline_v: f32,
    evade_w: f32,
    knobs: &SearchConfig,
    horizon: u32,
    log: AttackHistory,
    enemy_stat: u32,
    memory: &MatchMemory,
    names: &Names,
    net: &Network,
    obs: &mut Observation,
    scratch: &mut Scratch,
) -> f32 {
    let w = evade_w;
    if w <= 0.0 || v_stat <= baseline_v + 0.025 {
        return v_stat;
    }
    let other = side ^ 1;
    let Some(other_r) = sim.player(other).filter(|&r| sim.objects.is_allocated(r) && crate::observe::sees_object(sim, side, r)) else {
        return v_stat;
    };
    let ep = sim.objects.get(other_r).panel;
    let opp_react = knobs.evade_delay.unwrap_or(8);
    let mut v_min = v_stat;
    let mut v_sum = 0.0f32;
    let mut tested = 0u8;
    let want_mean = knobs.evade_mean > 0.0;
    for dir in [Keys::UP, Keys::DOWN, Keys::LEFT, Keys::RIGHT] {
        let Some((nx, ny)) = sim::stepped_pos(other, ep, dir) else { continue };
        if !sim::walkable_panel(sim, other, nx, ny, false) {
            continue;
        }
        tested += 1;
        let vd = rollout_and_eval_attack_delayed(
            sim,
            side,
            first,
            first_ticks,
            after,
            dir | opp_hold,
            opp_react,
            knobs,
            horizon,
            log,
            enemy_stat,
            memory,
            names,
            net,
            obs,
            scratch,
        );
        v_sum += vd;
        if vd < v_min {
            v_min = vd;
        }
        if !want_mean && v_min <= baseline_v {
            break;
        }
    }
    if tested == 0 {
        return v_stat;
    }
    let v_ev = if want_mean {
        let m = knobs.evade_mean.clamp(0.0, 1.0);
        let v_mean = v_sum / tested as f32;
        m * v_mean + (1.0 - m) * v_min
    } else {
        v_min
    };
    (1.0 - w) * v_stat + w * v_ev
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
    knobs: &SearchConfig,
    log: AttackHistory,
    enemy_stat: u32,
    names: &Names,
    net: &Network,
    obs: &mut Observation,
    scratch: &mut Scratch,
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
        let base_v = eval_leaf(&base_leaf, side, names, knobs, base_log, enemy_stat, None, net, obs, scratch);

        // Cover ~72-78 dimmed ticks so full 4-element cycles (e.g. ElementMan 16 ticks/element -> Wood at 48..63)
        // are always sampled cleanly on both Normal and Hard.
        let (step, max_steps) = if knobs.candidates >= 6 { (6u32, 14u32) } else { (6u32, 12u32) };
        let mut future = sim.clone();
        let mut flog = log;
        let mut best_v = base_v;
        let mut best_dt: Option<u32> = None;
        let mut best_key = Keys::empty();
        let mut best_state: Option<(Battle, AttackHistory)> = None;
        let mut v_dt0 = f32::NEG_INFINITY;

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
            let v = eval_leaf(&leaf, side, names, knobs, llog, enemy_stat, None, net, obs, scratch);
            if step_idx == 0 {
                v_dt0 = v;
            }
            if v > best_v + 0.005 {
                best_v = v;
                best_dt = Some(step_idx * step);
                best_key = Keys::A | Keys::B;
                best_state = Some((future.clone(), flog));
            }
        }
        if let Some((ref st, st_log)) = best_state {
            let (leaf, llog) = rollout_battle(st, side, Keys::A, 2, Keys::empty(), Keys::empty(), knobs.k, 8, aim_cap, st_log);
            let va = eval_leaf(&leaf, side, names, knobs, llog, enemy_stat, None, net, obs, scratch);
            if va > best_v + 0.005 {
                best_v = va;
                best_key = Keys::A;
            }
        } else if reads_b {
            let (leaf, llog) = rollout_battle(sim, side, Keys::B, 2, Keys::empty(), Keys::empty(), knobs.k, 8, aim_cap, log);
            let vb = eval_leaf(&leaf, side, names, knobs, llog, enemy_stat, None, net, obs, scratch);
            if vb > best_v + 0.005 {
                best_v = vb;
                best_dt = Some(0);
                best_key = Keys::B;
            }
        }
        // If no timed confirm beats timeout by >0.005 (e.g. all choices tie on ElementMan/EraseMan),
        // confirm immediately instead of stalling out the timer whenever confirming at dt=0 is at
        // least as good as timing out.
        if best_dt.is_none() {
            let (leaf_a0, log_a0) = rollout_battle(sim, side, Keys::A, 2, Keys::empty(), Keys::empty(), knobs.k, 8, aim_cap, log);
            let va0 = eval_leaf(&leaf_a0, side, names, knobs, log_a0, enemy_stat, None, net, obs, scratch);
            if va0 >= base_v - 0.002 {
                best_v = va0;
                best_dt = Some(0);
                best_key = Keys::A;
            } else if v_dt0 >= base_v - 0.002 {
                best_v = v_dt0;
                best_dt = Some(0);
                best_key = Keys::A | Keys::B;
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
    let mut best_v = eval_leaf(&base_leaf, side, names, knobs, base_log, enemy_stat, None, net, obs, scratch);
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
        let v = eval_leaf(&leaf, side, names, knobs, llog, enemy_stat, None, net, obs, scratch);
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

fn fight_action_label(a: usize, side: u8) -> String {
    let k = act::fight_buttons(a as i32);
    if k.is_empty() {
        return "STAND".into();
    }
    let back_is_right = (side & 1) == 1;
    let mut parts: Vec<&'static str> = Vec::with_capacity(3);
    if k.contains(Keys::UP) {
        parts.push("UP");
    }
    if k.contains(Keys::DOWN) {
        parts.push("DN");
    }
    if k.contains(Keys::LEFT) {
        parts.push(if back_is_right { "BACK" } else { "LEFT" });
    }
    if k.contains(Keys::RIGHT) {
        parts.push(if back_is_right { "FWD" } else { "RIGHT" });
    }
    if k.contains(Keys::A) {
        parts.push("CHIP");
    }
    if k.contains(Keys::B) {
        parts.push("B");
    }
    parts.join("+")
}

fn screen_action_label(a: usize, screen: &Screen) -> String {
    if a >= SLOTS {
        return format!("FORM {}", a - SLOTS + 1);
    }
    match screen.slots[a].kind {
        SlotKind::Ok => "OK".into(),
        SlotKind::Button { .. } => format!("BTN {}", a + 1),
        SlotKind::Chip { .. } | SlotKind::Offered(_) => format!("SLOT {}", a + 1),
        SlotKind::Empty | SlotKind::Hidden => format!("S{}", a + 1),
    }
}

fn viz_board_state(b: &Battle, side: u8) -> ([u8; 18], Option<(u8, u8)>, Option<(u8, u8)>, f32) {
    let me = side & 1;
    let them = me ^ 1;
    let mut owner = [0u8; 18];
    for y in 1..=3u8 {
        for x in 1..=6u8 {
            let p = &b.field.panels[y as usize][x as usize];
            let idx = (y as usize - 1) * 6 + (x as usize - 1);
            owner[idx] = if !p.visible || p.hole_timer > 0 {
                2
            } else if p.alliance == me {
                1
            } else {
                0
            };
        }
    }
    let to_xy = |p: nettai_content_api::PanelPos| -> Option<(u8, u8)> {
        if (1..=6).contains(&p.x) && (1..=3).contains(&p.y) {
            Some((p.x - 1, p.y - 1))
        } else {
            None
        }
    };
    let ai_pos = sim::navi_panel(b, me).and_then(to_xy);
    let opp_r = b.player(them).filter(|&r| b.objects.is_allocated(r) && crate::observe::sees_object(b, me, r));
    let opp_pos = opp_r.and_then(|r| to_xy(b.objects.get(r).panel));
    let own_frac = b.player(me).filter(|&r| b.objects.is_allocated(r)).map_or(0.0, |r| {
        let o = b.objects.get(r);
        if o.max_hp > 0 { o.hp as f32 / o.max_hp as f32 } else { 0.0 }
    });
    let other_frac = opp_r.map_or(1.0, |r| {
        let o = b.objects.get(r);
        if o.max_hp > 0 { o.hp as f32 / o.max_hp as f32 } else { 0.0 }
    });
    (owner, ai_pos, opp_pos, (own_frac - other_frac).clamp(-1.0, 1.0))
}

#[allow(clippy::too_many_arguments)]
fn publish_fight_viz(
    telemetry: &Telemetry,
    sim: &Battle,
    side: u8,
    knobs: &SearchConfig,
    think_us: u32,
    phase: VizPhase,
    root_val: f32,
    v_search: f32,
    fast_leaf_strat: Option<f32>,
    panel_attn: [f32; 18],
    activations: [f32; 32],
    fight_logits: &[f32; spec::FIGHT_ACTIONS],
    opp_logits: &[f32; spec::FIGHT_ACTIONS],
    q_scores: &[f32; spec::FIGHT_ACTIONS],
    chosen_a: usize,
    mode_tag: &str,
) {
    let (panel_owner, ai_pos, opp_pos, hp_lead) = viz_board_state(sim, side);
    let prior_probs = softmax_probs(fight_logits, 1.0);
    let opp_probs = softmax_probs(opp_logits, 1.0);
    // Map opponent direction probs into screen coordinates: `[UP, DOWN, LEFT, RIGHT]`.
    // Opponent (`side ^ 1`) controls Left/Right in their own frame: Side 0 faces right (no flip),
    // Side 1 faces left (LEFT = screen-right, RIGHT = screen-left).
    let opp_side = side ^ 1;
    let mut opp_dir = [0.0f32; 4];
    for (a, &p) in opp_probs.iter().enumerate() {
        let k = act::fight_buttons(a as i32);
        if k.contains(Keys::UP) {
            opp_dir[0] += p;
        }
        if k.contains(Keys::DOWN) {
            opp_dir[1] += p;
        }
        if k.contains(Keys::LEFT) {
            opp_dir[if opp_side == 0 { 2 } else { 3 }] += p;
        }
        if k.contains(Keys::RIGHT) {
            opp_dir[if opp_side == 0 { 3 } else { 2 }] += p;
        }
    }
    let prior_argmax = (0..spec::FIGHT_ACTIONS)
        .max_by(|&a, &b| fight_logits[a].total_cmp(&fight_logits[b]))
        .unwrap_or(0);
    let any_q = q_scores.iter().any(|v| v.is_finite());
    let q_probs = if any_q { softmax_probs(q_scores, 0.08) } else { prior_probs.clone() };
    let mut order: Vec<usize> = (0..spec::FIGHT_ACTIONS).collect();
    order.sort_by(|&a, &b| {
        let ca = a == chosen_a;
        let cb = b == chosen_a;
        cb.cmp(&ca)
            .then_with(|| q_scores[b].is_finite().cmp(&q_scores[a].is_finite()))
            .then_with(|| {
                if q_scores[a].is_finite() && q_scores[b].is_finite() {
                    q_scores[b].total_cmp(&q_scores[a])
                } else {
                    prior_probs[b].total_cmp(&prior_probs[a])
                }
            })
            .then(a.cmp(&b))
    });
    let top_actions: Vec<VizAction> = order
        .into_iter()
        .take(TOP_ACTIONS)
        .map(|a| VizAction {
            label: fight_action_label(a, side),
            prior: prior_probs[a].clamp(0.0, 1.0),
            search_bar: if q_scores[a].is_finite() { q_probs[a].clamp(0.0, 1.0) } else { prior_probs[a].clamp(0.0, 1.0) },
            q_value: if q_scores[a].is_finite() { q_scores[a] } else { fight_logits[a] },
            chosen: a == chosen_a,
            searched: q_scores[a].is_finite(),
        })
        .collect();
    let v_disp = if v_search.is_finite() { (v_search / 3.0).tanh() } else { root_val };
    telemetry.publish(TelemetrySnapshot {
        seq: 0,
        phase,
        level: knobs.name.clone(),
        think_us,
        value: root_val.clamp(-1.0, 1.0),
        search_value: v_disp.clamp(-1.0, 1.0),
        hp_lead,
        fast_leaf_strat,
        search_override: any_q && chosen_a != prior_argmax,
        mode_tag: mode_tag.to_string(),
        panel_attn,
        panel_owner,
        ai_pos,
        opp_pos,
        opp_dir,
        top_actions,
        activations,
    });
}

/// Execute one fair delayed fight decision.
pub fn decide_fight(
    ctx: FightContext,
    names: &Names,
    net: &Network,
    obs: &mut Observation,
    scratch: &mut Scratch,
) -> FightDecision {
    decide_fight_recording(ctx, names, net, obs, scratch, None, None)
}

/// Distribution at the random draw, before any protocol or charge override.
/// Keep the sampled action even when the execution changes downstream.
#[derive(Clone, Copy, Debug, Default)]
pub struct FightDraw {
    pub action: u8,
    pub policy_scale: f32,
    pub logits: [f32; spec::FIGHT_ACTIONS],
}

/// As [`decide_fight`], optionally retaining the exact delayed, sanitized root used by the policy.
/// The collector must not replay the delay separately with a different random stream.
pub fn decide_fight_recording(
    mut ctx: FightContext,
    names: &Names,
    net: &Network,
    obs: &mut Observation,
    scratch: &mut Scratch,
    mut record: Option<&mut Observation>,
    draw: Option<&mut FightDraw>,
) -> FightDecision {
    let mut rng = SplitMix64::new(ctx.luck ^ 0xA1_B2C3_D4E5);
    let side = ctx.side;
    let other = side ^ 1;
    let knobs = &ctx.knobs;
    let viz_sink = ctx.telemetry.as_ref().filter(|t| t.is_enabled());
    #[cfg(not(target_arch = "wasm32"))]
    let t0 = viz_sink.map(|_| std::time::Instant::now());
    let elapsed_us = || -> u32 {
        #[cfg(not(target_arch = "wasm32"))]
        {
            t0.map_or(0, |s| s.elapsed().as_micros().min(u32::MAX as u128) as u32)
        }
        #[cfg(target_arch = "wasm32")]
        {
            0
        }
    };

    // 1. Fair sanitized delayed snapshot + replay our own recorded inputs.
    // Record publicly visible opponent charge / held-weapon threat from the delayed snapshot
    // BEFORE sanitization & replay (100% public visual info, zero private input leakage!).
    let (opp_vis_b_charge_full, opp_vis_b_charging) = sim::navi_ref(&ctx.snap, other)
        .filter(|&r| sim::seen_to(&ctx.snap, r, side))
        .and_then(|r| ctx.snap.objects.get(r).actor)
        .map_or((false, false), |aid| {
            let a = ctx.snap.actors.get(aid);
            let glow = a.charge_source == 2
                && a.charge_shot.is_some()
                && a.charge_glow.is_some_and(|g| ctx.snap.objects.is_allocated(g) && ctx.snap.visible_to(g, side));
            (glow && a.charge_level >= 2, glow && a.charge_level >= 1)
        });
    let opp_vis_buster_held = sim::navi_ref(&ctx.snap, other)
        .filter(|&r| sim::seen_to(&ctx.snap, r, side))
        .and_then(|r| ctx.snap.objects.get(r).actor)
        .is_some_and(|aid| {
            let a = ctx.snap.actors.get(aid);
            a.buster.is_some_and(|w| ctx.snap.content.weapon(w).held)
        });

    let snapshot_dimmed = ctx.snap.is_dimmed();
    let mut sim = sim::sanitize_snapshot(ctx.snap, side, rng.next_u64());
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

    let (can_b_charge, buster_held) = sim::navi_ref(&sim, side)
        .and_then(|r| sim.objects.get(r).actor)
        .map_or((false, false), |aid| {
            let a = sim.actors.get(aid);
            let can_c = !a.status.contains(nettai_battle::actor::ActorStatus::NO_CHARGE)
                && (a.charge_shot.is_some() || a.b_charge_time.is_some());
            let held_w = a.buster.is_some_and(|w| sim.content.weapon(w).held);
            (can_c, held_w)
        });
    let keep_b = ctx.past_inputs.last().copied().unwrap_or(Keys::empty()) & Keys::B;
    let keep_a = ctx.past_inputs.last().copied().unwrap_or(Keys::empty()) & Keys::A;
    let charging_a = keep_a.contains(Keys::A) && sim::a_chargeable(&sim, side);
    let keep_hold = if charging_a {
        Keys::A
    } else if can_b_charge || buster_held {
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

    let root_extra = ObservationExtras {
        delay: knobs.delay,
        log,
        enemy_stationary_ticks: ctx.enemy_stationary_ticks,
        own_stationary_ticks: ctx.own_stationary_ticks,
        memory: ctx.memory,
        ..ObservationExtras::default()
    };
    let inactive = !sim::fight_runs(&sim) || sim::navi_ref(&sim, side).is_none();
    if (inactive || sim.is_dimmed()) && let Some(dst) = record.as_deref_mut() {
        // Special protocol decisions can return before the normal inference pass.
        observe::encode(&sim, side, names, &root_extra, dst);
    }
    if inactive {
        return FightDecision {
            action: stand_action,
            first: keep_b,
            after: keep_b,
            first_ticks: knobs.k as u8,
            cmd_queue: Vec::new(),
            cmd_dimmed_only: false,
            pi_search: fallback_pi,
            v_search: 0.0,
            onpolicy_safe_mask: 0,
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
                snapshot_dimmed,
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
                return FightDecision {
                    action: a,
                    first,
                    after,
                    first_ticks,
                    cmd_queue,
                    cmd_dimmed_only: true,
                    pi_search: pi,
                    v_search: v,
                    onpolicy_safe_mask: 0,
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
                let v_base = eval_leaf(&b_leaf, side, names, knobs, b_log, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch);
                let (c_leaf, c_log) = rollout_battle(&sim, side, Keys::A | keep_b, 2, keep_b, Keys::empty(), knobs.k, 24, cut_cap, log);
                let v_cut = eval_leaf(&c_leaf, side, names, knobs, c_log, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch);
                let cut_action = act::fight_action(Keys::A | keep_b) as usize;
                let mut q = [f32::NEG_INFINITY; spec::FIGHT_ACTIONS];
                q[stand_action] = v_base;
                q[cut_action] = v_cut;
                let pi_v = softmax_probs(&q, ctx.search_temp);
                let mut pi = [0.0f32; spec::FIGHT_ACTIONS];
                pi.copy_from_slice(&pi_v);
                if !c_leaf.is_dimmed() && v_cut > v_base + 0.01 {
                    return FightDecision {
                        action: cut_action,
                        first: Keys::A | keep_b,
                        after: keep_b,
                        first_ticks: 2,
                        cmd_queue: Vec::new(),
                        cmd_dimmed_only: false,
                        pi_search: pi,
                        v_search: v_cut,
                        onpolicy_safe_mask: 0,
            protocol_cache: ctx.protocol_cache,
                    };
                }
                return FightDecision {
                    action: stand_action,
                    first: keep_b | keep_a,
                    after: keep_b | keep_a,
                    first_ticks: knobs.k as u8,
                    cmd_queue: Vec::new(),
                    cmd_dimmed_only: false,
                    pi_search: pi,
                    v_search: v_base,
                    onpolicy_safe_mask: 0,
            protocol_cache: ctx.protocol_cache,
                };
            }
        }
        // Passive wait while dimmed.
        let root_obs = record.unwrap_or_else(|| {
            observe::encode(&sim, side, names, &root_extra, obs);
            obs
        });
        let root_out = net.forward(root_obs, Heads::Value, scratch);
        return FightDecision {
            action: stand_action,
            first: keep_b | keep_a,
            after: keep_b | keep_a,
            first_ticks: knobs.k as u8,
            cmd_queue: Vec::new(),
            cmd_dimmed_only: false,
            pi_search: fallback_pi,
            v_search: root_out.value,
            onpolicy_safe_mask: 0,
            protocol_cache: ctx.protocol_cache,
        };
    }

    // 3. Normal fight: root NN pass -> (V_root, fight prior, opponent action predictor).
    let root_obs = record.unwrap_or(&mut *obs);
    observe::encode(&sim, side, names, &root_extra, root_obs);
    let root = net.forward(root_obs, Heads::FightRoot, scratch);
    let fight_logits = root.fight.unwrap();
    let opp_logits = root.opp.unwrap();
    let viz_root = viz_sink.map(|_| {
        let (pa, act) = net.extract_viz(root_obs, side, scratch);
        let fl = if net.has_fast_leaf() {
            net.eval_fast_leaf(root_obs).map(|(fh, wl)| fh + 0.15 * wl.tanh())
        } else {
            None
        };
        (pa, act, fl)
    });

    // Easy / pure-policy mode (zero rollouts).
    if knobs.candidates == 0 {
        let a = choose(&fight_logits, knobs.temperature, knobs.epsilon, knobs.greedy, &mut rng).unwrap_or(stand_action);
        let held = act::fight_buttons(a as i32);
        let pi_v = softmax_probs(&fight_logits, knobs.temperature);
        let mut pi = [0.0f32; spec::FIGHT_ACTIONS];
        pi.copy_from_slice(&pi_v);
        if let (Some(sink), Some((pa, act, fl))) = (viz_sink, viz_root) {
            let empty_q = [f32::NEG_INFINITY; spec::FIGHT_ACTIONS];
            publish_fight_viz(
                sink, &sim, side, knobs, elapsed_us(), VizPhase::Fight, root.value, root.value, fl, pa, act,
                &fight_logits, &opp_logits, &empty_q, a, "POLICY",
            );
        }
        return FightDecision {
            action: a,
            first: held,
            after: held & (Keys::B | Keys::A),
            first_ticks: knobs.k as u8,
            cmd_queue: Vec::new(),
            cmd_dimmed_only: false,
            pi_search: pi,
            v_search: root.value,
            onpolicy_safe_mask: 0,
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
        let ep_opt = sim::enemy_seen_panel(&sim, side);
        let o_air = sim::navi_status(&sim, other).contains(nettai_battle::collision::StatusFlags::AIRSHOE);
        let mut best_di: Option<usize> = None;
        let mut best_p = 0.0f32;
        for (di, &p) in dir_p.iter().enumerate() {
            if p <= best_p {
                continue;
            }
            let walkable = ep_opt.is_none_or(|ep| {
                sim::stepped_pos(other, ep, dirs[di])
                    .is_some_and(|(nx, ny)| sim::walkable_panel(&sim, other, nx, ny, o_air))
            });
            if walkable {
                best_p = p;
                best_di = Some(di);
            }
        }
        if let Some(di) = best_di
            && best_p >= 0.25
        {
            let w1 = best_p.min(0.45);
            vec![(Keys::empty(), 1.0 - w1), (dirs[di], w1)]
        } else {
            vec![(Keys::empty(), 1.0)]
        }
    };

    // 5. Select top-K candidate fight actions from `fight_logits` (+ stand + A if holding chip).
    let mut log_pi = log_softmax(&fight_logits);
    if knobs.prior_clamp > 0.0 {
        let floor = -knobs.prior_clamp;
        for lp in &mut log_pi {
            if *lp < floor {
                *lp = floor;
            }
        }
    }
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
    let fast_leaf_fight = (net.has_state_eval() && (knobs.eval_win_weight > 0.0 || knobs.leaf_v_weight > 0.0))
        || (knobs.leaf_v_weight > 0.0 && net.has_fast_leaf_fight());
    let mut cached_leaves: [Option<(Battle, AttackHistory)>; spec::FIGHT_ACTIONS] = std::array::from_fn(|_| None);
    let (opp0, wt0) = opp_branches[0];
    let action_plan = |a: usize| -> (Keys, u32, Keys) {
        let h = act::fight_buttons(a as i32);
        if charging_a {
            let after = if h.contains(Keys::A) { Keys::A } else if can_b_charge || buster_held { h & Keys::B } else { Keys::empty() };
            (h, knobs.k, after)
        } else if h.contains(Keys::A) {
            // Crisp 2-tick tap so `Keys::A` ALWAYS releases before the next `k`-tick decision!
            // Essential for `a_chargeable` Crosses / Souls / Beast Out (which fire on `Keys::A`
            // release — holding for full `k` ticks caused consecutive `fire_a` decisions to hold
            // `Keys::A` continuously without ever releasing the chip!).
            let after = if can_b_charge || buster_held { h & Keys::B } else { Keys::empty() };
            (h, 2.min(knobs.k.saturating_sub(1).max(1)), after)
        } else if !can_b_charge && !buster_held && h.contains(Keys::B) {
            // Non-B-chargeable, non-held buster: crisp 2-tick rising-edge tap so `B` releases
            // before the next `k`-tick decision and can re-trigger! (Held rapid busters like
            // Beast Out use `weapon.held == true` and fire continuously while `Keys::B` is held.)
            (h, 2, Keys::empty())
        } else {
            (h, knobs.k, if can_b_charge || buster_held { h & Keys::B } else { Keys::empty() })
        }
    };
    let dir_mask = Keys::UP | Keys::DOWN | Keys::LEFT | Keys::RIGHT;
    let idle_now = sim::navi_idle(&sim, side);
    let cur_panel_now = sim::navi_panel(&sim, side);
    let air_shoe_now = sim::navi_status(&sim, side).contains(nettai_battle::collision::StatusFlags::AIRSHOE);
    // Ensure stand_action is evaluated first when pruning unwalkable moves so its score is ready.
    if knobs.prune_unwalkable
        && let Some(pos) = cands.iter().position(|&a| a == stand_action)
        && pos != 0
    {
        cands.swap(0, pos);
    }
    let has_back_sp_now = sim::navi_ref(&sim, side)
        .and_then(|r| sim.objects.get(r).actor)
        .is_some_and(|aid| {
            let a = sim.actors.get(aid);
            a.back_special.is_some() && a.back_special_cooldown == 0
        });
    let mut reuse = Continuations::default();
    for &a in &cands {
        let (held, fticks, after) = action_plan(a);
        if knobs.prune_unwalkable && a != stand_action && idle_now && let Some(cp) = cur_panel_now {
            let dir = held & dir_mask;
            let is_back_sp_try = held == (Keys::LEFT | Keys::B) && has_back_sp_now && !keep_b.contains(Keys::B);
            if !dir.is_empty() && !held.contains(Keys::A) && !is_back_sp_try {
                let walkable = sim::stepped_pos(side, cp, dir)
                    .is_some_and(|(nx, ny)| sim::walkable_panel(&sim, side, nx, ny, air_shoe_now));
                if !walkable && (held & !dir_mask) == keep_hold && primary_v[stand_action].is_finite() {
                    let v0 = primary_v[stand_action];
                    primary_v[a] = v0;
                    best_v_per_a[a] = v0;
                    q_scores[a] = v0 + knobs.prior * log_pi[a];
                    continue;
                }
            }
        }
        let pure_action = !held.intersects(dir_mask) || held == (Keys::LEFT | Keys::B);
        let want_cache = (!fast_leaf_fight && knobs.candidates >= 6
            && (a == stand_action
                || (pure_action
                    && (held.contains(Keys::A)
                        || (keep_b.contains(Keys::B) && !held.contains(Keys::B) && (b_full || !can_b_charge))
                        || held == (Keys::LEFT | Keys::B)))))
            || (knobs.invuln_guard_v2 && (a == stand_action || held.contains(Keys::A)));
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
            &ctx.memory,
            names,
            net,
            obs,
            scratch,
            if want_cache { Some(&mut cached_leaves[a]) } else { None },
            if !want_cache && !held.contains(Keys::A) && !after.contains(Keys::A) && opp0.is_empty()
                && fticks <= knobs.k && knobs.horizon >= 24 {
                Some(&mut reuse)
            } else {
                None
            },
        );
        let mut v0 = v0;
        // Optional post-recovery 1-step dodge (`post_dodge`): if an immediate attack recovers early
        // before `horizon - 10` and standing still afterward takes damage, test 1-step cardinal dodges
        // at recovery so fast attacks aren't falsely rejected by frozen-rollout damage.
        if knobs.post_dodge
            && idle_now
            && (held.contains(Keys::A) || (keep_b.contains(Keys::B) && !held.contains(Keys::B) && b_full))
        {
            let root_hp_d = eff_hp_diff_only(&sim, side);
            let own_hp0 = sim::navi_hp(&sim, side);
            if v0 < knobs.horizon.min(1) as f32 * 0.0 + net.pure_hp_value_scale().unwrap_or(2.5) * root_hp_d + 0.25 {
                let mut mid = sim.clone();
                let mut mid_log = log;
                let mut t = 0u32;
                let mut undimmed = 0u32;
                let mut saw_busy = false;
                let mut rec_ok = false;
                let me = side as usize;
                let other_idx = other as usize;
                let opp0_hold = opp0 & (Keys::B | Keys::A);
                while undimmed + 12 < knobs.horizon && t < 160 {
                    let mut press = [Keys::empty(); 2];
                    press[me] = if t < fticks { held } else { after };
                    press[other_idx] = if t < knobs.k { opp0 } else { opp0_hold };
                    if !sim::step_battle(&mut mid, press) { break; }
                    mid_log.push(&mid);
                    t += 1;
                    if !mid.is_dimmed() { undimmed += 1; }
                    if mid.round_end().is_some() || !sim::fight_runs(&mid) { break; }
                    if !sim::navi_idle(&mid, side) { saw_busy = true; }
                    if saw_busy && t >= fticks && !mid.is_dimmed() && sim::navi_idle(&mid, side) {
                        rec_ok = true;
                        break;
                    }
                }
                if rec_ok && sim::navi_hp(&mid, side) >= own_hp0 {
                    let rem_h = knobs.horizon.saturating_sub(undimmed).max(12);
                    let (st_leaf, _) = rollout_battle(&mid, side, after, knobs.k, after, opp0_hold, knobs.k, rem_h, knobs.cap, mid_log);
                    if sim::navi_hp(&st_leaf, side) < own_hp0
                        && let Some(mp) = sim::navi_panel(&mid, side)
                    {
                        let air = sim::navi_status(&mid, side).contains(nettai_battle::collision::StatusFlags::AIRSHOE);
                        let mut best_pd = v0;
                        for dir in [Keys::UP, Keys::DOWN, Keys::LEFT, Keys::RIGHT] {
                            if sim::stepped_pos(side, mp, dir)
                                .is_some_and(|(nx, ny)| sim::walkable_panel(&mid, side, nx, ny, air))
                            {
                                let (dleaf, dlog) = rollout_battle(&mid, side, dir | after, knobs.k, after, opp0_hold, knobs.k, rem_h, knobs.cap, mid_log);
                                let vd = eval_leaf(&dleaf, side, names, knobs, dlog, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch);
                                best_pd = best_pd.max(vd);
                            }
                        }
                        if best_pd > v0 {
                            v0 = v0 + 0.90 * (best_pd - v0);
                        }
                    }
                }
            }
        }
        // Optional 2-chip combo lookahead (`combo_chip2`): when idle and firing Chip 1 with >=2 chips
        // in hand, if Chip 1 recovers before `horizon - 14`, also evaluate firing Chip 2 (or 1-step
        // forward + Chip 2) so setup/dispel/panel/elemental combos realize exact engine physics.
        if knobs.combo_chip2
            && idle_now
            && held.contains(Keys::A)
            && sim.hands[side as usize].remaining() >= 2
        {
            let mut mid = sim.clone();
            let mut mid_log = log;
            let mut t = 0u32;
            let mut undimmed = 0u32;
            let mut saw_busy = false;
            let mut rec_ok = false;
            let me = side as usize;
            let other_idx = other as usize;
            let opp0_hold = opp0 & (Keys::B | Keys::A);
            while undimmed + 14 < knobs.horizon && t < 240 {
                let mut press = [Keys::empty(); 2];
                press[me] = if t < fticks { held } else { after };
                press[other_idx] = if t < knobs.k { opp0 } else { opp0_hold };
                if !sim::step_battle(&mut mid, press) { break; }
                mid_log.push(&mid);
                t += 1;
                if !mid.is_dimmed() { undimmed += 1; }
                if mid.round_end().is_some() || !sim::fight_runs(&mid) { break; }
                if !sim::navi_idle(&mid, side) { saw_busy = true; }
                if saw_busy && t >= fticks && !mid.is_dimmed() && sim::navi_idle(&mid, side) {
                    rec_ok = true;
                    break;
                }
            }
            if rec_ok && mid.hands[me].remaining() > 0 {
                let rem_h = knobs.horizon.saturating_sub(undimmed).max(24);
                let (c2_leaf, c2_log) = rollout_battle(&mid, side, Keys::A | after, 2, after, opp0_hold, knobs.k, rem_h, knobs.cap, mid_log);
                let mut v_c2 = eval_leaf(&c2_leaf, side, names, knobs, c2_log, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch);
                let c2_dim = mid.hands[me]
                    .next_chip()
                    .is_some_and(|c| mid.content.chip(c).flags.contains(ChipFlags::DIMMING));
                if !c2_dim && knobs.evade_weight > 0.0 && v_c2 > v0 {
                    v_c2 = evasion_checked_attack(
                        &mid, side, Keys::A | after, 2, after, opp0_hold, v_c2, v0, knobs.evade_weight,
                        knobs, rem_h, mid_log, ctx.enemy_stationary_ticks, &ctx.memory, names, net, obs, scratch,
                    );
                }
                if v_c2 > v0 + 0.02 {
                    v0 = v0 + 0.90 * (v_c2 - v0);
                }
            }
        }
        primary_v[a] = v0;
        best_v_per_a[a] = v0;
        q_scores[a] = v0 + knobs.prior * log_pi[a];
        best_v_only = best_v_only.max(v0);
    }

    drop(reuse);

    // Optional invuln-wait lookahead (`wait_invuln`): when the opponent is visibly flashing,
    // invulnerable, or invisible and we hold a chip, also evaluate `STAND(12t/20t) -> A` so
    // waiting for invulnerability to expire cleanly beats wasting a chip into invuln frames.
    if knobs.wait_invuln
        && idle_now
        && sim.hands[side as usize].remaining() > 0
        && primary_v[stand_action].is_finite()
        && sim::navi_ref(&sim, other).is_some_and(|r| sim::seen_to(&sim, r, side))
        && sim::navi_status(&sim, other).intersects(
            nettai_battle::collision::StatusFlags::FLASHING
                | nettai_battle::collision::StatusFlags::INVULNERABLE
                | nettai_battle::collision::StatusFlags::INVISIBLE,
        )
    {
        let opp0_hold = opp0 & (Keys::B | Keys::A);
        let me = side as usize;
        let other_idx = other as usize;
        let mut best_wait = primary_v[stand_action];
        for wait_t in [12u32, 20u32] {
            let mut mid = sim.clone();
            let mut mid_log = log;
            let mut und = 0u32;
            let mut t = 0u32;
            while und < wait_t && t < 80 {
                let mut press = [Keys::empty(); 2];
                press[me] = keep_hold;
                press[other_idx] = if t < knobs.k { opp0 } else { opp0_hold };
                if !sim::step_battle(&mut mid, press) { break; }
                mid_log.push(&mid);
                t += 1;
                if !mid.is_dimmed() { und += 1; }
                if mid.round_end().is_some() || !sim::fight_runs(&mid) { break; }
            }
            if sim::fight_runs(&mid) && !mid.is_dimmed() && sim::navi_idle(&mid, side) && mid.hands[me].remaining() > 0 {
                let rem_h = knobs.horizon.saturating_sub(wait_t / 2).max(28);
                let (wl, wlog) = rollout_battle(&mid, side, Keys::A | keep_b, 2, keep_hold, opp0_hold, knobs.k, rem_h, knobs.cap, mid_log);
                let mut vw = eval_leaf(&wl, side, names, knobs, wlog, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch);
                let w_dim = mid.hands[me]
                    .next_chip()
                    .is_some_and(|c| mid.content.chip(c).flags.contains(ChipFlags::DIMMING));
                if !w_dim && knobs.evade_weight > 0.0 && vw > primary_v[stand_action] {
                    vw = evasion_checked_attack(
                        &mid, side, Keys::A | keep_b, 2, keep_hold, opp0_hold, vw, primary_v[stand_action],
                        knobs.evade_weight, knobs, rem_h, mid_log, ctx.enemy_stationary_ticks, &ctx.memory, names, net, obs, scratch,
                    );
                }
                let vd = primary_v[stand_action] + 0.94 * (vw - primary_v[stand_action]);
                best_wait = best_wait.max(vd);
            }
        }
        if best_wait > best_v_per_a[stand_action] {
            best_v_per_a[stand_action] = best_wait;
            q_scores[stand_action] = best_wait + knobs.prior * log_pi[stand_action];
            best_v_only = best_v_only.max(best_wait);
        }
    }

    // Pass 1b: adversarial evasion check on immediate non-dimming attacking candidates (`fire_a`, full `B` release)
    // so whiffable slow/telegraphed attacks are discounted symmetrically against unavoidable/punish hits.
    // Precious Battle Chips (`Keys::A`) use full `evade_weight`, while free renewable B-charge caps at `0.35`.
    let next_is_dimming = sim.hands[side as usize]
        .next_chip()
        .is_some_and(|c| sim.content.chip(c).flags.contains(ChipFlags::DIMMING));
    let chip_evade_w = knobs.evade_weight;
    let b_evade_w = knobs.evade_weight.min(0.35);
    if knobs.evade_weight > 0.0 && primary_v[stand_action].is_finite() {
        let base_s = primary_v[stand_action];
        for &a in &cands {
            let (held, fticks, after) = action_plan(a);
            let is_chip_atk = held.contains(Keys::A) && !next_is_dimming;
            let is_b_atk = keep_b.contains(Keys::B) && !held.contains(Keys::B) && b_full;
            if (!is_chip_atk && !is_b_atk) || primary_v[a] <= base_s + 0.025 {
                continue;
            }
            let ew = if is_chip_atk { chip_evade_w } else { b_evade_w };
            let ve = evasion_checked_attack(
                &sim,
                side,
                held,
                fticks,
                after,
                opp0 & (Keys::B | Keys::A),
                primary_v[a],
                base_s,
                ew,
                knobs,
                knobs.horizon,
                log,
                ctx.enemy_stationary_ticks,
                &ctx.memory,
                names,
                net,
                obs,
                scratch,
            );
            primary_v[a] = ve;
            best_v_per_a[a] = ve;
            q_scores[a] = ve + knobs.prior * log_pi[a];
        }
        best_v_only = cands.iter().map(|&a| best_v_per_a[a]).fold(f32::NEG_INFINITY, f32::max);
    }

    // Pass 1c: Unified 6-layer Transformer strategic leaf critic (`V_strat` via `eval_hp_delta`) when
    // `leaf_v_weight > 0.0` AND `fl_out[1]` fast strategic leaf critic is not already active inside
    // `eval_leaf`: evaluates non-HP strategic value delta across cached state-changing actions
    // BEFORE §6 BFS so Pass-1 and §6 BFS (`step -> fire_a`) stay 100% consistent with zero dance loops!
    let strat_active = !fast_leaf_fight && knobs.candidates >= 6 && knobs.leaf_v_weight > 0.0 && cached_leaves[stand_action].is_some();
    let strat_clamp = if knobs.leaf_v_clamp > 0.0 { knobs.leaf_v_clamp } else { 0.30 };
    let mut stand_strat_hd: Option<f32> = None;
    if strat_active {
        let base_s = primary_v[stand_action];
        let (ref sleaf, slog) = *cached_leaves[stand_action].as_ref().unwrap();
        let shd = eval_hp_delta(sleaf, side, names, knobs.delay, slog, ctx.enemy_stationary_ticks, &ctx.memory, net, obs, scratch);
        stand_strat_hd = Some(shd);
        for &a in &cands {
            if a == stand_action || best_v_per_a[a] < base_s - 0.015 {
                continue;
            }
            let Some((ref aleaf, alog)) = cached_leaves[a] else { continue };
            let ahd = eval_hp_delta(aleaf, side, names, knobs.delay, alog, ctx.enemy_stationary_ticks, &ctx.memory, net, obs, scratch);
            let bonus = (knobs.leaf_v_weight * (ahd - shd)).clamp(-strat_clamp, strat_clamp);
            primary_v[a] += bonus;
            best_v_per_a[a] += bonus;
            q_scores[a] += bonus;
        }
        best_v_only = cands.iter().map(|&a| best_v_per_a[a]).fold(f32::NEG_INFINITY, f32::max);
    }

    // Pass 1d: Pure-simulator Defensive Threat Minimax (100% fair, zero heuristics):
    // When the opponent is visibly glowing full B-charge (`charge_glow` visible in delayed `ctx.snap`)
    // or visibly in a continuous held-buster form (e.g. Beast Out), evaluate firing that publicly
    // visible weapon at `t = 0` across `cands` and defensively penalize actions that take damage
    // (`vt < primary_v[a] - 0.02`).
    let mut threat_back_sp_cmd: Option<(Vec<(Keys, u8)>, f32, usize)> = None;
    let threat_b_active = opp_vis_b_charge_full || (knobs.threat_charging && opp_vis_b_charging);
    let threat_w = if !opp_vis_b_charge_full && knobs.threat_charging && opp_vis_b_charging {
        0.65 * knobs.threat_weight
    } else {
        knobs.threat_weight
    };
    if threat_w > 0.0
        && knobs.candidates >= 6
        && sim::navi_idle(&sim, other)
        && sim::navi_ref(&sim, other).is_some_and(|r| sim::seen_to(&sim, r, side))
        && (threat_b_active || opp_vis_buster_held)
    {
        let mut threat_sim_opt: Option<(Battle, Keys)> = None;
        if threat_b_active {
            let mut tsim = sim.clone();
            if let Some(r) = sim::navi_ref(&tsim, other)
                && let Some(aid) = tsim.objects.get(r).actor
                && tsim.actors.get(aid).charge_shot.is_some()
            {
                let a = tsim.actors.get_mut(aid);
                a.charge_source = 2;
                a.charge_level = 2;
                a.requests.insert(nettai_battle::actor::Requests::B_HELD);
                a.pad.held.insert(Keys::B);
                a.pad.previous.insert(Keys::B);
                threat_sim_opt = Some((tsim, Keys::empty()));
            }
        } else if opp_vis_buster_held {
            threat_sim_opt = Some((sim.clone(), Keys::B));
        }
        if let Some((threat_sim, threat_opp_keys)) = threat_sim_opt {
            let threat_h = if knobs.threat_horizon > 0 {
                knobs.threat_horizon.min(knobs.horizon)
            } else {
                knobs.horizon
            };
            // Optional 1-step enemy row-alignment charge threat (`threat_step`, 100% public visual glow):
            let mut step_threat_sim: Option<Battle> = None;
            if knobs.threat_step
                && opp_vis_b_charge_full
                && let (Some(mp), Some(ep)) = (sim::navi_panel(&threat_sim, side), sim::navi_panel(&threat_sim, other))
                && (ep.y as i16 - mp.y as i16).abs() == 1
            {
                let step_dir = if mp.y < ep.y { Keys::UP } else { Keys::DOWN };
                if sim::stepped_pos(other, ep, step_dir).is_some_and(|(nx, ny)| sim::walkable_panel(&threat_sim, other, nx, ny, false)) {
                    let mut st_sim = threat_sim.clone();
                    let mut moved_opp = false;
                    for t_o in 0..10u32 {
                        let mut p = [Keys::empty(); 2];
                        p[side as usize] = keep_hold;
                        p[other as usize] = if t_o < 4 { step_dir | Keys::B } else { Keys::B };
                        if !sim::step_battle(&mut st_sim, p) { break; }
                        if st_sim.round_end().is_some() || !sim::fight_runs(&st_sim) || st_sim.is_dimmed() { break; }
                        if sim::navi_panel(&st_sim, other) != Some(ep) { moved_opp = true; }
                        if moved_opp && sim::navi_idle(&st_sim, other) { break; }
                    }
                    if moved_opp && sim::navi_idle(&st_sim, other) {
                        step_threat_sim = Some(st_sim);
                    }
                }
            }
            let mut stand_threatened = false;
            for &a in &cands {
                if !primary_v[a].is_finite() {
                    continue;
                }
                let (held, fticks, after) = action_plan(a);
                let mut vt = rollout_and_eval_attack(
                    &threat_sim,
                    side,
                    held,
                    fticks,
                    after,
                    threat_opp_keys,
                    knobs,
                    threat_h,
                    log,
                    ctx.enemy_stationary_ticks,
                    &ctx.memory,
                    names,
                    net,
                    obs,
                    scratch,
                );
                if let Some(ref st_sim) = step_threat_sim {
                    let vt2 = rollout_and_eval_attack(
                        st_sim,
                        side,
                        held,
                        fticks,
                        after,
                        Keys::empty(),
                        knobs,
                        threat_h.saturating_sub(8).max(24),
                        log,
                        ctx.enemy_stationary_ticks,
                        &ctx.memory,
                        names,
                        net,
                        obs,
                        scratch,
                    );
                    vt = vt.min(vt2);
                }
                if vt < primary_v[a] - 0.02 {
                    if a == stand_action {
                        stand_threatened = true;
                    }
                    let vd = (1.0 - threat_w) * primary_v[a] + threat_w * vt;
                    primary_v[a] = vd;
                    best_v_per_a[a] = vd;
                    q_scores[a] = vd + knobs.prior * log_pi[a];
                }
            }
            // Rising-edge `B+Back` (`Shield`/`Reflect`/`AntiDmg`) defense against visible full B-charge / held buster:
            // Only runs when standing is actually threatened and opponent is at FULL charge (or held buster),
            // so Shield/Reflect frame windows align with an immediate shot and zero cost on non-threat ticks.
            if knobs.threat_back_sp
                && stand_threatened
                && has_back_sp_now
                && idle_now
                && (opp_vis_b_charge_full || opp_vis_buster_held)
            {
                let act_idx = act::fight_action(Keys::LEFT | Keys::B) as usize;
                let queue: Vec<(Keys, u8)> = if keep_b.contains(Keys::B) {
                    vec![(Keys::empty(), 1), (Keys::LEFT | Keys::B, 2)]
                } else {
                    vec![(Keys::LEFT | Keys::B, 2)]
                };
                let (b_leaf, b_log) = rollout_sequence(&sim, side, &queue, keep_b, opp0, knobs.k, threat_h, knobs.cap, log);
                let v_base_bs = eval_leaf(&b_leaf, side, names, knobs, b_log, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch);
                let (t_leaf, t_log) = rollout_sequence(&threat_sim, side, &queue, keep_b, threat_opp_keys, knobs.k, threat_h, knobs.cap, log);
                let v_thr_bs = eval_leaf(&t_leaf, side, names, knobs, t_log, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch);
                let v_bs = (1.0 - threat_w) * v_base_bs + threat_w * v_thr_bs;
                let q_bs = v_bs + knobs.prior * log_pi[act_idx];
                if v_bs > primary_v[stand_action] + 0.02 {
                    threat_back_sp_cmd = Some((queue, q_bs, act_idx));
                }
            }
            best_v_only = cands.iter().map(|&a| best_v_per_a[a]).fold(f32::NEG_INFINITY, f32::max);
        }
    }

    // Pass 2: refine top candidates + stand_action against secondary opponent branch with exact
    // lazy branch-and-bound so an un-evaluated candidate can never accidentally leapfrog evaluated ones.
    if opp_branches.len() >= 2 {
        let (opp1, wt1) = opp_branches[1];
        let mut evaluated = [false; spec::FIGHT_ACTIONS];
        let eval_one = |a: usize,
                        evaluated: &mut [bool; spec::FIGHT_ACTIONS],
                        best_v_per_a: &mut [f32; spec::FIGHT_ACTIONS],
                        q_scores: &mut [f32; spec::FIGHT_ACTIONS],
                        obs: &mut Observation,
                        scratch: &mut Scratch| {
            let (held, fticks, after) = action_plan(a);
            let v1 = rollout_and_eval_attack(&sim, side, held, fticks, after, opp1, knobs, knobs.horizon, log, ctx.enemy_stationary_ticks, &ctx.memory, names, net, obs, scratch);
            let ev = wt0 * primary_v[a] + wt1 * v1;
            best_v_per_a[a] = ev;
            q_scores[a] = ev + knobs.prior * log_pi[a];
            evaluated[a] = true;
        };
        let mut seed_cands = cands.clone();
        seed_cands.sort_by(|&a, &b| q_scores[b].total_cmp(&q_scores[a]));
        for &a in seed_cands.iter().take(3) {
            if !evaluated[a] && primary_v[a].is_finite() {
                eval_one(a, &mut evaluated, &mut best_v_per_a, &mut q_scores, obs, scratch);
            }
        }
        if !evaluated[stand_action] && primary_v[stand_action].is_finite() {
            eval_one(stand_action, &mut evaluated, &mut best_v_per_a, &mut q_scores, obs, scratch);
        }
        // Lazily evaluate any remaining candidate that would now beat the best evaluated candidate.
        loop {
            let best_a = cands
                .iter()
                .copied()
                .filter(|&a| q_scores[a].is_finite())
                .max_by(|&a, &b| q_scores[a].total_cmp(&q_scores[b]));
            let Some(a) = best_a else { break };
            if evaluated[a] || !primary_v[a].is_finite() {
                break;
            }
            eval_one(a, &mut evaluated, &mut best_v_per_a, &mut q_scores, obs, scratch);
        }
        best_v_only = cands.iter().map(|&a| best_v_per_a[a]).fold(f32::NEG_INFINITY, f32::max);
    }

    // Pass 2b: Lean Simultaneous 2-Player Quantal-Minimax Fight Search (`sim_2p_weight > 0`, 100% fair public info):
    // When the visibly observed opponent is idle and can react/reposition, evaluates our top candidates
    // (with exact lazy branch-and-bound) against `opp_0 = stationary` + up to 2 highest-probability
    // walkable cardinal opponent moves from `opp_logits`, tilting weights toward the opponent's best
    // response (`w_i ∝ p_i * exp(-4.0 * (V(a, o_i) - v_min))`). Naturally penalizes whiff-prone
    // telegraphed chips into idle opponents while preserving full value for frame-traps / whiff-punishes.
    if knobs.sim_2p_weight > 0.0
        && knobs.candidates >= 6
        && sim::navi_idle(&sim, other)
        && sim::navi_ref(&sim, other).is_some_and(|r| sim::seen_to(&sim, r, side))
    {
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
        let ep_opt = sim::enemy_seen_panel(&sim, side);
        let o_air = sim::navi_status(&sim, other).contains(nettai_battle::collision::StatusFlags::AIRSHOE);
        let mut ranked_dirs: Vec<(Keys, f32)> = Vec::with_capacity(4);
        for (di, &p) in dir_p.iter().enumerate() {
            if p < 0.06 {
                continue;
            }
            let walkable = ep_opt.is_none_or(|ep| {
                sim::stepped_pos(other, ep, dirs[di])
                    .is_some_and(|(nx, ny)| sim::walkable_panel(&sim, other, nx, ny, o_air))
            });
            if walkable {
                ranked_dirs.push((dirs[di], p));
            }
        }
        ranked_dirs.sort_by(|a, b| b.1.total_cmp(&a.1));
        ranked_dirs.truncate(2);
        if !ranked_dirs.is_empty() {
            let sum_m: f32 = ranked_dirs.iter().map(|&(_, p)| p).sum();
            let p_stat = (1.0 - sum_m).max(0.20);
            let sim_h = knobs.horizon.min(40);
            let w2p = knobs.sim_2p_weight.clamp(0.0, 1.0);
            let mut evaluated = [false; spec::FIGHT_ACTIONS];
            let eval_2p = |a: usize,
                           evaluated: &mut [bool; spec::FIGHT_ACTIONS],
                           best_v_per_a: &mut [f32; spec::FIGHT_ACTIONS],
                           q_scores: &mut [f32; spec::FIGHT_ACTIONS],
                           obs: &mut Observation,
                           scratch: &mut Scratch| {
                let (held, fticks, after) = action_plan(a);
                let v_base = best_v_per_a[a];
                let mut vs = [(p_stat, v_base); 3];
                let mut n_br = 1usize;
                let mut v_min = v_base;
                for &(odir, op) in &ranked_dirs {
                    let vm = rollout_and_eval_attack(
                        &sim, side, held, fticks, after, odir, knobs, sim_h, log,
                        ctx.enemy_stationary_ticks, &ctx.memory, names, net, obs, scratch,
                    );
                    vs[n_br] = (op, vm);
                    v_min = v_min.min(vm);
                    n_br += 1;
                }
                let mut w_sum = 0.0f32;
                let mut v_sum = 0.0f32;
                for &(op, vm) in &vs[..n_br] {
                    let w = op * (-4.0 * (vm - v_min)).clamp(-12.0, 0.0).exp();
                    w_sum += w;
                    v_sum += w * vm;
                }
                let v_qre = if w_sum > 1e-6 { v_sum / w_sum } else { v_base };
                let ev = (1.0 - w2p) * v_base + w2p * v_qre;
                best_v_per_a[a] = ev;
                q_scores[a] = ev + knobs.prior * log_pi[a];
                evaluated[a] = true;
            };
            let mut seed_cands = cands.clone();
            seed_cands.sort_by(|&a, &b| q_scores[b].total_cmp(&q_scores[a]));
            for &a in seed_cands.iter().take(4) {
                if !evaluated[a] && primary_v[a].is_finite() {
                    eval_2p(a, &mut evaluated, &mut best_v_per_a, &mut q_scores, obs, scratch);
                }
            }
            if !evaluated[stand_action] && primary_v[stand_action].is_finite() {
                eval_2p(stand_action, &mut evaluated, &mut best_v_per_a, &mut q_scores, obs, scratch);
            }
            loop {
                let best_a = cands
                    .iter()
                    .copied()
                    .filter(|&a| q_scores[a].is_finite())
                    .max_by(|&a, &b| q_scores[a].total_cmp(&q_scores[b]));
                let Some(a) = best_a else { break };
                if evaluated[a] || !primary_v[a].is_finite() {
                    break;
                }
                eval_2p(a, &mut evaluated, &mut best_v_per_a, &mut q_scores, obs, scratch);
            }
            best_v_only = cands.iter().map(|&a| best_v_per_a[a]).fold(f32::NEG_INFINITY, f32::max);
        }
    }

    // 6. Deduplicated shortest-path BFS lookahead over reachable walkable panels (`dist = 1..=3`),
    // discovering exact multi-step chip/charge-shot alignments (and 2-3 step threat escapes when
    // every 1-ply action takes damage) purely via V(leaf) with temporal discounting (`0.96`, `0.92`, `0.88`).
    if knobs.two_ply
        && sim::navi_idle(&sim, side)
        && let Some(start_panel) = sim::navi_panel(&sim, side)
    {
        let root_v = eval_leaf(&sim, side, names, knobs, log, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch);
        let stand_in_danger = if net.has_state_eval() && knobs.eval_win_weight > 0.0 {
            let (st_l, _) = rollout_battle(&sim, side, keep_hold, knobs.k, keep_hold, opp0, knobs.k, knobs.horizon, knobs.cap, log);
            eff_hp_diff_only(&st_l, side) < eff_hp_diff_only(&sim, side) - 0.005
        } else {
            primary_v[stand_action] < root_v - 0.01
        };
        let no_1step_escape = [Keys::UP, Keys::DOWN, Keys::LEFT, Keys::RIGHT].iter().all(|&d| {
            let ma = act::fight_action(d | keep_hold) as usize;
            !primary_v[ma].is_finite() || primary_v[ma] < root_v - 0.01
        });
        let under_threat = stand_in_danger && no_1step_escape;
        let has_chip = sim.hands[side as usize].remaining() > 0;
        let b_mid_or_full = keep_b.contains(Keys::B)
            && sim::navi_ref(&sim, side)
                .and_then(|r| sim.objects.get(r).actor)
                .is_some_and(|aid| {
                    let a = sim.actors.get(aid);
                    a.charge_source == 2 && a.charge_level >= 1
                });
        let ready_a = charging_a;
        if has_chip || b_mid_or_full || buster_held || ready_a || under_threat {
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
                    let mut follow_keys_list = [Keys::empty(); 4];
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
                        } else if buster_held && ndist <= 2 {
                            // Continuous held rapid-fire buster (e.g. Beast Out `weapon.held == true`):
                            // test stepping onto an aligned panel and holding `B`!
                            follow_keys_list[n_follow] = Keys::B;
                            n_follow += 1;
                        }
                    }
                    let follow_horizon = knobs.horizon.saturating_sub(4 * ndist as u32).max(24);
                    let gamma = match ndist {
                        1 => 0.96,
                        2 => 0.92,
                        3 => 0.88,
                        4 => 0.84,
                        _ => 0.80,
                    };
                    for &follow_keys in &follow_keys_list[..n_follow] {
                        let want_strat = strat_active && follow_keys.contains(Keys::A);
                        let mut fleaf_slot: Option<(Battle, AttackHistory)> = None;
                        let follow_fticks = if follow_keys.contains(Keys::A) { 2 } else { knobs.k };
                        let v_raw = rollout_and_eval_attack_delayed_leaf(
                            &mid,
                            side,
                            follow_keys,
                            follow_fticks,
                            follow_keys & Keys::B,
                            opp0_hold,
                            0,
                            knobs,
                            follow_horizon,
                            mid_log,
                            ctx.enemy_stationary_ticks,
                            &ctx.memory,
                            names,
                            net,
                            obs,
                            scratch,
                            if want_strat { Some(&mut fleaf_slot) } else { None },
                            None,
                        );
                        let is_follow_chip = follow_keys.contains(Keys::A) && !next_is_dimming;
                        let is_follow_b = (keep_b.contains(Keys::B) && !follow_keys.contains(Keys::B) && mid_b_full)
                            || (buster_held && follow_keys == Keys::B);
                        let is_follow_atk = is_follow_chip || is_follow_b;
                        // Exact branch-and-bound: evasion check can only lower `v_raw`, so skip it
                        // whenever `v_raw` (even with max `V_strat` bonus) cannot beat `q_scores[move_a]`.
                        // Runs symmetrically across all BFS depths (`ndist = 1..=3`) so `ndist >= 2`
                        // never gets an undiscounted stationary score that beats immediate `fire_a`!
                        let v_upper = v_raw + if want_strat { strat_clamp } else { 0.0 };
                        let vd_upper = if v_upper > primary_v[move_a] {
                            primary_v[move_a] + gamma * (v_upper - primary_v[move_a])
                        } else {
                            v_upper
                        };
                        let q_upper = vd_upper + knobs.prior * log_pi[move_a];
                        let mut v_step = if is_follow_atk
                            && knobs.evade_weight > 0.0
                            && q_upper > q_scores[move_a]
                        {
                            let ew = if is_follow_chip { chip_evade_w } else { b_evade_w };
                            evasion_checked_attack(
                                &mid,
                                side,
                                follow_keys,
                                follow_fticks,
                                follow_keys & Keys::B,
                                opp0_hold,
                                v_raw,
                                primary_v[move_a],
                                ew,
                                knobs,
                                follow_horizon,
                                mid_log,
                                ctx.enemy_stationary_ticks,
                                &ctx.memory,
                                names,
                                net,
                                obs,
                                scratch,
                            )
                        } else {
                            v_raw
                        };
                        // Keep 2-ply `step -> fire_a` strictly consistent with Pass-1c 6-layer Transformer
                        // `V_strat` (`eval_hp_delta`) ONLY when branch-and-bound passes so chip conservation
                        // never creates a `step -> fire` dance loop!
                        if q_upper > q_scores[move_a]
                            && let (Some((fl_b, fl_log)), Some(shd)) = (fleaf_slot.as_ref(), stand_strat_hd)
                        {
                            let fhd = eval_hp_delta(fl_b, side, names, knobs.delay, *fl_log, ctx.enemy_stationary_ticks, &ctx.memory, net, obs, scratch);
                            v_step += (knobs.leaf_v_weight * (fhd - shd)).clamp(-strat_clamp, strat_clamp);
                        }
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
        && (sim.hands[side as usize].remaining() >= 2 || (knobs.combo_v2 && sim.hands[side as usize].remaining() >= 1 && keep_b.contains(Keys::B)))
    {
        let fire_a = act::fight_action(Keys::A | keep_b) as usize;
        let base_v = primary_v[stand_action];
        let combo_eligible = if knobs.combo_v2 {
            primary_v[fire_a].is_finite() && primary_v[fire_a] <= base_v + 0.30
        } else {
            primary_v[fire_a].is_finite()
                && primary_v[fire_a] <= base_v + 0.02
                && primary_v[fire_a] >= base_v - 0.015
        };
        if combo_eligible {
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
                press[me] = if t < 2 { Keys::A | keep_b } else { keep_b };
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
            let mid_b_full = keep_b.contains(Keys::B)
                && sim::navi_ref(&mid, side)
                    .and_then(|r| mid.objects.get(r).actor)
                    .is_some_and(|aid| {
                        let a = mid.actors.get(aid);
                        a.charge_source == 2 && a.charge_level >= 2
                    });
            let can_follow_a = mid.hands[me].remaining() > 0;
            let can_follow_b = knobs.combo_v2 && mid_b_full;
            if ready_for_c2 && (can_follow_a || can_follow_b) && sim::navi_hp(&mid, side) >= own_hp0 {
                let follow_h = knobs.horizon.saturating_sub(12).max(28);
                let a_fticks = 2.min(knobs.k.saturating_sub(1).max(1));
                let next2_is_dim = mid.hands[me]
                    .next_chip()
                    .is_some_and(|c| mid.content.chip(c).flags.contains(ChipFlags::DIMMING));
                let mut best_c2 = f32::NEG_INFINITY;
                if can_follow_a {
                    let v0 = rollout_and_eval_attack(
                        &mid, side, Keys::A | keep_b, a_fticks, keep_b, opp0_hold, knobs, follow_h,
                        mid_log, ctx.enemy_stationary_ticks, &ctx.memory, names, net, obs, scratch,
                    );
                    let v = if knobs.combo_v2 && !next2_is_dim && chip_evade_w > 0.0 && v0 > base_v + 0.025 {
                        evasion_checked_attack(
                            &mid, side, Keys::A | keep_b, a_fticks, keep_b, opp0_hold, v0, base_v, chip_evade_w,
                            knobs, follow_h, mid_log, ctx.enemy_stationary_ticks, &ctx.memory, names, net, obs, scratch,
                        )
                    } else {
                        v0
                    };
                    best_c2 = best_c2.max(v);
                }
                if can_follow_b {
                    let v0 = rollout_and_eval_attack(
                        &mid, side, Keys::empty(), knobs.k, Keys::empty(), opp0_hold, knobs, follow_h,
                        mid_log, ctx.enemy_stationary_ticks, &ctx.memory, names, net, obs, scratch,
                    );
                    let v = if b_evade_w > 0.0 && v0 > base_v + 0.025 {
                        evasion_checked_attack(
                            &mid, side, Keys::empty(), knobs.k, Keys::empty(), opp0_hold, v0, base_v, b_evade_w,
                            knobs, follow_h, mid_log, ctx.enemy_stationary_ticks, &ctx.memory, names, net, obs, scratch,
                        )
                    } else {
                        v0
                    };
                    best_c2 = best_c2.max(v);
                }
                if let Some(mp) = sim::navi_panel(&mid, side) {
                    let air_shoe = sim::navi_status(&mid, side).contains(nettai_battle::collision::StatusFlags::AIRSHOE);
                    let combo_dirs: &[Keys] = if knobs.combo_4way {
                        &[Keys::RIGHT, Keys::UP, Keys::DOWN, Keys::LEFT]
                    } else {
                        &[Keys::RIGHT]
                    };
                    for &cdir in combo_dirs {
                        if let Some((nx, ny)) = sim::stepped_pos(side, mp, cdir)
                            && sim::walkable_panel(&mid, side, nx, ny, air_shoe)
                        {
                            let mut mid2 = mid.clone();
                            let mut mid2_log = mid_log;
                            let mut moved = false;
                            for st in 0..14u32 {
                                let mut press = [Keys::empty(); 2];
                                press[me] = if st < knobs.k { cdir | keep_b } else { keep_b };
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
                                if can_follow_a {
                                    let v_fwd0 = rollout_and_eval_attack(
                                        &mid2, side, Keys::A | keep_b, a_fticks, keep_b, opp0_hold, knobs,
                                        follow_h.saturating_sub(4).max(24), mid2_log, ctx.enemy_stationary_ticks,
                                        &ctx.memory, names, net, obs, scratch,
                                    );
                                    let v_fwd = if knobs.combo_v2 && !next2_is_dim && chip_evade_w > 0.0 && v_fwd0 > best_c2.max(base_v + 0.025) {
                                        evasion_checked_attack(
                                            &mid2, side, Keys::A | keep_b, a_fticks, keep_b, opp0_hold, v_fwd0, base_v, chip_evade_w,
                                            knobs, follow_h.saturating_sub(4).max(24), mid2_log, ctx.enemy_stationary_ticks,
                                            &ctx.memory, names, net, obs, scratch,
                                        )
                                    } else {
                                        v_fwd0
                                    };
                                    best_c2 = best_c2.max(v_fwd);
                                }
                                if can_follow_b {
                                    let v_fb0 = rollout_and_eval_attack(
                                        &mid2, side, Keys::empty(), knobs.k, Keys::empty(), opp0_hold, knobs,
                                        follow_h.saturating_sub(4).max(24), mid2_log, ctx.enemy_stationary_ticks,
                                        &ctx.memory, names, net, obs, scratch,
                                    );
                                    let v_fb = if b_evade_w > 0.0 && v_fb0 > best_c2.max(base_v + 0.025) {
                                        evasion_checked_attack(
                                            &mid2, side, Keys::empty(), knobs.k, Keys::empty(), opp0_hold, v_fb0, base_v, b_evade_w,
                                            knobs, follow_h.saturating_sub(4).max(24), mid2_log, ctx.enemy_stationary_ticks,
                                            &ctx.memory, names, net, obs, scratch,
                                        )
                                    } else {
                                        v_fb0
                                    };
                                    best_c2 = best_c2.max(v_fb);
                                }
                            }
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

    // 6e. True Depth-2 Fight Search (`fight_depth2`, 100% fair public info, zero heuristics):
    // Expands top-4 non-stand actions through action completion until idle (`<= 28` undimmed ticks),
    // then tests Ply-2 follow-ups:
    //   - Dodge / B+Back escape whenever standing at `mid` takes damage (discovers Attack -> Dodge & 30-HP safe trades!)
    //   - Counter-chip `A`, Counter-full-`B`, or `B+Back` special (discovers Dodge -> Counter, BubbleStar -> ElecDragon,
    //     Step -> TenguFan Aura strip, and multi-hit overlapping combos regardless of Chip-1 damage!).
    // Never expands `stand_action` so immediate actions are never beaten by `Stand -> wait -> Attack` hesitation.
    if knobs.fight_depth2 && knobs.candidates >= 6 && sim::navi_idle(&sim, side) {
        let me = side as usize;
        let other_idx = other as usize;
        let opp0_hold = opp0 & (Keys::B | Keys::A);
        let mut d2_cands: Vec<usize> = cands
            .iter()
            .copied()
            .filter(|&a| a != stand_action && primary_v[a].is_finite())
            .collect();
        d2_cands.sort_by(|&a, &b| q_scores[b].total_cmp(&q_scores[a]).then(a.cmp(&b)));
        d2_cands.truncate(4);
        let a_fticks = 2.min(knobs.k.saturating_sub(1).max(1));
        for a in d2_cands {
            let (held, fticks, after) = action_plan(a);
            let mut mid = sim.clone();
            let mut mid_log = log;
            let mut undimmed = 0u32;
            let mut t = 0u32;
            let mut saw_busy = false;
            let mut moved = false;
            let start_p = sim::navi_panel(&sim, side);
            let start_rem = sim.hands[me].remaining();
            let mut ready = false;
            while undimmed < 28 && t < 180 {
                let mut press = [Keys::empty(); 2];
                press[me] = if t < fticks { held } else { after };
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
                if !sim::navi_idle(&mid, side) {
                    saw_busy = true;
                }
                if sim::navi_panel(&mid, side) != start_p {
                    moved = true;
                }
                let chip_spent = mid.hands[me].remaining() < start_rem;
                if !mid.is_dimmed()
                    && sim::navi_idle(&mid, side)
                    && ((saw_busy || moved || chip_spent) && t >= fticks)
                {
                    ready = true;
                    break;
                }
            }
            if !ready {
                continue;
            }
            let rem_h = knobs.horizon.saturating_sub(undimmed).max(28);
            let mid_hp = sim::navi_hp(&mid, side);
            let mid_bar = sim::navi_barrier_hp(&mid, side);
            let mid_keep = if charging_a { Keys::A } else { keep_b };
            let (mid_st_leaf, mid_st_log) = rollout_battle(
                &mid, side, mid_keep, knobs.k, mid_keep, opp0_hold, knobs.k, rem_h, knobs.cap, mid_log,
            );
            let mid_stand_v = eval_leaf(
                &mid_st_leaf, side, names, knobs, mid_st_log, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch,
            );
            let mid_takes_dmg = sim::navi_hp(&mid_st_leaf, side) < mid_hp || sim::navi_barrier_hp(&mid_st_leaf, side) < mid_bar;
            let mut best_p2 = mid_stand_v;

            // (a) Ply-2 defensive dodge / B+Back escape whenever `mid` is about to take damage:
            if mid_takes_dmg {
                if let Some(mp) = sim::navi_panel(&mid, side) {
                    let air = sim::navi_status(&mid, side).contains(nettai_battle::collision::StatusFlags::AIRSHOE);
                    for dir in [Keys::UP, Keys::DOWN, Keys::LEFT, Keys::RIGHT] {
                        if sim::stepped_pos(side, mp, dir)
                            .is_some_and(|(nx, ny)| sim::walkable_panel(&mid, side, nx, ny, air))
                        {
                            let vd = rollout_and_eval_attack(
                                &mid, side, dir | mid_keep, knobs.k, mid_keep, opp0_hold, knobs, rem_h,
                                mid_log, ctx.enemy_stationary_ticks, &ctx.memory, names, net, obs, scratch,
                            );
                            best_p2 = best_p2.max(vd);
                        }
                    }
                }
                let mid_has_bs = sim::navi_ref(&mid, side)
                    .and_then(|r| mid.objects.get(r).actor)
                    .is_some_and(|aid| {
                        let ac = mid.actors.get(aid);
                        ac.back_special.is_some() && ac.back_special_cooldown == 0
                    });
                if mid_has_bs {
                    let q_bs: Vec<(Keys, u8)> = if after.contains(Keys::B) {
                        vec![(Keys::empty(), 1), (Keys::LEFT | Keys::B, 2)]
                    } else {
                        vec![(Keys::LEFT | Keys::B, 2)]
                    };
                    let (bl, blog) = rollout_sequence(&mid, side, &q_bs, keep_b, opp0_hold, knobs.k, rem_h, knobs.cap, mid_log);
                    let vbs = eval_leaf(&bl, side, names, knobs, blog, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch);
                    best_p2 = best_p2.max(vbs);
                }
            }

            // (b) Ply-2 counter-attack / follow-up combo (`A`, full `B`, or `B+Back` special):
            if !charging_a && mid.hands[me].remaining() > 0 {
                let next_dim = mid.hands[me]
                    .next_chip()
                    .is_some_and(|c| mid.content.chip(c).flags.contains(ChipFlags::DIMMING));
                let va0 = rollout_and_eval_attack(
                    &mid, side, Keys::A | keep_b, a_fticks, keep_b, opp0_hold, knobs, rem_h,
                    mid_log, ctx.enemy_stationary_ticks, &ctx.memory, names, net, obs, scratch,
                );
                let va = if !next_dim && chip_evade_w > 0.0 && va0 > best_p2 + 0.025 {
                    evasion_checked_attack(
                        &mid, side, Keys::A | keep_b, a_fticks, keep_b, opp0_hold, va0, mid_stand_v, chip_evade_w,
                        knobs, rem_h, mid_log, ctx.enemy_stationary_ticks, &ctx.memory, names, net, obs, scratch,
                    )
                } else {
                    va0
                };
                best_p2 = best_p2.max(va);
            }
            let mid_b_full = keep_b.contains(Keys::B)
                && sim::navi_ref(&mid, side)
                    .and_then(|r| mid.objects.get(r).actor)
                    .is_some_and(|aid| {
                        let ac = mid.actors.get(aid);
                        ac.charge_source == 2 && ac.charge_level >= 2
                    });
            if mid_b_full {
                let vb0 = rollout_and_eval_attack(
                    &mid, side, Keys::empty(), knobs.k, Keys::empty(), opp0_hold, knobs, rem_h,
                    mid_log, ctx.enemy_stationary_ticks, &ctx.memory, names, net, obs, scratch,
                );
                let vb = if b_evade_w > 0.0 && vb0 > best_p2 + 0.025 {
                    evasion_checked_attack(
                        &mid, side, Keys::empty(), knobs.k, Keys::empty(), opp0_hold, vb0, mid_stand_v, b_evade_w,
                        knobs, rem_h, mid_log, ctx.enemy_stationary_ticks, &ctx.memory, names, net, obs, scratch,
                    )
                } else {
                    vb0
                };
                best_p2 = best_p2.max(vb);
            }
            let mid_has_bs = !mid_takes_dmg
                && sim::navi_ref(&mid, side)
                    .and_then(|r| mid.objects.get(r).actor)
                    .is_some_and(|aid| {
                        let ac = mid.actors.get(aid);
                        ac.back_special.is_some() && ac.back_special_cooldown == 0
                    });
            if mid_has_bs {
                let q_bs: Vec<(Keys, u8)> = if after.contains(Keys::B) {
                    vec![(Keys::empty(), 1), (Keys::LEFT | Keys::B, 2)]
                } else {
                    vec![(Keys::LEFT | Keys::B, 2)]
                };
                let (bl, blog) = rollout_sequence(&mid, side, &q_bs, keep_b, opp0_hold, knobs.k, rem_h, knobs.cap, mid_log);
                let vbs = eval_leaf(&bl, side, names, knobs, blog, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch);
                best_p2 = best_p2.max(vbs);
            }

            if best_p2 > mid_stand_v + 0.03 {
                let gain = 0.88 * (best_p2 - mid_stand_v);
                let vd2 = best_v_per_a[a] + gain;
                let qd2 = vd2 + knobs.prior * log_pi[a];
                if qd2 > q_scores[a] {
                    best_v_per_a[a] = vd2;
                    q_scores[a] = qd2;
                    best_v_only = best_v_only.max(vd2);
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
        && (best_v_only <= stand_v + 0.02 || knobs.invuln_guard_v2)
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
            let invuln_flags = if knobs.invuln_guard_v2 {
                nettai_battle::collision::StatusFlags::FLASHING
                    | nettai_battle::collision::StatusFlags::INVULNERABLE
                    | nettai_battle::collision::StatusFlags::INVISIBLE
            } else {
                nettai_battle::collision::StatusFlags::FLASHING | nettai_battle::collision::StatusFlags::INVULNERABLE
            };
            let enemy_invuln = sim
                .player(other)
                .filter(|&r| sim.objects.is_allocated(r) && crate::observe::sees_object(&sim, side, r))
                .is_some_and(|_| sim::navi_status(&sim, other).intersects(invuln_flags));
            if enemy_invuln {
                let penalty = if knobs.invuln_guard_v2 { 0.12 } else { 0.025 };
                // Under `invuln_guard_v2`, if the opponent is visibly INVISIBLE/INVULN and our cached
                // `fire_a` leaf dealt zero enemy HP/barrier damage while gaining no own HP/barrier/invis/panels,
                // avoid throwing away the chip into long Invis (which outlasts the 36-tick wait window!).
                let mut pure_invis_whiff = false;
                if knobs.invuln_guard_v2
                    && about_to_fire_a
                    && let (Some((sleaf, _)), Some((aleaf, _))) = (cached_leaves[stand_action].as_ref(), cached_leaves[fire_a].as_ref())
                {
                    let opp_hp_s = sim::navi_hp(sleaf, other);
                    let opp_hp_a = sim::navi_hp(aleaf, other);
                    let opp_bar_s = sim::navi_barrier_hp(sleaf, other);
                    let opp_bar_a = sim::navi_barrier_hp(aleaf, other);
                    let own_hp_s = sim::navi_hp(sleaf, side);
                    let own_hp_a = sim::navi_hp(aleaf, side);
                    let own_bar_s = sim::navi_barrier_hp(sleaf, side);
                    let own_bar_a = sim::navi_barrier_hp(aleaf, side);
                    let own_pan_s = sim::owned_panel_count(sleaf, side);
                    let own_pan_a = sim::owned_panel_count(aleaf, side);
                    let own_inv_s = sim::navi_status(sleaf, side).intersects(nettai_battle::collision::StatusFlags::INVISIBLE | nettai_battle::collision::StatusFlags::INVULNERABLE);
                    let own_inv_a = sim::navi_status(aleaf, side).intersects(nettai_battle::collision::StatusFlags::INVISIBLE | nettai_battle::collision::StatusFlags::INVULNERABLE);
                    if opp_hp_a >= opp_hp_s
                        && opp_bar_a >= opp_bar_s
                        && own_hp_a <= own_hp_s
                        && own_bar_a <= own_bar_s
                        && own_pan_a <= own_pan_s
                        && (!own_inv_a || own_inv_s)
                        && sim::navi_status(&sim, other).contains(nettai_battle::collision::StatusFlags::INVISIBLE)
                    {
                        pure_invis_whiff = true;
                    }
                }
                if pure_invis_whiff {
                    q_scores[fire_a] -= penalty;
                } else if best_v_only <= stand_v + 0.02 {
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
                            let a_fticks = 2.min(knobs.k.saturating_sub(1).max(1));
                            let va = rollout_and_eval_attack(
                                &wsim, side, Keys::A | keep_b, a_fticks, keep_b, opp0_hold, knobs, follow_h,
                                wlog, ctx.enemy_stationary_ticks, &ctx.memory, names, net, obs, scratch,
                            );
                            if va > stand_v + 0.04 && primary_v[fire_a] < va - 0.04 {
                                q_scores[fire_a] -= penalty;
                            }
                        }
                        if about_to_rel_b {
                            let vb = rollout_and_eval_attack(
                                &wsim, side, Keys::empty(), knobs.k, Keys::empty(), opp0_hold, knobs, follow_h,
                                wlog, ctx.enemy_stationary_ticks, &ctx.memory, names, net, obs, scratch,
                            );
                            if vb > stand_v + 0.04 && primary_v[rel_b] < vb - 0.04 {
                                q_scores[rel_b] -= penalty;
                            }
                        }
                    }
                }
            }
        }
    }

    // 6c. Post-BFS zero-heuristic action-only strategic leaf critic (fallback when `leaf_v_weight == 0.0`):
    // Preserves the exact `0.33-r1` 6-layer Transformer `eval_hp_delta` tie-breaker when unified
    // Pass-1c + BFS `V_strat` (`strat_active`) is disabled.
    if knobs.candidates >= 6
        && !fast_leaf_fight
        && !strat_active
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
    let mut best_cmd: Option<(Vec<(Keys, u8)>, f32, usize)> = threat_back_sp_cmd;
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
                let v = eval_leaf(&leaf, side, names, knobs, llog, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch);
                if best_cmd.as_ref().is_none_or(|(_, bv, _)| v > *bv) {
                    best_cmd = Some((queue, v, cmd_a));
                }
            }
        }
    }
    if knobs.candidates >= 6
        && sim::navi_idle(&sim, side)
        && has_back_sp_now
        && (keep_b.contains(Keys::B) || knobs.timed_back_special)
    {
        // Console inputs map `Keys::LEFT` to Back for both sides (the engine flips Side 1 internally).
        let act_idx = act::fight_action(Keys::LEFT | Keys::B) as usize;
        let opp0 = opp_branches[0].0;
        let opp0_hold = opp0 & (Keys::B | Keys::A);
        if keep_b.contains(Keys::B) {
            let queue = vec![(Keys::empty(), 1), (Keys::LEFT | Keys::B, 2)];
            let (leaf, llog) = rollout_sequence(&sim, side, &queue, keep_b, opp0, knobs.k, knobs.horizon, knobs.cap, log);
            let v = eval_leaf(&leaf, side, names, knobs, llog, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch);
            if best_cmd.as_ref().is_none_or(|(_, bv, _)| v > *bv) {
                best_cmd = Some((queue, v, act_idx));
            }
        }
        if knobs.timed_back_special {
            // 1. Timed B+Back defense when standing takes damage in the next 52 ticks (Shield/Reflect/AntiDmg timing!).
            let root_v_bb = eval_leaf(&sim, side, names, knobs, log, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch);
            if stand_v < root_v_bb - 0.02 {
                for dt in [4u8, 8, 12, 16] {
                    let mut queue = Vec::with_capacity(3);
                    queue.push((keep_hold, dt));
                    if keep_b.contains(Keys::B) {
                        queue.push((Keys::empty(), 1));
                    }
                    queue.push((Keys::LEFT | Keys::B, 2));
                    let (leaf, llog) = rollout_sequence(&sim, side, &queue, keep_b, opp0, knobs.k, knobs.horizon, knobs.cap, log);
                    let v_raw = eval_leaf(&leaf, side, names, knobs, llog, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch);
                    let v = if v_raw > stand_v { stand_v + 0.97 * (v_raw - stand_v) } else { v_raw };
                    if best_cmd.as_ref().is_none_or(|(_, bv, _)| v > *bv) {
                        best_cmd = Some((queue, v, act_idx));
                    }
                }
            }
            // 2. Back-special -> Follow-up Attack combo (e.g. wind/strip/push/vacuum -> chip or charge shot):
            // Only runs follow-ups if B+Back actually changed visible enemy position, barrier, or status (zero cost for plain shields!).
            let has_chip = !charging_a && sim.hands[side as usize].remaining() > 0;
            if has_chip || (keep_b.contains(Keys::B) && b_full) {
                let own_hp0 = sim::navi_hp(&sim, side);
                let opp_pan0 = sim::enemy_seen_panel(&sim, side);
                let opp_bar0 = sim::navi_barrier_hp(&sim, other);
                let opp_st0 = sim::navi_status(&sim, other);
                let mut mid = sim.clone();
                let mut mid_log = log;
                let init_q: Vec<(Keys, u8)> = if keep_b.contains(Keys::B) {
                    vec![(Keys::empty(), 1), (Keys::LEFT | Keys::B, 2)]
                } else {
                    vec![(Keys::LEFT | Keys::B, 2)]
                };
                let mut ready = false;
                let mut saw_busy = false;
                let mut t = 0u32;
                let me = side as usize;
                let other_idx = other as usize;
                let mut q_idx = 0usize;
                let mut q_rem = init_q[0].1;
                while t < 36 {
                    let k_me = if q_idx < init_q.len() {
                        let k = init_q[q_idx].0;
                        q_rem -= 1;
                        if q_rem == 0 {
                            q_idx += 1;
                            if q_idx < init_q.len() { q_rem = init_q[q_idx].1; }
                        }
                        k
                    } else {
                        keep_b
                    };
                    let mut press = [Keys::empty(); 2];
                    press[me] = k_me;
                    press[other_idx] = if t < knobs.k { opp0 } else { opp0_hold };
                    if !sim::step_battle(&mut mid, press) { break; }
                    mid_log.push(&mid);
                    t += 1;
                    if mid.round_end().is_some() || !sim::fight_runs(&mid) || mid.is_dimmed() { break; }
                    if !sim::navi_idle(&mid, side) { saw_busy = true; }
                    if saw_busy && q_idx >= init_q.len() && sim::navi_idle(&mid, side) {
                        ready = true;
                        break;
                    }
                }
                if ready && sim::navi_hp(&mid, side) >= own_hp0 {
                    let opp_changed = sim::enemy_seen_panel(&mid, side) != opp_pan0
                        || sim::navi_barrier_hp(&mid, other) < opp_bar0
                        || sim::navi_status(&mid, other) != opp_st0;
                    if opp_changed {
                        let follow_h = knobs.horizon.saturating_sub(10).max(28);
                        let mut best_fu = f32::NEG_INFINITY;
                        if has_chip && mid.hands[me].remaining() > 0 {
                            let a_fticks = 2.min(knobs.k.saturating_sub(1).max(1));
                            let va = rollout_and_eval_attack(
                                &mid, side, Keys::A | keep_b, a_fticks, keep_b, opp0_hold, knobs, follow_h,
                                mid_log, ctx.enemy_stationary_ticks, &ctx.memory, names, net, obs, scratch,
                            );
                            best_fu = best_fu.max(va);
                        }
                        let mid_b_full = keep_b.contains(Keys::B)
                            && sim::navi_ref(&mid, side)
                                .and_then(|r| mid.objects.get(r).actor)
                                .is_some_and(|aid| {
                                    let a = mid.actors.get(aid);
                                    a.charge_source == 2 && a.charge_level >= 2
                                });
                        if mid_b_full {
                            let vb = rollout_and_eval_attack(
                                &mid, side, Keys::empty(), knobs.k, Keys::empty(), opp0_hold, knobs, follow_h,
                                mid_log, ctx.enemy_stationary_ticks, &ctx.memory, names, net, obs, scratch,
                            );
                            best_fu = best_fu.max(vb);
                        }
                        if best_fu > stand_v + 0.06 {
                            let vd = stand_v + 0.85 * (best_fu - stand_v);
                            if best_cmd.as_ref().is_none_or(|(_, bv, _)| vd > *bv) {
                                best_cmd = Some((init_q, vd, act_idx));
                            }
                        }
                    }
                }
            }
        }
    }
    // Pure-simulator sub-cadence timed B-release probe (`dt = 1..k`):
    // When full B-charge is held and immediate `t = 0` release did not beat standing (e.g. narrow
    // timed-window B-charge mechanics like EXE5 Chaos Unison), probe releasing on ticks `1..k`
    // inside the decision cadence, scored purely by V(leaf) with a conservative discount (`0.88`).
    if knobs.candidates >= 6
        && keep_b.contains(Keys::B)
        && b_full
        && sim::navi_idle(&sim, side)
        && (!primary_v[0].is_finite() || primary_v[0] <= stand_v + 0.02)
    {
        let opp0 = opp_branches[0].0;
        let max_dt = (knobs.k.min(4)) as u8;
        for dt in 1..max_dt {
            let queue = vec![(Keys::B, dt), (Keys::empty(), 2)];
            let (leaf, llog) = rollout_sequence(&sim, side, &queue, keep_b, opp0, knobs.k, knobs.horizon, knobs.cap, log);
            let v_raw = eval_leaf(&leaf, side, names, knobs, llog, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch);
            if v_raw > stand_v + 0.05 {
                let vd = stand_v + 0.88 * (v_raw - stand_v);
                if best_cmd.as_ref().is_none_or(|(_, bv, _)| vd > *bv) {
                    best_cmd = Some((queue, vd, 0));
                }
            }
        }
    }

    let mut onpolicy_safe_mask = 0u32;
    // `q_scores` is in HP-fraction units (~0.05-0.25), NOT logit units: scale Q-sampling temperature
    // so non-greedy RL/GRPO collection never blunders tactical attacks or dodges while still sampling
    // strictly on-policy from `fight_logits` on neutral frames (`onpolicy_safe_mask != 0`).
    let q_temp = if knobs.greedy { knobs.temperature } else { (knobs.temperature * 0.015).max(0.005) };
    let chosen_a = if !knobs.greedy && best_v_only <= stand_v + 0.015 {
        // Pure neutral on-policy fight exploration (exact ratio=1.0 GRPO, clip < 0.03):
        // sample directly from `fight_logits` masked to safe non-damaged candidates!
        let mut safe_logits = [f32::NEG_INFINITY; spec::FIGHT_ACTIONS];
        let mut mask = 0u32;
        for &a in &cands {
            if q_scores[a].is_finite()
                && primary_v[a] >= stand_v - 0.01
                && (a == stand_action || q_scores[a] >= stand_v - 0.015)
            {
                safe_logits[a] = fight_logits[a];
                mask |= 1u32 << a;
            }
        }
        if mask.count_ones() >= 2 {
            onpolicy_safe_mask = mask;
            choose(&safe_logits, knobs.temperature.max(0.50), 0.0, false, &mut rng).unwrap_or(stand_action)
        } else {
            choose(&q_scores, q_temp, knobs.epsilon, knobs.greedy, &mut rng).unwrap_or(stand_action)
        }
    } else {
        choose(&q_scores, q_temp, knobs.epsilon, knobs.greedy, &mut rng).unwrap_or(stand_action)
    };
    if let Some(draw) = draw
        && !knobs.greedy && knobs.epsilon == 0.0
    {
        let (scores, temp, prior) = if onpolicy_safe_mask != 0 {
            let scores = std::array::from_fn(|i| {
                if onpolicy_safe_mask & (1 << i) != 0 { fight_logits[i] } else { f32::NEG_INFINITY }
            });
            (scores, knobs.temperature.max(0.50), 1.0)
        } else {
            (q_scores, q_temp, knobs.prior)
        };
        let max = scores.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        if max.is_finite() && scores[chosen_a].is_finite() {
            let inv = 1.0 / temp.max(1e-4);
            *draw = FightDraw {
                action: chosen_a as u8,
                policy_scale: prior * inv,
                logits: scores.map(|v| (v - max) * inv),
            };
        }
    }
    let chosen_q = q_scores[chosen_a];

    // Record exact executed action (`one_hot(chosen_a)`), matching `decide_custom_screen`:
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
        if let (Some(sink), Some((pa, act, fl))) = (viz_sink, viz_root) {
            publish_fight_viz(
                sink, &sim, side, knobs, elapsed_us(), VizPhase::Fight, root.value, cmd_v, fl, pa, act,
                &fight_logits, &opp_logits, &q_scores, cmd_a, "CMD",
            );
        }
        let (first, first_ticks) = queue[0];
        return FightDecision {
            action: cmd_a,
            first,
            after: keep_b,
            first_ticks,
            cmd_queue: queue,
            cmd_dimmed_only: false,
            pi_search,
            v_search: cmd_v,
            onpolicy_safe_mask: 0,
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
        let root_v = eval_leaf(&sim, side, names, knobs, log, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch);
        if primary_v[stand_action] >= root_v - 0.01 {
            let (leaf, llog) = rollout_battle(&sim, side, Keys::A, knobs.k, Keys::A, opp0, knobs.k, knobs.horizon, knobs.cap, log);
            let v_ac_raw = eval_leaf(&leaf, side, names, knobs, llog, ctx.enemy_stationary_ticks, Some(&ctx.memory), net, obs, scratch);
            let base_v = primary_v[stand_action];
            let v_ac = if chip_evade_w > 0.0 {
                evasion_checked_attack(
                    &sim,
                    side,
                    Keys::A,
                    knobs.k,
                    Keys::A,
                    opp0 & (Keys::B | Keys::A),
                    v_ac_raw,
                    base_v,
                    chip_evade_w,
                    knobs,
                    knobs.horizon,
                    log,
                    ctx.enemy_stationary_ticks,
                    &ctx.memory,
                    names,
                    net,
                    obs,
                    scratch,
                )
            } else {
                v_ac_raw
            };
            let vd_ac = if v_ac > base_v { base_v + 0.78 * (v_ac - base_v) } else { v_ac };
            let ac_act = act::fight_action(Keys::A) as usize;
            let q_ac = vd_ac + knobs.prior * log_pi[ac_act];
            if q_ac > chosen_q + 0.03 {
                if let (Some(sink), Some((pa, act, fl))) = (viz_sink, viz_root) {
                    publish_fight_viz(
                        sink, &sim, side, knobs, elapsed_us(), VizPhase::Fight, root.value, vd_ac, fl, pa, act,
                        &fight_logits, &opp_logits, &q_scores, ac_act, "A-CHG",
                    );
                }
                let mut pi_ac = [0.0f32; spec::FIGHT_ACTIONS];
                pi_ac[ac_act] = 1.0;
                return FightDecision {
                    action: ac_act,
                    first: Keys::A,
                    after: Keys::A,
                    first_ticks: knobs.k as u8,
                    cmd_queue: Vec::new(),
                    cmd_dimmed_only: false,
                    pi_search: pi_ac,
                    v_search: vd_ac,
                    onpolicy_safe_mask: 0,
                    protocol_cache: ctx.protocol_cache,
                };
            }
        }
    }

    if let (Some(sink), Some((pa, act, fl))) = (viz_sink, viz_root) {
        let tag = if knobs.evade_weight > 0.0 {
            "EVADE+2P"
        } else if knobs.two_ply {
            "2-PLY"
        } else {
            "1-PLY"
        };
        let vs = if best_v_only.is_finite() { best_v_only } else { root.value };
        publish_fight_viz(
            sink, &sim, side, knobs, elapsed_us(), VizPhase::Fight, root.value, vs, fl, pa, act,
            &fight_logits, &opp_logits, &q_scores, chosen_a, tag,
        );
    }
    let (held, fticks, after) = action_plan(chosen_a);
    FightDecision {
        action: chosen_a,
        first: held,
        after,
        first_ticks: fticks as u8,
        cmd_queue: Vec::new(),
        cmd_dimmed_only: false,
        pi_search,
        v_search: if best_v_only.is_finite() { best_v_only } else { root.value },
        onpolicy_safe_mask,
        protocol_cache: ctx.protocol_cache,
    }
}

/// Step a cloned battle after applying a direct `CustomScreenChoice` on `side`.
/// If `choice == CustomScreenChoice::Ok`, also sends `Ok` for the sanitized opponent and steps
/// until fight start (up to 60 ticks) so `V(after)` evaluates the built hand/PA/form!
pub fn preview_custom_screen_choice(b: &Battle, side: u8, choice: CustomScreenChoice, luck: u64) -> Battle {
    let mut c = sim::sanitize_battle(b, side, luck);
    let other = (side ^ 1) as usize;
    if matches!(choice, CustomScreenChoice::Ok) {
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
    let max_wait = if matches!(choice, CustomScreenChoice::Ok) { 420 } else { 40 };
    for _ in 0..max_wait {
        if matches!(choice, CustomScreenChoice::Ok) {
            if sim::fight_runs(&c) {
                break;
            }
            let mut ticks = [PlayerTick::default(); 2];
            if c.round.mode == mode::CUSTOM
                && c.custom.sides[side as usize].screen.is_some_and(|scr| scr.phase == Phase::Choosing)
            {
                ticks[side as usize] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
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
pub fn complete_custom_screen_to_fight(
    mut cur: Battle,
    side: u8,
    extra: &ObservationExtras,
    knobs: &SearchConfig,
    rng: &mut SplitMix64,
    names: &Names,
    net: &Network,
    obs: &mut Observation,
    scratch: &mut Scratch,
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
        let cur_legal = legal_custom_screen_actions(&cur, side, ref_s, ref_f, only_ok);
        if !cur_legal.iter().any(|&v| v) {
            break;
        }
        let cur_extra = ObservationExtras {
            delay: knobs.delay,
            log: extra.log,
            refused_slots: ref_s,
            refused_forms: ref_f,
            screen_decisions: dec_count,
            only_ok,
            button_effects: probe_custom_screen_buttons(&cur, side),
            enemy_stationary_ticks: extra.enemy_stationary_ticks,
            own_stationary_ticks: extra.own_stationary_ticks,
            memory: extra.memory,
            parallel_custom_screen_sim: false,
        };
        observe::encode(&cur, side, names, &cur_extra, obs);
        let step_out = net.forward(obs, Heads::Screen, scratch);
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
        let next_choice = action_to_custom_screen_choice(next_a, &cur_scr);
        cur = preview_custom_screen_choice(&cur, side, next_choice, rng.next_u64());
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
        cur = preview_custom_screen_choice(&cur, side, CustomScreenChoice::Ok, rng.next_u64());
    }
    cur
}

/// Fast zero-NN-overhead maximal legal chip-chain completion (zero heuristics):
/// After an initial custom-screen choice, greedily extends the hand with remaining legally
/// compatible chip slots ordered by `root_logits`, respecting pure engine modifier attachment
/// (`builder::stays_unfolded`) so modifiers fold cleanly onto valid targets instead of being
/// wasted prematurely, then confirms `OK -> mode::FIGHTING`.
pub(crate) fn complete_hand_fast_maximal(
    mut cur: Battle,
    side: u8,
    root_logits: &[f32; spec::SCREEN_ACTIONS],
    extra: &ObservationExtras,
    rng: &mut SplitMix64,
    max_dec: u16,
) -> Battle {
    let mut ref_s = extra.refused_slots;
    let ref_f = extra.refused_forms;
    let mut dec_count = extra.screen_decisions + 1;
    for _ in 0..8 {
        if cur.round.mode != mode::CUSTOM {
            break;
        }
        let Some(cur_scr) = cur.custom.sides[side as usize].screen.filter(|s| s.phase == Phase::Choosing) else {
            break;
        };
        if dec_count >= max_dec {
            break;
        }
        let cur_legal = legal_custom_screen_actions(&cur, side, ref_s, ref_f, false);
        let folder = &cur.custom.sides[side as usize].folder;
        let last_id = cur_scr.selection().last().and_then(|&sl| cur_scr.chip_in(sl, folder).map(|fc| fc.id));
        let chip_cands: Vec<usize> = (0..SLOTS)
            .filter(|&i| cur_legal[i] && matches!(cur_scr.slots[i].kind, SlotKind::Chip { .. } | SlotKind::Offered(_)))
            .collect();
        if chip_cands.is_empty() {
            break;
        }
        // Pure engine modifier folding rule:
        // 1) If a legal modifier folds onto the immediately preceding chip (`!stays_unfolded`), attach it now.
        // 2) Otherwise prefer non-modifier chips over unfolded modifiers so modifiers wait for a valid target.
        let folding_mod = chip_cands
            .iter()
            .copied()
            .filter(|&i| {
                cur_scr.chip_in(i as u8, folder).is_some_and(|fc| {
                    cur.content.chip(fc.id).modifier.is_some()
                        && !builder::stays_unfolded(&*cur.content, last_id, fc.id)
                })
            })
            .max_by(|&a, &b| root_logits[a].total_cmp(&root_logits[b]).then(b.cmp(&a)));
        let next_chip = folding_mod
            .or_else(|| {
                chip_cands
                    .iter()
                    .copied()
                    .filter(|&i| {
                        cur_scr
                            .chip_in(i as u8, folder)
                            .is_none_or(|fc| cur.content.chip(fc.id).modifier.is_none())
                    })
                    .max_by(|&a, &b| root_logits[a].total_cmp(&root_logits[b]).then(b.cmp(&a)))
            })
            .or_else(|| {
                chip_cands
                    .iter()
                    .copied()
                    .max_by(|&a, &b| root_logits[a].total_cmp(&root_logits[b]).then(b.cmp(&a)))
            });
        let Some(next_a) = next_chip else {
            break;
        };
        let prev_sel = cur_scr.selected;
        let prev_form = cur_scr.form;
        let prev_trade = cur_scr.trade.is_some();
        let next_choice = action_to_custom_screen_choice(next_a, &cur_scr);
        cur = preview_custom_screen_choice(&cur, side, next_choice, rng.next_u64());
        dec_count = dec_count.saturating_add(1);
        if cur.round.mode == mode::CUSTOM
            && let Some(after_scr) = cur.custom.sides[side as usize].screen.filter(|s| s.phase == Phase::Choosing)
            && after_scr.selected == prev_sel
            && after_scr.form == prev_form
            && after_scr.trade.is_some() == prev_trade
        {
            ref_s |= 1 << next_a;
        }
    }
    if cur.round.mode == mode::CUSTOM {
        cur = preview_custom_screen_choice(&cur, side, CustomScreenChoice::Ok, rng.next_u64());
    }
    cur
}

/// Enumerate all distinct maximal legal chip-chain plans (slot index sequences) on `side`'s
/// current custom screen using strictly pure engine legality (`ChipCode`, same-ID multi-copy,
/// `ChipTraits::NO_CHAIN`/`GOES_WITH_ANY`, and `builder::stays_unfolded` modifier folding).
/// Zero hand-tuned chip weights or game-specific rules.
pub fn enumerate_legal_code_plans(
    b: &Battle,
    side: u8,
    legal: &[bool; spec::SCREEN_ACTIONS],
    root_logits: &[f32; spec::SCREEN_ACTIONS],
) -> Vec<Vec<usize>> {
    let mut plans: Vec<Vec<usize>> = Vec::new();
    let Some(screen) = b.custom.sides[side as usize].screen.as_ref().filter(|s| b.round.mode == mode::CUSTOM && s.phase == Phase::Choosing) else {
        return plans;
    };
    let rem_cap = MAX_SELECTIONS.saturating_sub(screen.selected as usize);
    if rem_cap == 0 {
        return plans;
    }
    let folder = &b.custom.sides[side as usize].folder;
    let content = &*b.content;
    let mut avail: Vec<(usize, nettai_battle::custom::FolderChip)> = Vec::with_capacity(10);
    for sl in 0..SLOTS {
        if legal[sl]
            && matches!(screen.slots[sl].kind, SlotKind::Chip { .. } | SlotKind::Offered(_))
            && let Some(fc) = screen.chip_in(sl as u8, folder)
        {
            avail.push((sl, fc));
        }
    }
    if avail.len() < 2 {
        return plans;
    }

    // Order a compatible subset cleanly using `root_logits` + pure engine `stays_unfolded` modifier folding.
    let order_subset = |mut subset: Vec<(usize, nettai_battle::custom::FolderChip)>, start_last: Option<ChipHandle>| -> Vec<usize> {
        subset.sort_by(|a, b| root_logits[b.0].total_cmp(&root_logits[a.0]).then(a.0.cmp(&b.0)));
        let mut seq = Vec::with_capacity(subset.len().min(rem_cap));
        let mut used = [false; SLOTS];
        let mut last = start_last;
        while seq.len() < rem_cap {
            // 1) Attach any folding modifier right after a valid target.
            let mut picked = None;
            for &(sl, fc) in &subset {
                if !used[sl]
                    && content.chip(fc.id).modifier.is_some()
                    && !builder::stays_unfolded(content, last, fc.id)
                {
                    picked = Some((sl, fc));
                    break;
                }
            }
            // 2) Otherwise pick highest-prior non-modifier chip.
            if picked.is_none() {
                for &(sl, fc) in &subset {
                    if !used[sl] && content.chip(fc.id).modifier.is_none() {
                        picked = Some((sl, fc));
                        break;
                    }
                }
            }
            // 3) Fallback: any remaining chip.
            if picked.is_none() {
                for &(sl, fc) in &subset {
                    if !used[sl] {
                        picked = Some((sl, fc));
                        break;
                    }
                }
            }
            let Some((sl, fc)) = picked else { break };
            used[sl] = true;
            seq.push(sl);
            last = Some(fc.id);
        }
        seq
    };

    let start_last = screen.selection().last().and_then(|&sl| screen.chip_in(sl, folder).map(|fc| fc.id));

    // 1. One maximal chain per distinct non-`*` code letter present among legal chips.
    let mut seen_codes: Vec<ChipCode> = Vec::with_capacity(8);
    for &(_, fc) in &avail {
        if fc.code != ChipCode::ASTERISK
            && !content.chip(fc.id).traits.contains(ChipTraits::NO_CHAIN)
            && !seen_codes.contains(&fc.code)
        {
            seen_codes.push(fc.code);
        }
    }
    for code in seen_codes {
        let subset: Vec<(usize, nettai_battle::custom::FolderChip)> = avail
            .iter()
            .copied()
            .filter(|&(_, fc)| {
                let tr = content.chip(fc.id).traits;
                !tr.contains(ChipTraits::NO_CHAIN)
                    && (fc.code == code || fc.code == ChipCode::ASTERISK || tr.contains(ChipTraits::GOES_WITH_ANY))
            })
            .collect();
        if subset.len() >= 2 {
            let seq = order_subset(subset, start_last);
            if seq.len() >= 2 && !plans.contains(&seq) {
                plans.push(seq);
            }
        }
    }

    // 2. One maximal chain per distinct multi-copy same-ID chip group (e.g. Cannon A + B + C).
    let mut seen_ids: Vec<ChipHandle> = Vec::with_capacity(8);
    for &(_, fc) in &avail {
        if !content.chip(fc.id).traits.contains(ChipTraits::NO_CHAIN) && !seen_ids.contains(&fc.id) {
            seen_ids.push(fc.id);
        }
    }
    for cid in seen_ids {
        let copies = avail.iter().filter(|&&(_, fc)| fc.id == cid).count();
        if copies >= 2 {
            let subset: Vec<(usize, nettai_battle::custom::FolderChip)> = avail
                .iter()
                .copied()
                .filter(|&(_, fc)| {
                    let tr = content.chip(fc.id).traits;
                    !tr.contains(ChipTraits::NO_CHAIN)
                        && (fc.id == cid || fc.code == ChipCode::ASTERISK || tr.contains(ChipTraits::GOES_WITH_ANY))
                })
                .collect();
            let seq = order_subset(subset, start_last);
            if seq.len() >= 2 && !plans.contains(&seq) {
                plans.push(seq);
            }
        }
    }

    plans
}

/// Fast pure-engine Common-Random-Numbers (CRN) battle preview for Custom Screen candidate hands.
///
/// Runs `ticks` undimmed fight ticks from a sanitized `fight_start` state (zero hidden opponent
/// information, zero chip/form/row heuristics): `side` uses a lightweight 1-ply + 1-step-align
/// pure-simulator micro-policy while sanitized `other` holds visible B-charge and takes 1-step
/// defensive dodges. Returns `(end_battle, net_eff_hp_delta)` where delta is clamped to `[-1.5, 1.5]`.
fn custom_screen_micro_rollout(end_b: &Battle, side: u8, ticks: u32, crn_seed: u64, allow_approach: bool, two_step: bool) -> (Battle, f32) {
    if !sim::fight_runs(end_b) {
        return (end_b.clone(), 0.0);
    }
    let mut cur = sim::sanitize_battle(end_b, side, crn_seed);
    let me = side as usize;
    let other = side ^ 1;
    let other_idx = other as usize;
    let hp0 = eff_hp_diff_only(&cur, side);

    let step_roll = |base: &Battle, s_keys: Keys, s_ft: u32, s_after: Keys, o_keys: Keys, o_after: Keys, h: u32| -> Battle {
        let mut c = base.clone();
        let mut und = 0u32;
        let mut t = 0u32;
        let cap = h * 4 + 120;
        while und < h && t < cap {
            let mut p = [Keys::empty(); 2];
            p[me] = if t < s_ft { s_keys } else { s_after };
            p[other_idx] = if t < 4 { o_keys } else { o_after };
            if !sim::step_battle(&mut c, p) {
                break;
            }
            t += 1;
            if !c.is_dimmed() {
                und += 1;
            }
            if c.round_end().is_some() || !sim::fight_runs(&c) {
                break;
            }
        }
        c
    };

    let can_b_of = |b: &Battle, s: u8| -> bool {
        sim::navi_ref(b, s)
            .and_then(|r| b.objects.get(r).actor)
            .is_some_and(|aid| {
                let a = b.actors.get(aid);
                !a.status.contains(nettai_battle::actor::ActorStatus::NO_CHARGE)
                    && (a.charge_shot.is_some() || a.b_charge_time.is_some())
            })
    };
    let b_full_of = |b: &Battle, s: u8| -> bool {
        sim::navi_ref(b, s)
            .and_then(|r| b.objects.get(r).actor)
            .is_some_and(|aid| {
                let a = b.actors.get(aid);
                a.charge_source == 2 && a.charge_level >= 2
            })
    };

    let step_k = 6u32;
    let max_total = ticks.saturating_mul(6).max(600);
    let mut undimmed = 0u32;
    let mut total = 0u32;
    let mut prev_me_b = false;

    while undimmed < ticks && total < max_total && cur.round_end().is_none() && sim::fight_runs(&cur) {
        let me_can_b = can_b_of(&cur, side);
        let me_keep_b = if me_can_b { Keys::B } else { Keys::empty() };
        let opp_can_b = can_b_of(&cur, other);
        let opp_keep_b = if opp_can_b { Keys::B } else { Keys::empty() };

        // Sanitized opponent: defensive 1-step dodge + visible B-charge release.
        let mut opp_first = opp_keep_b;
        let mut opp_after = opp_keep_b;
        if !cur.is_dimmed() && sim::navi_idle(&cur, other) {
            let opp_hp_now = sim::navi_hp(&cur, other);
            let st_o = step_roll(&cur, me_keep_b, 2, me_keep_b, opp_keep_b, opp_keep_b, 24);
            if sim::navi_hp(&st_o, other) < opp_hp_now
                && let Some(op) = sim::navi_panel(&cur, other)
            {
                let o_air = sim::navi_status(&cur, other).contains(nettai_battle::collision::StatusFlags::AIRSHOE);
                let mut best_o_hp = sim::navi_hp(&st_o, other);
                for dir in [Keys::UP, Keys::DOWN, Keys::LEFT, Keys::RIGHT] {
                    if sim::stepped_pos(other, op, dir)
                        .is_some_and(|(nx, ny)| sim::walkable_panel(&cur, other, nx, ny, o_air))
                    {
                        let dl = step_roll(&cur, me_keep_b, 2, me_keep_b, dir | opp_keep_b, opp_keep_b, 24);
                        let dh = sim::navi_hp(&dl, other);
                        if dh > best_o_hp {
                            best_o_hp = dh;
                            opp_first = dir | opp_keep_b;
                        }
                    }
                }
            } else if opp_can_b && b_full_of(&cur, other) {
                let rel_o = step_roll(&cur, me_keep_b, 2, me_keep_b, Keys::empty(), Keys::empty(), 24);
                if sim::navi_hp(&rel_o, side) < sim::navi_hp(&st_o, side) {
                    opp_first = Keys::empty();
                    opp_after = Keys::empty();
                }
            }
        }

        // Candidate hand side: fast pure-engine 1-ply + 1-step-align micro-policy.
        let mut me_first = me_keep_b;
        let mut me_ft = step_k;
        let mut me_after = me_keep_b;
        if !cur.is_dimmed() && sim::navi_idle(&cur, side) {
            let st_m = step_roll(&cur, me_keep_b, step_k, me_keep_b, opp_first, opp_after, 32);
            let stand_v = eff_hp_diff_only(&st_m, side);
            let mut best_v = stand_v;
            let has_chip = cur.hands[me].remaining() > 0;
            let me_b_full = me_can_b && b_full_of(&cur, side);
            let has_back_sp = sim::navi_ref(&cur, side)
                .and_then(|r| cur.objects.get(r).actor)
                .is_some_and(|aid| {
                    let a = cur.actors.get(aid);
                    a.back_special.is_some() && a.back_special_cooldown == 0
                });

            if has_chip {
                let l = step_roll(&cur, Keys::A | me_keep_b, 2, me_keep_b, opp_first, opp_after, 40);
                let v = eff_hp_diff_only(&l, side);
                let state_changed = sim::owned_panel_count(&l, side) > sim::owned_panel_count(&st_m, side)
                    || sim::navi_status(&l, side) != sim::navi_status(&st_m, side)
                    || sim::navi_barrier_hp(&l, side) > sim::navi_barrier_hp(&st_m, side)
                    || sim::navi_barrier_hp(&l, other) < sim::navi_barrier_hp(&st_m, other)
                    || l.stats[me].bugs != st_m.stats[me].bugs
                    || l.consoles[me].emotion_window.glitch != st_m.consoles[me].emotion_window.glitch;
                let eff_v = if state_changed && v >= stand_v - 0.002 { v + 0.015 } else { v };
                if eff_v > best_v + 0.005 {
                    best_v = eff_v;
                    me_first = Keys::A | me_keep_b;
                    me_ft = 2;
                    me_after = me_keep_b;
                }
            }
            if me_b_full {
                let l = step_roll(&cur, Keys::empty(), 2, Keys::empty(), opp_first, opp_after, 32);
                let v = eff_hp_diff_only(&l, side);
                if v > best_v + 0.005 {
                    best_v = v;
                    me_first = Keys::empty();
                    me_ft = 2;
                    me_after = Keys::empty();
                }
            }
            if has_back_sp {
                // Handle B-held rising edge cleanly for back-special (e.g. TenguCross wind, Shield)
                let mut l = cur.clone();
                let mut und_bs = 0u32;
                let mut tb = 0u32;
                while und_bs < 32 && tb < 120 {
                    let mut p = [Keys::empty(); 2];
                    p[me] = if prev_me_b && tb == 0 {
                        Keys::empty()
                    } else if tb < (if prev_me_b { 3 } else { 2 }) {
                        Keys::LEFT | Keys::B
                    } else {
                        me_keep_b
                    };
                    p[other_idx] = if tb < 4 { opp_first } else { opp_after };
                    if !sim::step_battle(&mut l, p) { break; }
                    tb += 1;
                    if !l.is_dimmed() { und_bs += 1; }
                    if l.round_end().is_some() || !sim::fight_runs(&l) { break; }
                }
                let v = eff_hp_diff_only(&l, side);
                if v > best_v + 0.005 {
                    best_v = v;
                    me_first = if prev_me_b { Keys::empty() } else { Keys::LEFT | Keys::B };
                    me_ft = if prev_me_b { 1 } else { 2 };
                    me_after = if prev_me_b { Keys::LEFT | Keys::B } else { me_keep_b };
                }
            }
            let cur_own_hp = sim::navi_hp(&cur, side);
            let cur_own_bar = sim::navi_barrier_hp(&cur, side);
            let stand_took_dmg = sim::navi_hp(&st_m, side) < cur_own_hp || sim::navi_barrier_hp(&st_m, side) < cur_own_bar;
            if (stand_took_dmg || (best_v <= stand_v + 0.01 && (has_chip || me_b_full)))
                && let Some(mp) = sim::navi_panel(&cur, side)
            {
                let air = sim::navi_status(&cur, side).contains(nettai_battle::collision::StatusFlags::AIRSHOE);
                let mut mids: Vec<(Keys, Battle)> = if two_step { Vec::with_capacity(4) } else { Vec::new() };
                for dir in [Keys::UP, Keys::DOWN, Keys::LEFT, Keys::RIGHT] {
                    if !sim::stepped_pos(side, mp, dir)
                        .is_some_and(|(nx, ny)| sim::walkable_panel(&cur, side, nx, ny, air))
                    {
                        continue;
                    }
                    if stand_took_dmg {
                        let l = step_roll(&cur, dir | me_keep_b, 4, me_keep_b, opp_first, opp_after, 28);
                        let v = eff_hp_diff_only(&l, side);
                        if v > best_v + 0.005 {
                            best_v = v;
                            me_first = dir | me_keep_b;
                            me_ft = 4;
                            me_after = me_keep_b;
                        }
                    }
                    // 1-step align -> fire chip or full B-charge when no immediate hit yet
                    if best_v <= stand_v + 0.01 && (has_chip || me_b_full) {
                        let mut mid = cur.clone();
                        let mut moved = false;
                        for st in 0..12u32 {
                            let mut p = [Keys::empty(); 2];
                            p[me] = if st < 4 { dir | me_keep_b } else { me_keep_b };
                            p[other_idx] = if st < 4 { opp_first } else { opp_after };
                            if !sim::step_battle(&mut mid, p) { break; }
                            if mid.round_end().is_some() || !sim::fight_runs(&mid) || mid.is_dimmed() {
                                moved = false;
                                break;
                            }
                            if sim::navi_panel(&mid, side) != Some(mp) { moved = true; }
                            if moved && sim::navi_idle(&mid, side) { break; }
                        }
                        if moved && sim::navi_idle(&mid, side) {
                            if has_chip && mid.hands[me].remaining() > 0 {
                                let al = step_roll(&mid, Keys::A | me_keep_b, 2, me_keep_b, opp_after, opp_after, 32);
                                let va = stand_v + 0.92 * (eff_hp_diff_only(&al, side) - stand_v);
                                if va > best_v + 0.01 {
                                    best_v = va;
                                    me_first = dir | me_keep_b;
                                    me_ft = 4;
                                    me_after = me_keep_b;
                                }
                            }
                            if me_b_full {
                                let bl = step_roll(&mid, Keys::empty(), 2, Keys::empty(), opp_after, opp_after, 28);
                                let vb = stand_v + 0.92 * (eff_hp_diff_only(&bl, side) - stand_v);
                                if vb > best_v + 0.01 {
                                    best_v = vb;
                                    me_first = dir | me_keep_b;
                                    me_ft = 4;
                                    me_after = me_keep_b;
                                }
                            }
                            if two_step && best_v <= stand_v + 0.01 {
                                mids.push((dir, mid));
                            }
                        }
                    }
                }
                // Pure-simulator 2-step align (handles 2-row shots & back-column melee/Sword/WindRack hands
                // with zero heuristic movement: only steps if the 2-step path actually lands an attack!).
                if two_step && !stand_took_dmg && best_v <= stand_v + 0.01 && (has_chip || me_b_full) && !mids.is_empty() {
                    let mut seen2 = [[false; 4]; 7];
                    if (mp.x as usize) < 7 && (mp.y as usize) < 4 {
                        seen2[mp.x as usize][mp.y as usize] = true;
                    }
                    for &(_, ref mid) in &mids {
                        if let Some(p1) = sim::navi_panel(mid, side)
                            && (p1.x as usize) < 7 && (p1.y as usize) < 4
                        {
                            seen2[p1.x as usize][p1.y as usize] = true;
                        }
                    }
                    for (first_dir, mid) in mids {
                        let Some(p1) = sim::navi_panel(&mid, side) else { continue };
                        let air1 = sim::navi_status(&mid, side).contains(nettai_battle::collision::StatusFlags::AIRSHOE);
                        for dir2 in [Keys::UP, Keys::DOWN, Keys::RIGHT, Keys::LEFT] {
                            let Some((nx, ny)) = sim::stepped_pos(side, p1, dir2) else { continue };
                            if (nx as usize) >= 7 || (ny as usize) >= 4 || seen2[nx as usize][ny as usize] {
                                continue;
                            }
                            if !sim::walkable_panel(&mid, side, nx, ny, air1) {
                                continue;
                            }
                            seen2[nx as usize][ny as usize] = true;
                            let mut mid2 = mid.clone();
                            let mut moved2 = false;
                            for st in 0..12u32 {
                                let mut p = [Keys::empty(); 2];
                                p[me] = if st < 4 { dir2 | me_keep_b } else { me_keep_b };
                                p[other_idx] = opp_after;
                                if !sim::step_battle(&mut mid2, p) { break; }
                                if mid2.round_end().is_some() || !sim::fight_runs(&mid2) || mid2.is_dimmed() {
                                    moved2 = false;
                                    break;
                                }
                                if sim::navi_panel(&mid2, side) != Some(p1) { moved2 = true; }
                                if moved2 && sim::navi_idle(&mid2, side) { break; }
                            }
                            if moved2 && sim::navi_idle(&mid2, side) {
                                if has_chip && mid2.hands[me].remaining() > 0 {
                                    let al = step_roll(&mid2, Keys::A | me_keep_b, 2, me_keep_b, opp_after, opp_after, 30);
                                    let va = stand_v + 0.85 * (eff_hp_diff_only(&al, side) - stand_v);
                                    if va > best_v + 0.01 {
                                        best_v = va;
                                        me_first = first_dir | me_keep_b;
                                        me_ft = 4;
                                        me_after = me_keep_b;
                                    }
                                }
                                if me_b_full {
                                    let bl = step_roll(&mid2, Keys::empty(), 2, Keys::empty(), opp_after, opp_after, 26);
                                    let vb = stand_v + 0.85 * (eff_hp_diff_only(&bl, side) - stand_v);
                                    if vb > best_v + 0.01 {
                                        best_v = vb;
                                        me_first = first_dir | me_keep_b;
                                        me_ft = 4;
                                        me_after = me_keep_b;
                                    }
                                }
                            }
                        }
                    }
                }
                // Under `custom_screen_v3`, when holding an unspent chip or full B-charge and no immediate or
                // 1-step hit exists yet, take a safe 1-panel approach step toward enemy row / front
                // column so multi-panel melee & row-aligned combos realize their true engine physics.
                if allow_approach
                    && !stand_took_dmg
                    && best_v <= stand_v + 0.005
                    && (has_chip || me_b_full)
                    && let Some(ep) = sim::enemy_seen_panel(&cur, side)
                {
                    let mut app_dirs = [Keys::empty(); 2];
                    let mut n_app = 0usize;
                    if mp.y != ep.y {
                        app_dirs[n_app] = if ep.y < mp.y { Keys::UP } else { Keys::DOWN };
                        n_app += 1;
                    }
                    // In Nettai, `Keys::RIGHT` is forward toward the opponent for both sides.
                    app_dirs[n_app] = Keys::RIGHT;
                    n_app += 1;
                    for &adir in &app_dirs[..n_app] {
                        if sim::stepped_pos(side, mp, adir)
                            .is_some_and(|(nx, ny)| sim::walkable_panel(&cur, side, nx, ny, air))
                        {
                            let al = step_roll(&cur, adir | me_keep_b, 4, me_keep_b, opp_first, opp_after, 20);
                            if sim::navi_hp(&al, side) >= cur_own_hp && sim::navi_barrier_hp(&al, side) >= cur_own_bar {
                                me_first = adir | me_keep_b;
                                me_ft = 4;
                                me_after = me_keep_b;
                                break;
                            }
                        }
                    }
                }
            }
        }

        // Advance `cur` by `step_k` undimmed ticks.
        let mut step_und = 0u32;
        let mut st = 0u32;
        while step_und < step_k && undimmed < ticks && total < max_total {
            let k_me = if st < me_ft {
                me_first
            } else if me_after == (Keys::LEFT | Keys::B) && st < me_ft + 2 {
                Keys::LEFT | Keys::B
            } else if me_after == (Keys::LEFT | Keys::B) {
                me_keep_b
            } else {
                me_after
            };
            let k_opp = if st < 4 { opp_first } else { opp_after };
            let mut p = [Keys::empty(); 2];
            p[me] = k_me;
            p[other_idx] = k_opp;
            prev_me_b = k_me.contains(Keys::B);
            if !sim::step_battle(&mut cur, p) {
                break;
            }
            st += 1;
            total += 1;
            if !cur.is_dimmed() {
                step_und += 1;
                undimmed += 1;
            }
            if cur.round_end().is_some() || !sim::fight_runs(&cur) {
                break;
            }
        }
    }

    let delta = (eff_hp_diff_only(&cur, side) - hp0).clamp(-1.5, 1.5);
    (cur, delta)
}

/// Execute one direct custom-screen decision using the network (+ optional complete-hand search).
#[allow(clippy::too_many_arguments)]
pub fn decide_custom_screen(
    b: &Battle,
    side: u8,
    extra: &ObservationExtras,
    knobs: &SearchConfig,
    search_temp: f32,
    luck: u64,
    names: &Names,
    net: &Network,
    obs: &mut Observation,
    scratch: &mut Scratch,
) -> Option<CustomScreenDecision> {
    decide_custom_screen_with_telemetry(b, side, extra, knobs, search_temp, luck, names, net, obs, scratch, None)
}

/// Same as [`decide_custom_screen`], optionally emitting live telemetry when `telemetry` is enabled.
#[allow(clippy::too_many_arguments)]
pub fn decide_custom_screen_with_telemetry(
    b: &Battle,
    side: u8,
    extra: &ObservationExtras,
    knobs: &SearchConfig,
    search_temp: f32,
    luck: u64,
    names: &Names,
    net: &Network,
    obs: &mut Observation,
    scratch: &mut Scratch,
    telemetry: Option<&Telemetry>,
) -> Option<CustomScreenDecision> {
    let screen = b.custom.sides[side as usize].screen.as_ref().filter(|s| b.round.mode == mode::CUSTOM && s.phase == Phase::Choosing)?;
    let legal = legal_custom_screen_actions(b, side, extra.refused_slots, extra.refused_forms, extra.only_ok);
    if !legal.iter().any(|&v| v) {
        return None;
    }

    let viz_sink = telemetry.filter(|t| t.is_enabled());
    #[cfg(not(target_arch = "wasm32"))]
    let t0 = viz_sink.map(|_| std::time::Instant::now());
    let elapsed_us = || -> u32 {
        #[cfg(not(target_arch = "wasm32"))]
        {
            t0.map_or(0, |s| s.elapsed().as_micros().min(u32::MAX as u128) as u32)
        }
        #[cfg(target_arch = "wasm32")]
        {
            0
        }
    };

    observe::encode(b, side, names, extra, obs);
    let out = net.forward(obs, Heads::Screen, scratch);
    let mut logits = out.screen.unwrap();
    for i in 0..spec::SCREEN_ACTIONS {
        if !legal[i] {
            logits[i] = f32::NEG_INFINITY;
        }
    }
    let viz_root = viz_sink.map(|_| net.extract_viz(obs, side, scratch));

    let emit_screen_viz = |chosen_a: usize, scores: &[f32; spec::SCREEN_ACTIONS], v_s: f32, searched: bool| {
        if let (Some(sink), Some((pa, act))) = (viz_sink, viz_root) {
            let (panel_owner, ai_pos, opp_pos, hp_lead) = viz_board_state(b, side);
            let prior_p = softmax_probs(&logits, 1.0);
            let q_p = if searched { softmax_probs(scores, 0.25) } else { prior_p.clone() };
            let prior_argmax = (0..spec::SCREEN_ACTIONS)
                .filter(|&i| logits[i].is_finite())
                .max_by(|&a, &b| logits[a].total_cmp(&logits[b]))
                .unwrap_or(chosen_a);
            let mut order: Vec<usize> = (0..spec::SCREEN_ACTIONS).filter(|&i| logits[i].is_finite()).collect();
            order.sort_by(|&a, &b| {
                (b == chosen_a)
                    .cmp(&(a == chosen_a))
                    .then_with(|| scores[b].is_finite().cmp(&scores[a].is_finite()))
                    .then_with(|| {
                        if scores[a].is_finite() && scores[b].is_finite() {
                            scores[b].total_cmp(&scores[a])
                        } else {
                            prior_p[b].total_cmp(&prior_p[a])
                        }
                    })
            });
            let top_actions: Vec<VizAction> = order
                .into_iter()
                .take(TOP_ACTIONS)
                .map(|a| VizAction {
                    label: screen_action_label(a, screen),
                    prior: prior_p[a].clamp(0.0, 1.0),
                    search_bar: if searched && scores[a].is_finite() { q_p[a].clamp(0.0, 1.0) } else { prior_p[a].clamp(0.0, 1.0) },
                    q_value: if searched && scores[a].is_finite() { scores[a] } else { logits[a] },
                    chosen: a == chosen_a,
                    searched: searched && scores[a].is_finite(),
                })
                .collect();
            sink.publish(TelemetrySnapshot {
                seq: 0,
                phase: VizPhase::Custom,
                level: knobs.name.clone(),
                think_us: elapsed_us(),
                value: out.value.clamp(-1.0, 1.0),
                search_value: v_s.clamp(-1.0, 1.0),
                hp_lead,
                fast_leaf_strat: None,
                search_override: searched && chosen_a != prior_argmax,
                mode_tag: if searched { "HAND-SRCH".into() } else { "SCREEN".into() },
                panel_attn: pa,
                panel_owner,
                ai_pos,
                opp_pos,
                opp_dir: [0.0; 4],
                top_actions,
                activations: act,
            });
        }
    };

    let mut rng = SplitMix64::new(luck ^ 0x5C8E_E170);
    let legal_count = legal.iter().filter(|&&v| v).count();
    if knobs.custom_screen_lookahead == 0 || legal_count <= 1 {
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
        let scr_temp = if knobs.greedy { knobs.temperature } else { search_temp.max(knobs.temperature) };
        let a = if opening_form_choice && knobs.greedy && knobs.candidates >= 4 {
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
                choose(&logits, scr_temp, knobs.epsilon, knobs.greedy, &mut rng)?
            }
        } else {
            choose(&logits, scr_temp, knobs.epsilon, knobs.greedy, &mut rng)?
        };
        let mut pi = [0.0f32; spec::SCREEN_ACTIONS];
        pi[a] = 1.0;
        emit_screen_viz(a, &logits, out.value, false);
        return Some(CustomScreenDecision {
            action: a,
            choice: action_to_custom_screen_choice(a, screen),
            pi_search: pi,
            v_search: out.value,
        });
    }

    // Pure combinatorial complete-hand beam search across all custom-screen depths (zero heuristics!):
    // Enumerates all distinct maximal legal code-group & same-ID chip chains, all legal buttons
    // (Beast Out, Soul/FormOffer, Capsule, 2-seed Redeal/Shuffle), all legal Form-list entries
    // (Crosses) paired with their best legal code plan, and exact legal Program Advance pick
    // sequences (`content.program_advances()`). Completes each branch maximally to `OK -> mode::FIGHTING`
    // (`fight_start`) and scores with learned CRN `v_hand` + bounded tie-breaking prior (`0.005 * max(log_pi, -6)`).
    let screen_prior = 0.005;
    let prior_term = |lp: f32| screen_prior * lp.max(-6.0);
    let log_pi = log_softmax(&logits);
    let mut order: Vec<usize> = (0..spec::SCREEN_ACTIONS).filter(|&i| logits[i].is_finite()).collect();
    order.sort_by(|&a, &b| logits[b].total_cmp(&logits[a]).then(a.cmp(&b)));
    let mut top_m: Vec<usize> = Vec::with_capacity(14);
    if screen.selected == 0 {
        let side_folder = &b.custom.sides[side as usize].folder;
        let mut seen_chip_code: Vec<(ChipHandle, u8)> = Vec::with_capacity(10);
        let max_chip_roots = if knobs.custom_screen_v2 { SLOTS } else { knobs.custom_screen_lookahead.max(6) };
        let mut chip_roots = 0usize;
        for &i in &order {
            if i < SLOTS && matches!(screen.slots[i].kind, SlotKind::Chip { .. } | SlotKind::Offered(_)) {
                if chip_roots >= max_chip_roots {
                    continue;
                }
                if let Some(fc) = screen.chip_in(i as u8, side_folder) {
                    let key = (fc.id, fc.code.0);
                    if seen_chip_code.contains(&key) {
                        continue;
                    }
                    seen_chip_code.push(key);
                }
                top_m.push(i);
                chip_roots += 1;
            }
        }
        // Always include all legal non-OK buttons (Beast Out, Capsule, Shuffle/Add, etc.)
        for &i in &order {
            if i < SLOTS && matches!(screen.slots[i].kind, SlotKind::Button { .. }) && !top_m.contains(&i) {
                top_m.push(i);
            }
        }
        // Always include all legal form-list entries (e.g. all EXE6 Crosses) so `v_hand` can
        // evaluate every elemental counter-pick instead of being blind to lower-prior Crosses!
        for &i in &order {
            if i >= SLOTS && !top_m.contains(&i) {
                top_m.push(i);
            }
        }
        if let Some(&first_a) = order.first()
            && !top_m.contains(&first_a)
        {
            top_m.push(first_a);
        }
    } else {
        // At selected >= 1: test OK (stop with current hand) + all remaining legal chips, buttons, and top-2 forms!
        if let Some(ok_slot) = (0..SLOTS).find(|&i| legal[i] && matches!(screen.slots[i].kind, SlotKind::Ok)) {
            top_m.push(ok_slot);
        }
        let mut chips_added = 0usize;
        let mut forms_added = 0usize;
        for &i in &order {
            if top_m.contains(&i) {
                continue;
            }
            if i < SLOTS {
                if matches!(screen.slots[i].kind, SlotKind::Button { .. }) {
                    top_m.push(i);
                } else if matches!(screen.slots[i].kind, SlotKind::Chip { .. } | SlotKind::Offered(_)) && chips_added < knobs.custom_screen_lookahead.max(4) {
                    top_m.push(i);
                    chips_added += 1;
                }
            } else if forms_added < 2 {
                top_m.push(i);
                forms_added += 1;
            }
        }
    }

    let score_fight_start = |end_b: &Battle, obs: &mut Observation, scratch: &mut Scratch| -> f32 {
        let end_extra = ObservationExtras {
            delay: knobs.delay,
            log: extra.log,
            enemy_stationary_ticks: extra.enemy_stationary_ticks,
            own_stationary_ticks: extra.own_stationary_ticks,
            memory: extra.memory,
            ..ObservationExtras::default()
        };
        if knobs.use_vhand_custom_screen && net.has_vhand() {
            observe::encode(end_b, side, names, &end_extra, obs);
            let out_after = net.forward(obs, Heads::ScreenValue, scratch);
            return out_after.v_hand.unwrap_or(out_after.value);
        }
        if net.has_state_eval() {
            observe::encode_fast_leaf(end_b, side, names, &end_extra, obs);
            if let Some([se_screen, _, _, lt_screen, _]) = net.eval_state_eval_full(obs) {
                let base_s = if knobs.state_eval_blend > 0.0
                    && knobs.state_eval_blend < 1.0
                    && net.has_fast_leaf()
                    && let Some((fl_vh, fl_flag)) = net.eval_fast_leaf(obs)
                    && fl_flag > 0.5
                {
                    let b = knobs.state_eval_blend;
                    b * se_screen + (1.0 - b) * fl_vh
                } else {
                    se_screen
                };
                let lt_s = if knobs.custom_screen_lt_weight > 0.0 && net.has_state_eval_lt() {
                    knobs.custom_screen_lt_weight * (lt_screen * 0.5).tanh()
                } else {
                    0.0
                };
                return base_s + lt_s;
            }
        }
        // Use dedicated CRN `fl_*` hand critic (`eval_fast_leaf` channel 0 when channel 1 flag > 0.5):
        // 100% disjoint from Fight Transformer, direct access to all 6 hand chips & forms, 20x faster!
        if net.has_fast_leaf() {
            observe::encode_fast_leaf(end_b, side, names, &end_extra, obs);
            if let Some((fl_vh, fl_flag)) = net.eval_fast_leaf(obs)
                && fl_flag > 0.5
            {
                return fl_vh;
            }
        }
        observe::encode(end_b, side, names, &end_extra, obs);
        let out_after = net.forward(obs, Heads::All, scratch);
        out_after.v_hand.or(out_after.hp_delta).unwrap_or(out_after.value)
    };

    let max_dec = net.screen_decisions();
    let code_plans = enumerate_legal_code_plans(b, side, &legal, &logits);
    let pa_seqs = observe::find_legal_pa_sequences(b, side);
    let run_plan_to_fight = |mut cur: Battle, plan: &[usize], rng: &mut SplitMix64| -> Battle {
        for &sl in plan {
            if cur.round.mode != mode::CUSTOM {
                break;
            }
            cur = preview_custom_screen_choice(&cur, side, CustomScreenChoice::Pick(sl as u8), rng.next_u64());
        }
        complete_hand_fast_maximal(cur, side, &logits, extra, rng, max_dec)
    };

    // Under `custom_screen_v2`, include all remaining legal chips at `selected == 0` if they can unlock
    // a Soul Unison / FormOffer sacrifice button (fixes low EXE4/EXE5 transformation rate!).
    if knobs.custom_screen_v2 && screen.selected == 0 {
        for &i in &order {
            if i < SLOTS
                && !top_m.contains(&i)
                && matches!(screen.slots[i].kind, SlotKind::Chip { .. } | SlotKind::Offered(_))
            {
                let probe_b = preview_custom_screen_choice(b, side, CustomScreenChoice::Pick(i as u8), rng.next_u64());
                if probe_b.round.mode == mode::CUSTOM
                    && probe_custom_screen_buttons(&probe_b, side).iter().any(|e| matches!(e, protocol::ButtonEffect::Form(_)))
                {
                    top_m.push(i);
                }
            }
        }
    }

    let has_form_btn_now = top_m
        .iter()
        .any(|&a| a < SLOTS && matches!(extra.button_effects[a], protocol::ButtonEffect::Form(_)));
    let want_vhand_top = knobs.vhand_custom_screen_weight > 0.0 && net.has_vhand() && (screen.selected == 0 || (screen.selected == 1 && has_form_btn_now));
    let want_screen_sim = ((knobs.custom_screen_sim_k > 0 && knobs.custom_screen_sim_weight > 0.0) || want_vhand_top)
        && (screen.selected == 0 || (screen.selected == 1 && has_form_btn_now) || knobs.custom_screen_v3 || knobs.custom_screen_sim_follow);
    let mut best_end: [Option<Battle>; spec::SCREEN_ACTIONS] = std::array::from_fn(|_| None);
    let mut q_scores = [f32::NEG_INFINITY; spec::SCREEN_ACTIONS];
    let mut imp_logits = [f32::NEG_INFINITY; spec::SCREEN_ACTIONS];
    let screen_beta = (search_temp * 4.0).max(0.06);
    let mut best_v = f32::NEG_INFINITY;
    for &a in &top_m {
        let choice = action_to_custom_screen_choice(a, screen);
        // Stochastic Redeal/Shuffle buttons: average independent RNG draws for low-variance `v_hand`.
        if a < SLOTS && matches!(extra.button_effects[a], protocol::ButtonEffect::Redeal) {
            let n_draws = if knobs.custom_screen_v2 { 4usize } else { 2usize };
            let mut sum_v = 0.0f32;
            for _ in 0..n_draws {
                let after_redeal = preview_custom_screen_choice(b, side, choice, rng.next_u64());
                let end_r = complete_hand_fast_maximal(after_redeal, side, &logits, extra, &mut rng, max_dec);
                sum_v += score_fight_start(&end_r, obs, scratch);
            }
            let v = sum_v / n_draws as f32;
            q_scores[a] = v + prior_term(log_pi[a]);
            imp_logits[a] = log_pi[a] + v / screen_beta;
            best_v = best_v.max(v);
            continue;
        }
        let after_first = preview_custom_screen_choice(b, side, choice, rng.next_u64());
        // If picking a chip at selected == 0 newly unlocked a FormOffer button (EXE4 Double Soul /
        // EXE5 Soul Unison), also evaluate sacrificing it to transform and completing the post-Soul hand!
        let mut alt_branch_v = f32::NEG_INFINITY;
        let mut alt_branch_end: Option<Battle> = None;
        if screen.selected == 0
            && after_first.round.mode == mode::CUSTOM
            && matches!(choice, CustomScreenChoice::Pick(_))
        {
            let effs = probe_custom_screen_buttons(&after_first, side);
            if let Some(btn_slot) = effs.iter().position(|e| matches!(e, protocol::ButtonEffect::Form(_))) {
                let after_btn = preview_custom_screen_choice(&after_first, side, CustomScreenChoice::Press(btn_slot as u8), rng.next_u64());
                let end_soul = complete_hand_fast_maximal(after_btn.clone(), side, &logits, extra, &mut rng, max_dec);
                let vs = score_fight_start(&end_soul, obs, scratch);
                if vs > alt_branch_v {
                    alt_branch_v = vs;
                    if want_screen_sim { alt_branch_end = Some(end_soul); }
                }
                if knobs.custom_screen_v2 && after_btn.round.mode == mode::CUSTOM {
                    let post_legal = legal_custom_screen_actions(&after_btn, side, 0, 0, false);
                    for plan in enumerate_legal_code_plans(&after_btn, side, &post_legal, &logits).iter().take(3) {
                        let end_sp = run_plan_to_fight(after_btn.clone(), plan, &mut rng);
                        let vsp = score_fight_start(&end_sp, obs, scratch);
                        if vsp > alt_branch_v {
                            alt_branch_v = vsp;
                            if want_screen_sim { alt_branch_end = Some(end_sp); }
                        }
                    }
                }
            }
        }
        // For form-list choices (e.g. EXE6 Crosses) and non-Redeal buttons (e.g. Beast Out /
        // Soul / Capsule), evaluate pairing the action with all distinct compatible legal
        // code-group plans (up to 4) AND Program Advances under `custom_screen_v2`!
        if matches!(choice, CustomScreenChoice::ChooseForm(_) | CustomScreenChoice::Press(_))
            && after_first.round.mode == mode::CUSTOM
        {
            for plan in code_plans.iter().take(4) {
                let end_fc = run_plan_to_fight(after_first.clone(), plan, &mut rng);
                let vfc = score_fight_start(&end_fc, obs, scratch);
                if vfc > alt_branch_v {
                    alt_branch_v = vfc;
                    if want_screen_sim { alt_branch_end = Some(end_fc); }
                }
            }
            if knobs.custom_screen_v2 {
                for pa_seq in &pa_seqs {
                    let end_fpa = run_plan_to_fight(after_first.clone(), pa_seq, &mut rng);
                    let vfpa = score_fight_start(&end_fpa, obs, scratch);
                    if vfpa > alt_branch_v {
                        alt_branch_v = vfpa;
                        if want_screen_sim { alt_branch_end = Some(end_fpa); }
                    }
                }
            }
        }
        let end_b = if matches!(choice, CustomScreenChoice::Ok) {
            after_first
        } else {
            complete_hand_fast_maximal(after_first, side, &logits, extra, &mut rng, max_dec)
        };
        let v_main = score_fight_start(&end_b, obs, scratch);
        let v = v_main.max(alt_branch_v);
        q_scores[a] = v + prior_term(log_pi[a]);
        imp_logits[a] = log_pi[a] + v / screen_beta;
        best_v = best_v.max(v);
        if want_screen_sim {
            best_end[a] = if alt_branch_v > v_main && alt_branch_end.is_some() {
                alt_branch_end
            } else {
                Some(end_b)
            };
        }
    }

    // Evaluate all distinct maximal legal code-group and same-ID chip plans (pure engine legality -> `v_hand`):
    let side_folder = &b.custom.sides[side as usize].folder;
    for plan in &code_plans {
        let Some(&first_slot) = plan.first() else { continue };
        if first_slot >= SLOTS || !legal[first_slot] {
            continue;
        }
        let end_plan = run_plan_to_fight(b.clone(), plan, &mut rng);
        let v_plan = score_fight_start(&end_plan, obs, scratch);
        let q_plan = v_plan + prior_term(log_pi[first_slot]);
        if q_plan > q_scores[first_slot] {
            q_scores[first_slot] = q_plan;
            imp_logits[first_slot] = log_pi[first_slot] + v_plan / screen_beta;
            best_v = best_v.max(v_plan);
            if want_screen_sim {
                best_end[first_slot] = Some(end_plan);
            }
        }
        // Under `custom_screen_v2`, also test placing each distinct non-modifier chip in the chain first
        // so order-aware value networks can optimize chip execution order (e.g. setup/dispel first)!
        if knobs.custom_screen_v2 && plan.len() >= 2 {
            let mut seen_first_id = Vec::with_capacity(4);
            if let Some(fc) = screen.chip_in(first_slot as u8, side_folder) {
                seen_first_id.push(fc.id);
            }
            for (idx, &alt_first) in plan.iter().enumerate().skip(1) {
                if alt_first >= SLOTS || !legal[alt_first] {
                    continue;
                }
                if let Some(fc) = screen.chip_in(alt_first as u8, side_folder) {
                    if b.content.chip(fc.id).modifier.is_some() || seen_first_id.contains(&fc.id) {
                        continue;
                    }
                    seen_first_id.push(fc.id);
                }
                let mut reordered = Vec::with_capacity(plan.len());
                reordered.push(alt_first);
                for (j, &sl) in plan.iter().enumerate() {
                    if j != idx {
                        reordered.push(sl);
                    }
                }
                let end_ro = run_plan_to_fight(b.clone(), &reordered, &mut rng);
                let v_ro = score_fight_start(&end_ro, obs, scratch);
                let q_ro = v_ro + prior_term(log_pi[alt_first]);
                if q_ro > q_scores[alt_first] {
                    q_scores[alt_first] = q_ro;
                    imp_logits[alt_first] = log_pi[alt_first] + v_ro / screen_beta;
                    best_v = best_v.max(v_ro);
                    if want_screen_sim {
                        best_end[alt_first] = Some(end_ro);
                    }
                }
            }
        }
        // Under `custom_screen_sim_follow`, also evaluate non-maximal subsets dropping `*`-code chips from
        // length >= 3 chains so dispel/utility chips can be conserved when waiting beats spending.
        if knobs.custom_screen_sim_follow && plan.len() >= 3 {
            let mut dropped = 0usize;
            for (idx, &drop_sl) in plan.iter().enumerate() {
                if dropped >= 2 {
                    break;
                }
                let is_ast = screen
                    .chip_in(drop_sl as u8, side_folder)
                    .is_some_and(|fc| fc.code == ChipCode::ASTERISK && b.content.chip(fc.id).modifier.is_none());
                if !is_ast {
                    continue;
                }
                let sub: Vec<usize> = plan.iter().enumerate().filter(|&(j, _)| j != idx).map(|(_, &sl)| sl).collect();
                let Some(&sub_first) = sub.first() else { continue };
                if sub_first >= SLOTS || !legal[sub_first] {
                    continue;
                }
                dropped += 1;
                let end_sub = run_plan_to_fight(b.clone(), &sub, &mut rng);
                let v_sub = score_fight_start(&end_sub, obs, scratch);
                let q_sub = v_sub + prior_term(log_pi[sub_first]);
                if q_sub > q_scores[sub_first] {
                    q_scores[sub_first] = q_sub;
                    imp_logits[sub_first] = log_pi[sub_first] + v_sub / screen_beta;
                    best_v = best_v.max(v_sub);
                    if want_screen_sim {
                        best_end[sub_first] = Some(end_sub);
                    }
                }
            }
        }
    }

    // Exact Program Advance sequence discovery (zero heuristics: engine `content.program_advances()` -> `v_hand`):
    let selected_now: Vec<usize> = screen.selection().iter().map(|&p| p as usize).collect();
    for pa_seq in &pa_seqs {
        let start_idx = if !selected_now.is_empty() && pa_seq.starts_with(&selected_now) {
            selected_now.len()
        } else {
            0
        };
        let Some(&first_slot) = pa_seq.get(start_idx) else { continue };
        if first_slot >= SLOTS || !legal[first_slot] {
            continue;
        }
        let mut cur = b.clone();
        let mut ok_seq = true;
        for &sl in &pa_seq[start_idx..] {
            if cur.round.mode != mode::CUSTOM {
                ok_seq = false;
                break;
            }
            cur = preview_custom_screen_choice(&cur, side, CustomScreenChoice::Pick(sl as u8), rng.next_u64());
        }
        if ok_seq {
            let end_pa = complete_hand_fast_maximal(cur, side, &logits, extra, &mut rng, max_dec);
            let v_pa = score_fight_start(&end_pa, obs, scratch);
            let q_pa = v_pa + prior_term(log_pi[first_slot]);
            if q_pa > q_scores[first_slot] {
                q_scores[first_slot] = q_pa;
                imp_logits[first_slot] = log_pi[first_slot] + v_pa / screen_beta;
                best_v = best_v.max(v_pa);
                if want_screen_sim {
                    best_end[first_slot] = Some(end_pa);
                }
            }
        }
    }

    // Optional pure-engine CRN micro-rollout preview over the top-K static candidate hands
    // (100% fair sanitized public state, zero heuristics): captures exact interaction physics
    // (barriers/auras, elemental weaknesses, panel reach, combos) that static snapshots miss.
    if want_screen_sim {
        let mut sim_cands: Vec<usize> = (0..spec::SCREEN_ACTIONS)
            .filter(|&a| q_scores[a].is_finite() && best_end[a].is_some())
            .collect();
        sim_cands.sort_by(|&a, &bi| q_scores[bi].total_cmp(&q_scores[a]).then(a.cmp(&bi)));
        let mut chosen_sim: Vec<usize> = Vec::with_capacity(knobs.custom_screen_sim_k + 6);
        let mut seen_sigs = Vec::with_capacity(knobs.custom_screen_sim_k + 6);
        let hand_sig = |eb: &Battle| {
            let h = &eb.hands[side as usize];
            (h.ids, h.damage, eb.stats[side as usize].form)
        };
        let k_base = if knobs.custom_screen_sim_k > 0 { knobs.custom_screen_sim_k } else { 8 };
        let k_limit = if (knobs.custom_screen_v3 || knobs.custom_screen_sim_follow) && screen.selected > 0 && !has_form_btn_now {
            k_base.min(if knobs.custom_screen_sim_follow { 6 } else { 4 })
        } else {
            k_base
        };
        let is_form_action = |a: usize| {
            a >= SLOTS
                || (a < SLOTS
                    && matches!(screen.slots[a].kind, SlotKind::Button { .. })
                    && !matches!(extra.button_effects[a], protocol::ButtonEffect::Redeal))
        };
        let forms_guaranteed = knobs.custom_screen_v2 && (screen.selected == 0 || has_form_btn_now);
        for &a in &sim_cands {
            if chosen_sim.len() >= k_limit {
                break;
            }
            if forms_guaranteed && is_form_action(a) {
                continue;
            }
            if let Some(ref eb) = best_end[a] {
                let sig = hand_sig(eb);
                if !seen_sigs.contains(&sig) {
                    seen_sigs.push(sig);
                    chosen_sim.push(a);
                }
            }
        }
        // Always include all legal form-list entries (e.g. every Cross) and non-Redeal special
        // buttons (Beast Out, Soul/FormOffer, Capsule) under `custom_screen_v2` (or top-1 form otherwise)
        // so elemental/aura counter-forms and transformations are always physics-checked.
        if screen.selected == 0 || has_form_btn_now {
            for &a in &sim_cands {
                if is_form_action(a) && !chosen_sim.contains(&a) {
                    if let Some(ref eb) = best_end[a] {
                        let sig = hand_sig(eb);
                        if !seen_sigs.contains(&sig) {
                            seen_sigs.push(sig);
                            chosen_sim.push(a);
                        }
                    }
                    if !knobs.custom_screen_v2 {
                        break;
                    }
                }
            }
        }
        if chosen_sim.len() >= 2 {
            let base_ticks = if knobs.custom_screen_sim_ticks > 0 { knobs.custom_screen_sim_ticks } else { 160 };
            let sim_ticks = if (knobs.custom_screen_v3 || knobs.custom_screen_sim_follow) && screen.selected > 0 && !has_form_btn_now {
                base_ticks.min(if knobs.custom_screen_sim_follow { 220 } else { 180 })
            } else {
                base_ticks
            };
            let crn_seed = rng.next_u64();
            let do_sim = knobs.custom_screen_sim_k > 0 && knobs.custom_screen_sim_weight > 0.0;
            let mut sims: Vec<(usize, f32)> = Vec::with_capacity(chosen_sim.len());
            let mut sum_s = 0.0f32;
            let mut vhs: Vec<(usize, f32)> = Vec::with_capacity(chosen_sim.len());
            let mut sum_vh = 0.0f32;
            // Pre-run `custom_screen_micro_rollout` in parallel across CPU cores when enabled in live play
            // (`extra.parallel_custom_screen_sim`), storing results in exact `chosen_sim` order for
            // bit-for-bit deterministic summation and tie-breaking.
            let mut par_rollouts: Vec<Option<(Battle, f32)>> = if do_sim && extra.parallel_custom_screen_sim {
                let jobs: Vec<Option<Battle>> = chosen_sim.iter().map(|&a| best_end[a].clone()).collect();
                let n_jobs = jobs.len();
                let n_threads = std::thread::available_parallelism()
                    .map_or(1, |n| n.get())
                    .min(n_jobs)
                    .min(8);
                if n_threads >= 2 {
                    let next_i = std::sync::atomic::AtomicUsize::new(0);
                    let slots: Vec<std::sync::Mutex<Option<(Battle, f32)>>> = (0..n_jobs).map(|_| std::sync::Mutex::new(None)).collect();
                    let s_v3 = knobs.custom_screen_v3;
                    let s_2step = knobs.custom_screen_sim_2step;
                    std::thread::scope(|scope| {
                        let jobs_ref = &jobs;
                        let next_ref = &next_i;
                        let slots_ref = &slots;
                        for _ in 0..n_threads {
                            scope.spawn(move || {
                                loop {
                                    let idx = next_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                    if idx >= n_jobs {
                                        break;
                                    }
                                    if let Some(ref eb) = jobs_ref[idx] {
                                        let res = custom_screen_micro_rollout(eb, side, sim_ticks, crn_seed, s_v3, s_2step);
                                        if let Ok(mut g) = slots_ref[idx].lock() {
                                            *g = Some(res);
                                        }
                                    }
                                }
                            });
                        }
                    });
                    slots.into_iter().map(|m| m.into_inner().ok().flatten()).collect()
                } else {
                    Vec::new()
                }
            } else {
                Vec::new()
            };
            for (ci, &a) in chosen_sim.iter().enumerate() {
                if let Some(ref end_b) = best_end[a] {
                    if want_vhand_top {
                        let vh_extra = ObservationExtras {
                            delay: knobs.delay,
                            log: extra.log,
                            enemy_stationary_ticks: extra.enemy_stationary_ticks,
                            own_stationary_ticks: extra.own_stationary_ticks,
                            memory: extra.memory,
                            ..ObservationExtras::default()
                        };
                        observe::encode(end_b, side, names, &vh_extra, obs);
                        let out_vh = net.forward(obs, Heads::ScreenValue, scratch);
                        let vh = out_vh.v_hand.unwrap_or(out_vh.value);
                        vhs.push((a, vh));
                        sum_vh += vh;
                    }
                    if do_sim {
                        let (term_b, mut sv) = if ci < par_rollouts.len()
                            && let Some(res) = par_rollouts[ci].take()
                        {
                            res
                        } else {
                            custom_screen_micro_rollout(end_b, side, sim_ticks, crn_seed, knobs.custom_screen_v3, knobs.custom_screen_sim_2step)
                        };
                        let td_w = if knobs.custom_screen_v3 { 0.35 } else { knobs.custom_screen_sim_td };
                        let lt_td_w = if net.has_state_eval_lt() { knobs.custom_screen_sim_lt_weight } else { 0.0 };
                        if td_w > 0.0 || lt_td_w > 0.0 {
                            if term_b.round_end().is_some() {
                                let local = term_b.round.local_side & 1;
                                let ko = match term_b.fight.state {
                                    nettai_battle::battle::fight::WIN => if local == side { 0.50 } else { -0.50 },
                                    nettai_battle::battle::fight::LOSE => if local == side { -0.50 } else { 0.50 },
                                    _ => 0.0,
                                };
                                sv += ko;
                            } else if sim::fight_runs(&term_b) {
                                // TD-T Bellman neural continuation value at tick T:
                                // - `td_w`: tactical `score_fight_start`
                                // - `lt_td_w`: decoupled long-term full-game value (`eval_lt_out[1]`, seeing
                                //   remaining reserve Crosses `avail_forms`, `own_bugs`, `own_folder`, `MatchMemory`!)
                                if td_w > 0.0 {
                                    sv += td_w * score_fight_start(&term_b, obs, scratch);
                                }
                                if lt_td_w > 0.0 {
                                    let term_extra = ObservationExtras {
                                        delay: knobs.delay,
                                        log: extra.log,
                                        enemy_stationary_ticks: extra.enemy_stationary_ticks,
                                        own_stationary_ticks: extra.own_stationary_ticks,
                                        memory: extra.memory,
                                        ..ObservationExtras::default()
                                    };
                                    observe::encode_fast_leaf(&term_b, side, names, &term_extra, obs);
                                    if let Some([_, _, _, _, lt_fight]) = net.eval_state_eval_full(obs) {
                                        sv += lt_td_w * (lt_fight * 0.5).tanh();
                                    }
                                }
                            }
                        }
                        sims.push((a, sv));
                        sum_s += sv;
                    }
                }
            }
            if !vhs.is_empty() {
                let mean_vh = sum_vh / vhs.len() as f32;
                for &(a, vh) in &vhs {
                    let bonus = knobs.vhand_custom_screen_weight * (vh - mean_vh);
                    q_scores[a] += bonus;
                    imp_logits[a] += bonus / screen_beta;
                    best_v = best_v.max(q_scores[a]);
                }
            }
            if !sims.is_empty() {
                let mean_s = sum_s / sims.len() as f32;
                let mut best_sim_q = f32::NEG_INFINITY;
                for &(a, sv) in &sims {
                    let bonus = knobs.custom_screen_sim_weight * (sv - mean_s);
                    q_scores[a] += bonus;
                    imp_logits[a] += bonus / screen_beta;
                    best_sim_q = best_sim_q.max(q_scores[a]);
                    best_v = best_v.max(q_scores[a]);
                }
                // Prevent unsimulated lower-ranked non-Redeal actions from accidentally outscoring
                // simulated candidates solely because a simulated hand received a negative bonus.
                for &u in &sim_cands {
                    let is_redeal = u < SLOTS && matches!(extra.button_effects[u], protocol::ButtonEffect::Redeal);
                    if !is_redeal && !chosen_sim.contains(&u) && q_scores[u] >= best_sim_q {
                        q_scores[u] = best_sim_q - 1e-4;
                    }
                }
            }
        }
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
    // `q_scores` is in `v_hand` HP-delta units (~0.02-0.15), NOT logit units: scale non-greedy
    // sampling temperature so RL/GRPO collection explores close hands without randomizing picks.
    let scr_q_temp = if knobs.greedy { knobs.temperature } else { (knobs.temperature * 0.03).max(0.008) };
    let a = if !knobs.greedy && opening_form_choice && knobs.candidates >= 4 {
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
            choose(&q_scores, scr_q_temp, knobs.epsilon, knobs.greedy, &mut rng)?
        }
    } else {
        choose(&q_scores, scr_q_temp, knobs.epsilon, knobs.greedy, &mut rng)?
    };
    let v_out = if best_v.is_finite() { best_v } else { out.value };
    emit_screen_viz(a, &q_scores, v_out, true);
    Some(CustomScreenDecision {
        action: a,
        choice: action_to_custom_screen_choice(a, screen),
        pi_search: pi,
        v_search: v_out,
    })
}
