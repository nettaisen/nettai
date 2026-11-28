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
use crate::hybrid::observe::{self, HybridExtra, HybridNames, HybridObs, legal_screen_actions, probe_screen_buttons};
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
    // Exact terminal outcomes take precedence over the neural estimator.
    if leaf.round.mode == mode::FIGHTING {
        let local = leaf.round.local_side & 1;
        match leaf.fight.state {
            nettai_battle::battle::fight::WIN => return if local == side { 1.0 } else { -1.0 },
            nettai_battle::battle::fight::LOSE => return if local == side { -1.0 } else { 1.0 },
            nettai_battle::battle::fight::DRAW => return 0.0,
            _ => {}
        }
    }
    let extra = HybridExtra { delay, log, enemy_stationary_ticks, ..HybridExtra::default() };
    observe::encode(leaf, side, names, &extra, obs);
    net.forward(obs, HybridHeads::Value, scratch).value
}

/// Roll out `(first, first_ticks, after)` for `side` against `opp_keys` (held for `k` ticks then idle)
/// for `horizon` undimmed ticks (capped at `cap` total ticks), tracking `AttackHistory`.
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
    mut log: AttackHistory,
) -> (Battle, AttackHistory) {
    let mut c = sim.clone();
    let other = (side ^ 1) as usize;
    let me = side as usize;
    let mut undimmed = 0u32;
    let mut t = 0u32;
    while undimmed < horizon && t < cap {
        let mut press = [Keys::empty(); 2];
        press[me] = if t < first_ticks { first } else { after };
        press[other] = if t < k { opp_keys } else { Keys::empty() };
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
    let mut t = 0u32;
    for &(keys, dur) in seq {
        for _ in 0..dur {
            if t >= cap {
                return (c, log);
            }
            let mut press = [Keys::empty(); 2];
            press[me] = keys;
            press[other] = if t < k { opp_keys } else { Keys::empty() };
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
        press[other] = if t < k { opp_keys } else { Keys::empty() };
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
    let mut sim = sim::sanitize_battle(&ctx.snap, side, rng.next_u64());
    let mut log = ctx.attack_log;
    for &held in &ctx.past_inputs {
        let mut both = [Keys::empty(); 2];
        both[side as usize] = held;
        if !sim::step_battle(&mut sim, both) {
            break;
        }
        log.push(&sim);
        if !sim::fight_runs(&sim) {
            break;
        }
    }

    let keep_b = ctx.past_inputs.last().copied().unwrap_or(Keys::empty()) & Keys::B;
    let keep_a = ctx.past_inputs.last().copied().unwrap_or(Keys::empty()) & Keys::A;
    let stand_action = act::fight_action(keep_b) as usize;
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
                if v_cut > v_base + 0.01 {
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
        let root_extra = HybridExtra { delay: knobs.delay, log, enemy_stationary_ticks: ctx.enemy_stationary_ticks, ..HybridExtra::default() };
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

    // 4. Build opponent rollout branches from `opp_logits`.
    let opp_branches: Vec<(Keys, f32)> = if knobs.opp_branches == 0 {
        vec![(Keys::empty(), 1.0)]
    } else {
        let opp_probs = softmax_probs(&opp_logits, 1.0);
        let mut order: Vec<usize> = (0..spec::FIGHT_ACTIONS).collect();
        order.sort_by(|&a, &b| opp_probs[b].total_cmp(&opp_probs[a]));
        if knobs.opp_branches == 1 || opp_probs[order[0]] >= 0.85 {
            vec![(act::fight_buttons(order[0] as i32), 1.0)]
        } else {
            let p0 = opp_probs[order[0]];
            let p1 = opp_probs[order[1]];
            let s = (p0 + p1).max(1e-6);
            vec![(act::fight_buttons(order[0] as i32), p0 / s), (act::fight_buttons(order[1] as i32), p1 / s)]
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
    // Always let V(leaf) consider releasing B (action 0) when holding B, or firing buster/charge.
    if keep_b.contains(Keys::B) && !cands.contains(&0) {
        cands.push(0);
    } else if !keep_b.contains(Keys::B) && !cands.contains(&1) {
        cands.push(1);
    }
    // On Hard (candidates >= 6), never prune away a cardinal dodge/step or B+Back special
    // before V(leaf) gets to roll it out.
    if knobs.candidates >= 6 {
        for dir in [Keys::UP, Keys::DOWN, Keys::LEFT, Keys::RIGHT] {
            let ma = act::fight_action(dir | keep_b) as usize;
            if !cands.contains(&ma) {
                cands.push(ma);
            }
        }
        let back_b = act::fight_action((if side == 0 { Keys::LEFT } else { Keys::RIGHT }) | Keys::B) as usize;
        if !cands.contains(&back_b) {
            cands.push(back_b);
        }
    }

    let mut q_scores = [f32::NEG_INFINITY; spec::FIGHT_ACTIONS];
    let mut primary_v = [f32::NEG_INFINITY; spec::FIGHT_ACTIONS];
    let mut best_v_only = f32::NEG_INFINITY;

    // Pass 1: evaluate all K candidates against primary opponent branch.
    let (opp0, wt0) = opp_branches[0];
    for &a in &cands {
        let held = act::fight_buttons(a as i32);
        let after = held & Keys::B;
        let (leaf, llog) = rollout_battle(&sim, side, held, knobs.k, after, opp0, knobs.k, knobs.horizon, knobs.cap, log);
        let v0 = eval_leaf(&leaf, side, names, knobs.delay, llog, ctx.enemy_stationary_ticks, net, obs, scratch);
        primary_v[a] = v0;
        q_scores[a] = v0 + knobs.prior * log_pi[a];
        best_v_only = best_v_only.max(v0);
    }

    // Pass 2: refine only the top-3 candidates against secondary opponent branch (prunes wasted rollouts).
    if opp_branches.len() >= 2 {
        let (opp1, wt1) = opp_branches[1];
        let mut top3 = cands.clone();
        top3.sort_by(|&a, &b| q_scores[b].total_cmp(&q_scores[a]));
        for &a in top3.iter().take(3) {
            let held = act::fight_buttons(a as i32);
            let after = held & Keys::B;
            let (leaf, llog) = rollout_battle(&sim, side, held, knobs.k, after, opp1, knobs.k, knobs.horizon, knobs.cap, log);
            let v1 = eval_leaf(&leaf, side, names, knobs.delay, llog, ctx.enemy_stationary_ticks, net, obs, scratch);
            let ev = wt0 * primary_v[a] + wt1 * v1;
            q_scores[a] = ev + knobs.prior * log_pi[a];
            best_v_only = best_v_only.max(ev);
        }
    }

    // 6. Optional 2-ply lookahead on walkable cardinal steps (`Step -> Fire A / Release B`),
    // scored purely by V(leaf) so 1-step-away attacks/charge shots are discovered without heuristics.
    if knobs.two_ply && sim::navi_idle(&sim, side) {
        let start_panel = sim::navi_panel(&sim, side);
        let has_chip = sim.hands[side as usize].remaining() > 0;
        let holding_b = keep_b.contains(Keys::B);
        if has_chip || holding_b {
            let step_horizon = knobs.k.max(6);
            let follow_horizon = knobs.horizon.saturating_sub(step_horizon).max(24);
            for dir in [Keys::UP, Keys::DOWN, Keys::LEFT, Keys::RIGHT] {
                let step_keys = dir | keep_b;
                let move_a = act::fight_action(step_keys) as usize;
                let (mid, mid_log) = rollout_battle(&sim, side, step_keys, knobs.k, keep_b, opp0, knobs.k, step_horizon, step_horizon + 4, log);
                if mid.round_end().is_some() || !sim::fight_runs(&mid) || mid.is_dimmed() {
                    continue;
                }
                if sim::navi_panel(&mid, side) == start_panel {
                    continue;
                }
                let mut follow_keys_list = [Keys::empty(); 2];
                let mut n_follow = 0usize;
                if has_chip && mid.hands[side as usize].remaining() > 0 {
                    follow_keys_list[n_follow] = Keys::A | keep_b;
                    n_follow += 1;
                }
                if holding_b {
                    follow_keys_list[n_follow] = Keys::empty();
                    n_follow += 1;
                }
                for &follow_keys in &follow_keys_list[..n_follow] {
                    let (leaf2, log2) = rollout_battle(
                        &mid,
                        side,
                        follow_keys,
                        knobs.k,
                        follow_keys & Keys::B,
                        Keys::empty(),
                        knobs.k,
                        follow_horizon,
                        knobs.cap,
                        mid_log,
                    );
                    let v2 = eval_leaf(&leaf2, side, names, knobs.delay, log2, ctx.enemy_stationary_ticks, net, obs, scratch);
                    let q2 = v2 + knobs.prior * log_pi[move_a];
                    if q2 > q_scores[move_a] {
                        q_scores[move_a] = q2;
                        best_v_only = best_v_only.max(v2);
                    }
                }
            }
        }
    }

    // 7. Exact held-A command code check (e.g. VarSwrd / NeoVari) scored purely by V(leaf).
    let mut best_cmd: Option<(Vec<(Keys, u8)>, f32)> = None;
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
                if best_cmd.as_ref().is_none_or(|(_, bv)| v > *bv) {
                    best_cmd = Some((queue, v));
                }
            }
        }
    }

    // Build search policy distribution over evaluated fight actions.
    let pi_v = softmax_probs(&q_scores, ctx.search_temp);
    let mut pi_search = [0.0f32; spec::FIGHT_ACTIONS];
    pi_search.copy_from_slice(&pi_v);

    let chosen_a = choose(&q_scores, knobs.temperature, knobs.epsilon, knobs.greedy, &mut rng).unwrap_or(stand_action);
    let chosen_q = q_scores[chosen_a];

    // If an exact held-A command sequence strictly beats the best base action, execute it!
    if let Some((queue, cmd_v)) = best_cmd
        && cmd_v > chosen_q + 0.01
    {
        let (first, first_ticks) = queue[0];
        let a = act::fight_action(Keys::A | keep_b) as usize;
        return HybridFightDecision {
            action: a,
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

    let held = act::fight_buttons(chosen_a as i32);
    let after = held & Keys::B;
    HybridFightDecision {
        action: chosen_a,
        first: held,
        after,
        first_ticks: knobs.k as u8,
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
fn preview_screen_choice(b: &Battle, side: u8, choice: ScreenChoice, luck: u64) -> Battle {
    let mut c = sim::sanitize_battle(b, side, luck);
    let mut both = [PlayerTick::default(); 2];
    both[side as usize] = PlayerTick::default().with_choice(Some(choice));
    if matches!(choice, ScreenChoice::Ok) {
        both[(side ^ 1) as usize] = PlayerTick::default().with_choice(Some(ScreenChoice::Ok));
    }
    let _ = sim::step_ticks(&mut c, both);
    let max_wait = if matches!(choice, ScreenChoice::Ok) { 60 } else { 40 };
    for _ in 0..max_wait {
        if matches!(choice, ScreenChoice::Ok) {
            if sim::fight_runs(&c) {
                break;
            }
            let mut ticks = [PlayerTick::default(); 2];
            if c.round.mode == mode::CUSTOM {
                ticks[(side ^ 1) as usize] = PlayerTick::default().with_choice(Some(ScreenChoice::Ok));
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

/// Execute one direct custom-screen decision using the Hybrid Network (+ optional 1-step lookahead).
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
    if knobs.screen_lookahead == 0 || legal_count <= 1 {
        let a = choose(&logits, knobs.temperature, knobs.epsilon, knobs.greedy, &mut rng)?;
        let pi_v = softmax_probs(&logits, search_temp);
        let mut pi = [0.0f32; spec::SCREEN_ACTIONS];
        pi.copy_from_slice(&pi_v);
        return Some(HybridScreenDecision {
            action: a,
            choice: action_to_screen_choice(a, screen),
            pi_search: pi,
            v_search: out.value,
        });
    }

    // 1-step lookahead over top-M legal screen choices scored by V(after) + screen_prior * log_pi(a).
    // Custom-screen choices don't change immediate HP, so give the screen policy head enough prior
    // weight (~0.08+) that value-head noise can't force premature OK presses while genuine V(after)
    // advantages (PAs, strong forms/hands) still break close ties and improve `pi_search`.
    let screen_prior = (knobs.prior * 25.0).max(0.08);
    let log_pi = log_softmax(&logits);
    let mut order: Vec<usize> = (0..spec::SCREEN_ACTIONS).filter(|&i| logits[i].is_finite()).collect();
    order.sort_by(|&a, &b| logits[b].total_cmp(&logits[a]).then(a.cmp(&b)));
    let top_m: Vec<usize> = order.into_iter().take(knobs.screen_lookahead).collect();

    let mut q_scores = [f32::NEG_INFINITY; spec::SCREEN_ACTIONS];
    let mut best_v = f32::NEG_INFINITY;
    for &a in &top_m {
        let choice = action_to_screen_choice(a, screen);
        let after = preview_screen_choice(b, side, choice, rng.next_u64());
        let after_extra = HybridExtra {
            delay: knobs.delay,
            log: extra.log,
            refused_slots: extra.refused_slots,
            refused_forms: extra.refused_forms,
            screen_decisions: extra.screen_decisions + 1,
            only_ok: extra.only_ok,
            button_effects: if after.round.mode == mode::CUSTOM {
                probe_screen_buttons(&after, side)
            } else {
                [protocol::ButtonEffect::None; SLOTS]
            },
            enemy_stationary_ticks: extra.enemy_stationary_ticks,
        };
        observe::encode(&after, side, names, &after_extra, obs);
        let v = net.forward(obs, HybridHeads::Value, scratch).value;
        q_scores[a] = v + screen_prior * log_pi[a];
        best_v = best_v.max(v);
    }

    let pi_v = softmax_probs(&q_scores, search_temp);
    let mut pi = [0.0f32; spec::SCREEN_ACTIONS];
    pi.copy_from_slice(&pi_v);
    let a = choose(&q_scores, knobs.temperature, knobs.epsilon, knobs.greedy, &mut rng)?;
    Some(HybridScreenDecision {
        action: a,
        choice: action_to_screen_choice(a, screen),
        pi_search: pi,
        v_search: if best_v.is_finite() { best_v } else { out.value },
    })
}
