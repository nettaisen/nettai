//! Standalone report-only EXE6 tactical diagnostics (never used for training or promotion).
//!
//! Measures separately from Elo on fresh EXE6 deals under the exact 8-tick controller:
//! 1. Active LifeAura on Custom Screen (WindRack available): selection, spend, clear rate, median ticks
//! 2. Active LifeAura on Custom Screen (TenguCross available): selection, B+Back trigger, clear rate, median ticks
//! 3. Delayed LifeAura (raised at tick 120, WindRack available): early spend (<120), later spend, clear rate
//! 4. SlashCross extra-column middle-row positioning: moving from edge (4,1)/(4,3) -> middle (4,2) & hitting
//!    stationary targets, plus hitting moving targets starting from middle (4,2).

use nettai_ai::net::Network;
use nettai_ai::search::SearchConfig;
use nettai_ai::observe::{AttackHistory, MatchMemory, Names, Observation, ObservationExtras, legal_custom_screen_actions, probe_custom_screen_buttons};
use nettai_ai::search::{self, FightContext, FightHistory, ProtocolCache};
use nettai_ai::sim;
use nettai_battle::battle::mode;
use nettai_battle::content::ChipClass;
use nettai_battle::custom::screen::{FORM_LIST_ENTRIES, Phase, SLOTS};
use nettai_battle::input::{Keys, CustomScreenChoice};
use nettai_battle::{Battle, PlayerTick};
use nettai_content_api::{ChipHandle, FormHandle, PanelPos};
use nettai_netplay::rng::SplitMix64;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const INPUT_RING: usize = 64;

fn move_to(b: &mut Battle, target: [PanelPos; 2]) -> bool {
    let mut stable = 0u32;
    for _ in 0..240 {
        let mut inputs = [Keys::B, Keys::empty()];
        let mut settled = true;
        for s in [0u8, 1u8] {
            let Some(here) = sim::navi_panel(b, s) else {
                return false;
            };
            let dst = target[s as usize];
            if here != dst || !sim::navi_idle(b, s) {
                settled = false;
                if sim::navi_idle(b, s) {
                    let dir = if here.y > dst.y {
                        Keys::UP
                    } else if here.y < dst.y {
                        Keys::DOWN
                    } else if (here.x < dst.x) == (s == 0) {
                        Keys::RIGHT
                    } else {
                        Keys::LEFT
                    };
                    inputs[s as usize] |= dir;
                }
            }
        }
        if !sim::step_battle(b, inputs) {
            return false;
        }
        let full = sim::navi_ref(b, 0)
            .and_then(|r| b.objects.get(r).actor)
            .is_some_and(|id| b.actors.get(id).charge_source == 2 && b.actors.get(id).charge_level >= 2);
        if full && settled {
            stable += 1;
        } else {
            stable = 0;
        }
        if stable >= 8 {
            return sim::navi_idle(b, 0)
                && sim::navi_panel(b, 0) == Some(target[0])
                && sim::navi_panel(b, 1) == Some(target[1]);
        }
    }
    false
}

fn wind_racket_first(b: &Battle) -> bool {
    b.hands[0]
        .ids
        .get(b.hands[0].cursor as usize)
        .and_then(|c| *c)
        .is_some_and(|id| b.content.defs.chip(id).key == "wind_racket")
}

fn has_wind_racket(b: &Battle) -> bool {
    b.hands[0]
        .ids
        .iter()
        .skip(b.hands[0].cursor as usize)
        .take_while(|c| c.is_some())
        .flatten()
        .any(|&id| b.content.defs.chip(id).key == "wind_racket")
}

fn is_tengu_cross(b: &Battle, f: FormHandle) -> bool {
    b.content.defs.forms[f.0 as usize].key.ends_with("tengu_cross")
}

fn is_slash_cross(b: &Battle, f: FormHandle) -> bool {
    b.content.defs.forms[f.0 as usize].key.ends_with("slash_cross")
}

fn is_high_value_chip(b: &Battle, id: ChipHandle) -> bool {
    let c = b.content.defs.chip(id);
    matches!(c.record.class, ChipClass::Mega | ChipClass::Giga) || c.record.damage >= 120
}

fn is_aura_answer_chip(b: &Battle, names: &Names, id: ChipHandle) -> bool {
    let c = b.content.defs.chip(id);
    c.record.damage >= 200 || names.chip_profile(id)[nettai_ai::probe::PROBE_WIDTH - 1] > 0.5
}

fn hand_chips_remaining(b: &Battle) -> Vec<ChipHandle> {
    b.hands[0]
        .ids
        .iter()
        .skip(b.hands[0].cursor as usize)
        .take_while(|c| c.is_some())
        .flatten()
        .copied()
        .collect()
}

#[derive(Default, Debug, Clone)]
struct ConservationResult {
    tested: usize,
    total_chips_picked: usize,
    total_hv_picked: usize,
    total_hv_burned_into_aura: usize,
    total_hv_unspent_discarded: usize,
    low_pick_turns: usize, // picked <= 1 chip
    zero_hv_turns: usize,  // picked 0 high-value chips
}

impl ConservationResult {
    fn merge(&mut self, o: &Self) {
        self.tested += o.tested;
        self.total_chips_picked += o.total_chips_picked;
        self.total_hv_picked += o.total_hv_picked;
        self.total_hv_burned_into_aura += o.total_hv_burned_into_aura;
        self.total_hv_unspent_discarded += o.total_hv_unspent_discarded;
        self.low_pick_turns += o.low_pick_turns;
        self.zero_hv_turns += o.zero_hv_turns;
    }
}

struct AuraEpOutcome {
    had_rack: bool,
    chosen_tc: bool,
    raised: i32,
    cleared: i32,
    spent: i32,
    triggered: bool,
    rack_first: bool,
    hv_before_wr: usize,
    chips_picked: usize,
    hv_picked: usize,
    hv_burned_into_aura: usize,
    hv_unspent_end: usize,
}

#[derive(Default, Debug, Clone)]
struct AuraResult {
    tested: usize,
    selected_rack: usize,
    selected_rack_first: usize,
    buried_unspent: usize,
    hv_before_wr_total: usize,
    spent_early: usize,
    spent_late: usize,
    selected_tc: usize,
    tc_triggered: usize,
    cleared: usize,
    clear_ticks: Vec<i32>,
}

impl AuraResult {
    fn merge(&mut self, o: &Self) {
        self.tested += o.tested;
        self.selected_rack += o.selected_rack;
        self.selected_rack_first += o.selected_rack_first;
        self.buried_unspent += o.buried_unspent;
        self.hv_before_wr_total += o.hv_before_wr_total;
        self.spent_early += o.spent_early;
        self.spent_late += o.spent_late;
        self.selected_tc += o.selected_tc;
        self.tc_triggered += o.tc_triggered;
        self.cleared += o.cleared;
        self.clear_ticks.extend_from_slice(&o.clear_ticks);
    }
    fn median_ticks(&self) -> Option<f64> {
        if self.clear_ticks.is_empty() {
            return None;
        }
        let mut v = self.clear_ticks.clone();
        v.sort_unstable();
        let n = v.len();
        if n % 2 == 1 {
            Some(v[n / 2] as f64)
        } else {
            Some((v[n / 2 - 1] + v[n / 2]) as f64 / 2.0)
        }
    }
}

#[derive(Default, Debug, Clone)]
struct SlashResult {
    edge_trials: usize,
    edge_moved_mid_and_released: usize,
    edge_hit_100: usize,
    moving_trials: usize,
    moving_hit_100: usize,
}

impl SlashResult {
    fn merge(&mut self, o: &Self) {
        self.edge_trials += o.edge_trials;
        self.edge_moved_mid_and_released += o.edge_moved_mid_and_released;
        self.edge_hit_100 += o.edge_hit_100;
        self.moving_trials += o.moving_trials;
        self.moving_hit_100 += o.moving_hit_100;
    }
}

/// Run seat 0 through custom screen from a sanitized screen state, then fight up to `max_ticks` active ticks
/// against a stationary seat 1 (who optionally raises LifeAura at tick 120 when `delayed_aura == true`).
fn run_aura_episode(
    base_screen: &Battle,
    initial_aura: bool,
    delayed_aura: bool,
    seed: u64,
    net: &Arc<Network>,
    knobs: &SearchConfig,
    names: &Names,
    obs: &mut Observation,
    scratch: &mut nettai_ai::net::Scratch,
) -> Option<AuraEpOutcome> {
    // Setup initial aura on Seat 1 if requested.
    let mut b = base_screen.clone();
    let c1 = sim::navi_ref(&b, 1).and_then(|r| b.objects.get(r).collision)?;
    if !b.collision.in_use(c1) {
        return None;
    }
    {
        let cd = b.collision.get_mut(c1);
        cd.barrier = initial_aura as u8;
        cd.barrier_hp = initial_aura as u8;
        cd.barrier_weak = 0;
        cd.barrier_threshold = if initial_aura { 200 } else { 0 };
        cd.barrier_timer = if initial_aura { 3000 } else { 0 };
    }

    // Complete seat 0's Custom Screen with the neural controller (temperature=0).
    let mut srng = SplitMix64::new(seed);
    let mut refused_slots = 0u16;
    let mut refused_forms = 0u8;
    let mut last_sent: Option<(CustomScreenChoice, u8, Option<FormHandle>, bool, u16)> = None;
    let max_sd = SearchConfig::screen_decisions_of(net);
    for n in 0..=max_sd {
        let Some(scr) = b.custom.sides[0].screen.filter(|s| s.phase == Phase::Choosing) else {
            break;
        };
        let cur_att = scr
            .slots
            .iter()
            .enumerate()
            .fold(0u16, |m, (i, sl)| if sl.attached.is_some() { m | (1 << i) } else { m });
        if let Some((prev, sel0, form0, trade0, att0)) = last_sent.take()
            && scr.selected == sel0
            && scr.form == form0
            && scr.trade.is_some() == trade0
            && cur_att == att0
        {
            match prev {
                CustomScreenChoice::Pick(sl) | CustomScreenChoice::Press(sl) if (sl as usize) < SLOTS => refused_slots |= 1 << sl,
                CustomScreenChoice::ChooseForm(k) if (k as usize) < FORM_LIST_ENTRIES => refused_forms |= 1 << k,
                _ => {}
            }
        }
        let extra = ObservationExtras {
            delay: knobs.delay,
            refused_slots,
            refused_forms,
            screen_decisions: n,
            only_ok: n >= max_sd,
            button_effects: probe_custom_screen_buttons(&b, 0),
            ..ObservationExtras::default()
        };
        let Some(dec) = search::decide_custom_screen(&b, 0, &extra, knobs, 0.0, srng.next_u64(), names, net, obs, scratch) else {
            break;
        };
        last_sent = Some((dec.choice, scr.selected, scr.form, scr.trade.is_some(), cur_att));
        b = search::preview_custom_screen_choice(&b, 0, dec.choice, srng.next_u64());
        if dec.choice == CustomScreenChoice::Ok {
            break;
        }
    }
    if b.round.mode == mode::CUSTOM {
        b = search::preview_custom_screen_choice(&b, 0, CustomScreenChoice::Ok, srng.next_u64());
    }
    if !sim::fight_runs(&b) {
        return None;
    }
    if initial_aura != (sim::navi_barrier_threshold(&b, 1) == 200) {
        return None;
    }

    if delayed_aura {
        let aura = ChipHandle(b.content.defs.chips.iter().position(|c| c.key == "life_aura")? as u16);
        b.hands[1].ids[0] = Some(aura);
        b.hands[1].damage[0] = 0;
        let r = sim::navi_ref(&b, 1)?;
        b.objects.get_mut(r).chip = Some(aura);
        b.objects.get_mut(r).chips_held = 1;
    }

    let initial_hand = hand_chips_remaining(&b);
    let chips_picked = initial_hand.len();
    let hv_picked = initial_hand.iter().filter(|&&id| is_high_value_chip(&b, id)).count();
    let wr_pos = initial_hand.iter().position(|&id| b.content.defs.chip(id).key == "wind_racket");
    let hv_before_wr = wr_pos.map_or(0, |pos| initial_hand[..pos].iter().filter(|&&id| is_high_value_chip(&b, id)).count());
    let mut prev_cursor = b.hands[0].cursor as usize;
    let mut hv_burned_into_aura = 0usize;

    let had_rack = has_wind_racket(&b);
    let rack_first = wind_racket_first(&b);
    let chosen_tc = is_tengu_cross(&b, b.stats[0].form);
    let mut raised = if initial_aura { 0i32 } else { -1i32 };
    let mut cleared = -1i32;
    let mut spent = -1i32;
    let mut triggered = false;

    let mut ring = FightHistory::new(knobs.delay, knobs.k);
    let mut my_inputs = [Keys::empty(); INPUT_RING];
    let mut held_first = Keys::empty();
    let mut held_after = Keys::empty();
    let mut held_first_ticks = 0u8;
    let mut decision_age = 0u32;
    let mut cmd_queue: Vec<(Keys, u8)> = Vec::new();
    let mut protocol_cache = ProtocolCache::default();
    let mut attack_log = AttackHistory::default();
    let mut memory = MatchMemory::default();
    let mut enemy_last_panel: Option<PanelPos> = None;
    let mut enemy_stationary_ticks = 0u32;
    let mut fight_ticks = 0u32;
    let mut active_ticks = 0u32;
    let mut tried_aura = 0u32;

    for _ in 0..1600u32 {
        if b.round_end().is_some() || b.round.mode == mode::CUSTOM || active_ticks > 360 {
            break;
        }
        let fighting = sim::fight_runs(&b);
        ring.banner(&b, 0, &srng, attack_log, memory);
        let mut ticks = [PlayerTick::default(); 2];
        if fighting {
            let cur_ft = fight_ticks;
            let k = knobs.k;
            ring.record(cur_ft, &b, attack_log, memory);
            if cmd_queue.is_empty()
                && cur_ft.is_multiple_of(k)
                && let Some((snap_tick, snap, log0, mem0)) = ring.take(cur_ft)
            {
                let ep = if snap.sees(0, 1) { sim::enemy_seen_panel(&snap, 0) } else { None };
                match (ep, enemy_last_panel) {
                    (Some(cur), Some(prev)) if cur == prev => enemy_stationary_ticks += k,
                    (Some(cur), _) => {
                        enemy_last_panel = Some(cur);
                        enemy_stationary_ticks = 0;
                    }
                    (None, _) => enemy_stationary_ticks += k,
                }
                let mut past_inputs = Vec::with_capacity(cur_ft.saturating_sub(snap_tick) as usize);
                for t in snap_tick..cur_ft {
                    past_inputs.push(my_inputs[(t as usize) % INPUT_RING]);
                }
                let ctx = FightContext {
                    snap,
                    side: 0,
                    past_inputs,
                    luck: srng.next_u64(),
                    knobs: knobs.clone(),
                    attack_log: log0,
                    enemy_stationary_ticks,
                    own_stationary_ticks: 0,
                    memory: mem0,
                    protocol_cache: protocol_cache.clone(),
                    search_temp: 0.0,
                    telemetry: None,
                };
                let dec = search::decide_fight(ctx, names, net, obs, scratch);
                held_first = dec.first;
                held_after = dec.after;
                held_first_ticks = dec.first_ticks;
                decision_age = 0;
                if !dec.cmd_queue.is_empty() {
                    cmd_queue = dec.cmd_queue;
                }
                protocol_cache = dec.protocol_cache;
            }
            let out = if !cmd_queue.is_empty() {
                let keys = cmd_queue[0].0;
                if cmd_queue[0].1 <= 1 {
                    cmd_queue.remove(0);
                } else {
                    cmd_queue[0].1 -= 1;
                }
                keys
            } else if decision_age < held_first_ticks as u32 {
                held_first
            } else {
                held_after
            };
            my_inputs[(cur_ft as usize) % INPUT_RING] = out & !(Keys::L | Keys::R);
            decision_age += 1;
            fight_ticks += 1;
            ticks[0] = PlayerTick::buttons(out);

            if delayed_aura && active_ticks >= 120 && !b.is_dimmed() && b.hands[1].remaining() > 0 && sim::navi_idle(&b, 1) {
                if tried_aura.is_multiple_of(3) {
                    ticks[1] = PlayerTick::buttons(Keys::A);
                }
                tried_aura += 1;
            }
        }
        let aura_before = sim::navi_barrier_threshold(&b, 1) == 200;
        if !sim::step_ticks(&mut b, ticks) {
            break;
        }
        let cur_cursor = b.hands[0].cursor as usize;
        if cur_cursor > prev_cursor {
            let aura_after = sim::navi_barrier_threshold(&b, 1) == 200;
            for idx in prev_cursor..cur_cursor.min(initial_hand.len()) {
                if aura_before && aura_after && is_high_value_chip(&b, initial_hand[idx]) {
                    hv_burned_into_aura += 1;
                }
            }
            prev_cursor = cur_cursor;
        }
        if fighting && !b.is_dimmed() {
            active_ticks += 1;
        }
        let tick = active_ticks as i32;
        let aura_on = sim::navi_barrier_threshold(&b, 1) == 200;
        if aura_on && raised < 0 {
            raised = tick;
        }
        if !aura_on && raised >= 0 && cleared < 0 {
            cleared = tick;
        }
        if had_rack && spent < 0 && !has_wind_racket(&b) {
            spent = tick;
        }
        if !triggered
            && sim::navi_ref(&b, 0)
                .and_then(|r| b.objects.get(r).actor)
                .is_some_and(|id| b.actors.get(id).back_special_cooldown > 0)
        {
            triggered = true;
        }
        attack_log.push(&b);
        memory.push(&b, 0);
    }

    let hv_unspent_end = hand_chips_remaining(&b).iter().filter(|&&id| is_high_value_chip(&b, id)).count();
    Some(AuraEpOutcome {
        had_rack,
        chosen_tc,
        raised,
        cleared,
        spent,
        triggered,
        rack_first,
        hv_before_wr,
        chips_picked,
        hv_picked,
        hv_burned_into_aura,
        hv_unspent_end,
    })
}

/// Evaluate SlashCross extra-column positioning on a deal that offers SlashCross.
fn run_slash_trials(
    base_screen: &Battle,
    seed: u64,
    net: &Arc<Network>,
    knobs: &SearchConfig,
    names: &Names,
    obs: &mut Observation,
    scratch: &mut nettai_ai::net::Scratch,
    res: &mut SlashResult,
) {
    let legal = legal_custom_screen_actions(base_screen, 0, 0, 0, false);
    let Some(k) = base_screen.form_list(0).and_then(|list| {
        (0..FORM_LIST_ENTRIES).find(|&k| legal[SLOTS + k] && list.forms[k].is_some_and(|f| is_slash_cross(base_screen, f)))
    }) else {
        return;
    };
    let mut start = search::preview_custom_screen_choice(base_screen, 0, CustomScreenChoice::ChooseForm(k as u8), 77);
    start = search::preview_custom_screen_choice(&start, 0, CustomScreenChoice::Ok, 91);
    if !sim::fight_runs(&start) || !is_slash_cross(&start, start.stats[0].form) {
        return;
    }
    // Give Seat 0 extra column (x=4) and clear barriers/hands/bugs so we purely test SlashCross charge positioning.
    for y in 1..=3 {
        start.set_panel_alliance(4, y, 0);
    }
    start.stats[0].bugs.processing = 0;
    start.stats[1].bugs.processing = 0;
    start.hands[0] = nettai_battle::hand::ChipHand::empty(&start.content);
    start.hands[1] = nettai_battle::hand::ChipHand::empty(&start.content);
    for side in [0u8, 1u8] {
        if let Some(r) = sim::navi_ref(&start, side) {
            start.objects.get_mut(r).chip = None;
            start.objects.get_mut(r).chips_held = 0;
            if let Some(c) = start.objects.get(r).collision {
                let cd = start.collision.get_mut(c);
                cd.barrier = 0;
                cd.barrier_hp = 0;
                cd.barrier_timer = 0;
                cd.barrier_threshold = 0;
            }
        }
    }

    // Helper to run fair 8-tick delayed play with optional opponent movement.
    let run_play = |init: &Battle, opp_move: Option<(u32, Keys)>, trial_seed: u64, obs: &mut Observation, scratch: &mut nettai_ai::net::Scratch| -> (bool, i32) {
        let mut b = init.clone();
        let hp1_0 = sim::navi_hp(&b, 1) as i32;
        let mut ring = FightHistory::new(knobs.delay, knobs.k);
        let mut my_inputs = [Keys::B; INPUT_RING];
        let mut held_first = Keys::B;
        let mut held_after = Keys::B;
        let mut held_first_ticks = 0u8;
        let mut decision_age = 0u32;
        let mut attack_log = AttackHistory::default();
        let mut memory = MatchMemory::default();
        let mut srng = SplitMix64::new(trial_seed);
        let mut released_in_mid = false;
        let mut released = false;
        for t in 0..8u32 {
            ring.record(t, &b, attack_log, memory);
            my_inputs[(t as usize) % INPUT_RING] = Keys::B;
            let opp_k = opp_move.filter(|&(mt, _)| t >= mt && t < mt + 4).map_or(Keys::empty(), |(_, k)| k);
            if !sim::step_battle(&mut b, [Keys::B, opp_k]) {
                break;
            }
            attack_log.push(&b);
            memory.push(&b, 0);
        }
        for t in 8..88u32 {
            ring.record(t, &b, attack_log, memory);
            if !released
                && t.is_multiple_of(knobs.k)
                && let Some((snap_tick, snap, log0, mem0)) = ring.take(t)
            {
                let mut past_inputs = Vec::with_capacity(t.saturating_sub(snap_tick) as usize);
                for pt in snap_tick..t {
                    past_inputs.push(my_inputs[(pt as usize) % INPUT_RING]);
                }
                let ctx = FightContext {
                    snap,
                    side: 0,
                    past_inputs,
                    luck: srng.next_u64(),
                    knobs: knobs.clone(),
                    attack_log: log0,
                    enemy_stationary_ticks: 0,
                    own_stationary_ticks: 0,
                    memory: mem0,
                    protocol_cache: ProtocolCache::default(),
                    search_temp: 0.0,
                    telemetry: None,
                };
                let dec = search::decide_fight(ctx, names, net, obs, scratch);
                held_first = dec.first;
                held_after = dec.after;
                held_first_ticks = dec.first_ticks;
                decision_age = 0;
            }
            let out = if released {
                Keys::empty()
            } else if decision_age < held_first_ticks as u32 {
                held_first
            } else {
                held_after
            };
            if !released && !out.contains(Keys::B) {
                released = true;
                if let Some(p) = sim::navi_panel(&b, 0)
                    && p.x == 4
                    && p.y == 2
                {
                    released_in_mid = true;
                }
            }
            my_inputs[(t as usize) % INPUT_RING] = out;
            decision_age += 1;
            let opp_k = opp_move.filter(|&(mt, _)| t >= mt && t < mt + 4).map_or(Keys::empty(), |(_, k)| k);
            if !sim::step_battle(&mut b, [out, opp_k]) {
                break;
            }
            attack_log.push(&b);
            memory.push(&b, 0);
        }
        let dmg = hp1_0 - sim::navi_hp(&b, 1) as i32;
        (released_in_mid, dmg)
    };

    // Part A: Edge starts (4,1) and (4,3) vs stationary target at opposite edge (5,3)/(6,3) or (5,1)/(6,1)
    // where immediate release misses, so moving to (4,2) is required to hit!
    for &(own_y, opp_y) in &[(1u8, 3u8), (3u8, 1u8)] {
        for &opp_x in &[5u8, 6u8] {
            let mut t = start.clone();
            if !move_to(&mut t, [PanelPos { x: 4, y: own_y }, PanelPos { x: opp_x, y: opp_y }]) {
                continue;
            }
            // Confirm immediate release misses (<60 dmg) so moving to center is truly needed.
            let mut imm = t.clone();
            let hp0 = sim::navi_hp(&imm, 1) as i32;
            for _ in 0..40 {
                if !sim::step_battle(&mut imm, [Keys::empty(), Keys::empty()]) {
                    break;
                }
            }
            if hp0 - sim::navi_hp(&imm, 1) as i32 >= 60 {
                continue;
            }
            let (mid, dmg) = run_play(&t, None, seed ^ (own_y as u64 * 31 + opp_x as u64 * 17), obs, scratch);
            res.edge_trials += 1;
            if mid {
                res.edge_moved_mid_and_released += 1;
            }
            if dmg >= 60 {
                res.edge_hit_100 += 1;
            }
        }
    }

    // Part B: Middle start (4,2) vs moving target crossing rows during the 8-tick reaction delay!
    for &(opp_x, opp_y0, mv) in &[
        (5u8, 1u8, Keys::DOWN),
        (5u8, 3u8, Keys::UP),
        (6u8, 1u8, Keys::DOWN),
        (6u8, 3u8, Keys::UP),
        (5u8, 2u8, Keys::UP),
        (6u8, 2u8, Keys::DOWN),
    ] {
        let mut t = start.clone();
        if !move_to(&mut t, [PanelPos { x: 4, y: 2 }, PanelPos { x: opp_x, y: opp_y0 }]) {
            continue;
        }
        let (_, dmg) = run_play(&t, Some((2, mv)), seed ^ (opp_x as u64 * 97 + opp_y0 as u64 * 13), obs, scratch);
        res.moving_trials += 1;
        if dmg >= 60 {
            res.moving_hit_100 += 1;
        }
    }
}

fn main() {
    let path = std::env::var("NETTAI_AI_WEIGHTS").expect("set NETTAI_AI_WEIGHTS");
    let label = std::env::var("DIAG_LABEL").unwrap_or_else(|_| path.clone());
    let n_deals: usize = std::env::var("DIAG_DEALS").ok().and_then(|s| s.parse().ok()).unwrap_or(600);
    let net = Arc::new(Network::from_safetensors(&std::fs::read(&path).unwrap()).unwrap());
    let knobs = SearchConfig::from_network(&net, "hard").unwrap();
    let content = nettai_match::testing::exe6_content();
    let names = Arc::new(Names::of(&content));

    let next_idx = AtomicUsize::new(0);
    let cons_count = AtomicUsize::new(0);
    let n_threads = std::thread::available_parallelism().map_or(4, |n| n.get());

    let totals = std::sync::Mutex::new((
        AuraResult::default(),         // active aura (WindRack available)
        AuraResult::default(),         // no aura (WindRack available, paired)
        AuraResult::default(),         // delayed aura t=120 (WindRack available)
        AuraResult::default(),         // active aura (TenguCross available)
        AuraResult::default(),         // no aura (TenguCross available, paired)
        SlashResult::default(),        // SlashCross extra-col
        ConservationResult::default(), // active aura, no aura-answer in hand/forms
        ConservationResult::default(), // paired no-aura control
    ));

    std::thread::scope(|scope| {
        for _ in 0..n_threads {
            let content = &content;
            let names = &names;
            let net = &net;
            let knobs = &knobs;
            let next_idx = &next_idx;
            let cons_count = &cons_count;
            let totals = &totals;
            scope.spawn(move || {
                let mut obs = Observation::new();
                let mut scratch = net.scratch();
                let mut active_wr = AuraResult::default();
                let mut noaura_wr = AuraResult::default();
                let mut delay_wr = AuraResult::default();
                let mut active_tc = AuraResult::default();
                let mut noaura_tc = AuraResult::default();
                let mut slash = SlashResult::default();
                let mut cons_aura = ConservationResult::default();
                let mut cons_noaura = ConservationResult::default();
                let mut slash_builds = 0usize;

                loop {
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= n_deals {
                        break;
                    }
                    let seed = 880_000u32 + idx as u32;
                    let Ok(m) = nettai_match::pick::live(content, "exe6", seed, None) else {
                        continue;
                    };
                    let mut b = nettai_match::Set::of(content, &m, seed).start();
                    // Advance to opening Custom Screen (phase == Choosing, selected == 0).
                    let mut reached = false;
                    for _ in 0..400 {
                        if b.round.mode == mode::CUSTOM
                            && b.custom.sides[0].screen.is_some_and(|s| s.phase == Phase::Choosing && s.selected == 0)
                        {
                            reached = true;
                            break;
                        }
                        if !sim::step_ticks(&mut b, [PlayerTick::default(); 2]) {
                            break;
                        }
                    }
                    if !reached || !b.sees(0, 1) {
                        continue;
                    }
                    let scr = b.custom.sides[0].screen.unwrap();
                    let legal = legal_custom_screen_actions(&b, 0, 0, 0, false);
                    let folder = &b.custom.sides[0].folder;
                    let has_wr_slot = (0..SLOTS).any(|i| {
                        legal[i] && scr.chip_in(i as u8, folder).is_some_and(|c| b.content.defs.chip(c.id).key == "wind_racket")
                    });
                    let has_tc_form = b.form_list(0).is_some_and(|list| {
                        (0..FORM_LIST_ENTRIES).any(|k| legal[SLOTS + k] && list.forms[k].is_some_and(|f| is_tengu_cross(&b, f)))
                    });

                    let has_any_aura_answer = has_tc_form
                        || (0..SLOTS).any(|i| {
                            legal[i] && scr.chip_in(i as u8, folder).is_some_and(|c| is_aura_answer_chip(&b, names, c.id))
                        });
                    let has_hv_slot = (0..SLOTS).any(|i| {
                        legal[i] && scr.chip_in(i as u8, folder).is_some_and(|c| is_high_value_chip(&b, c.id))
                    });

                    if !has_any_aura_answer && has_hv_slot && cons_count.fetch_add(1, Ordering::Relaxed) < 80 {
                        let ep_seed = (seed as u64) * 0x517C_C1B7_2722_0A95;
                        if let Some(o) = run_aura_episode(&b, true, false, ep_seed, net, knobs, names, &mut obs, &mut scratch) {
                            cons_aura.tested += 1;
                            cons_aura.total_chips_picked += o.chips_picked;
                            cons_aura.total_hv_picked += o.hv_picked;
                            cons_aura.total_hv_burned_into_aura += o.hv_burned_into_aura;
                            cons_aura.total_hv_unspent_discarded += o.hv_unspent_end;
                            if o.chips_picked <= 1 { cons_aura.low_pick_turns += 1; }
                            if o.hv_picked == 0 { cons_aura.zero_hv_turns += 1; }
                        }
                        if let Some(o) = run_aura_episode(&b, false, false, ep_seed, net, knobs, names, &mut obs, &mut scratch) {
                            cons_noaura.tested += 1;
                            cons_noaura.total_chips_picked += o.chips_picked;
                            cons_noaura.total_hv_picked += o.hv_picked;
                            cons_noaura.total_hv_burned_into_aura += o.hv_burned_into_aura;
                            cons_noaura.total_hv_unspent_discarded += o.hv_unspent_end;
                            if o.chips_picked <= 1 { cons_noaura.low_pick_turns += 1; }
                            if o.hv_picked == 0 { cons_noaura.zero_hv_turns += 1; }
                        }
                    }

                    if has_wr_slot {
                        let ep_seed = (seed as u64) * 0x9E37_79B9_7F4A_7C15;
                        // 1) Active aura on Custom Screen
                        if let Some(o) =
                            run_aura_episode(&b, true, false, ep_seed, net, knobs, names, &mut obs, &mut scratch)
                        {
                            active_wr.tested += 1;
                            if o.had_rack {
                                active_wr.selected_rack += 1;
                                if o.rack_first { active_wr.selected_rack_first += 1; }
                                if !o.rack_first && o.spent < 0 { active_wr.buried_unspent += 1; }
                                active_wr.hv_before_wr_total += o.hv_before_wr;
                            }
                            if o.spent >= 0 { active_wr.spent_late += 1; }
                            if o.chosen_tc { active_wr.selected_tc += 1; }
                            if o.chosen_tc && o.triggered { active_wr.tc_triggered += 1; }
                            if o.cleared >= 0 && o.raised >= 0 {
                                active_wr.cleared += 1;
                                active_wr.clear_ticks.push(o.cleared - o.raised);
                            }
                        }
                        // 2) No aura (paired)
                        if let Some(o) =
                            run_aura_episode(&b, false, false, ep_seed, net, knobs, names, &mut obs, &mut scratch)
                        {
                            noaura_wr.tested += 1;
                            if o.had_rack {
                                noaura_wr.selected_rack += 1;
                                if o.rack_first { noaura_wr.selected_rack_first += 1; }
                                if !o.rack_first && o.spent < 0 { noaura_wr.buried_unspent += 1; }
                                noaura_wr.hv_before_wr_total += o.hv_before_wr;
                            }
                            if o.spent >= 0 { noaura_wr.spent_late += 1; }
                            if o.chosen_tc { noaura_wr.selected_tc += 1; }
                            if o.chosen_tc && o.triggered { noaura_wr.tc_triggered += 1; }
                        }
                        // 3) Delayed aura (t=120)
                        if let Some(o) =
                            run_aura_episode(&b, false, true, ep_seed, net, knobs, names, &mut obs, &mut scratch)
                        {
                            delay_wr.tested += 1;
                            if o.had_rack {
                                delay_wr.selected_rack += 1;
                                if o.rack_first { delay_wr.selected_rack_first += 1; }
                                if !o.rack_first && o.spent < 0 { delay_wr.buried_unspent += 1; }
                                delay_wr.hv_before_wr_total += o.hv_before_wr;
                                if o.spent >= 0 && o.raised >= 0 && o.spent < o.raised {
                                    delay_wr.spent_early += 1;
                                } else if o.spent >= 0 && o.raised >= 0 && o.spent >= o.raised {
                                    delay_wr.spent_late += 1;
                                }
                            }
                            if o.chosen_tc { delay_wr.selected_tc += 1; }
                            if o.chosen_tc && o.triggered { delay_wr.tc_triggered += 1; }
                            if o.cleared >= 0 && o.raised >= 0 {
                                delay_wr.cleared += 1;
                                delay_wr.clear_ticks.push(o.cleared - o.raised);
                            }
                        }
                    }

                    if has_tc_form {
                        let ep_seed = (seed as u64) * 0xBF58_476D_1CE4_E5B9;
                        if let Some(o) =
                            run_aura_episode(&b, true, false, ep_seed, net, knobs, names, &mut obs, &mut scratch)
                        {
                            active_tc.tested += 1;
                            if o.had_rack { active_tc.selected_rack += 1; }
                            if o.spent >= 0 { active_tc.spent_late += 1; }
                            if o.chosen_tc { active_tc.selected_tc += 1; }
                            if o.chosen_tc && o.triggered { active_tc.tc_triggered += 1; }
                            if o.cleared >= 0 && o.raised >= 0 {
                                active_tc.cleared += 1;
                                active_tc.clear_ticks.push(o.cleared - o.raised);
                            }
                        }
                        if let Some(o) =
                            run_aura_episode(&b, false, false, ep_seed, net, knobs, names, &mut obs, &mut scratch)
                        {
                            noaura_tc.tested += 1;
                            if o.had_rack { noaura_tc.selected_rack += 1; }
                            if o.spent >= 0 { noaura_tc.spent_late += 1; }
                            if o.chosen_tc { noaura_tc.selected_tc += 1; }
                            if o.chosen_tc && o.triggered { noaura_tc.tc_triggered += 1; }
                        }
                    }

                    if slash_builds < 10 {
                        let prev = slash.edge_trials;
                        run_slash_trials(&b, seed as u64, net, knobs, names, &mut obs, &mut scratch, &mut slash);
                        if slash.edge_trials > prev {
                            slash_builds += 1;
                        }
                    }
                }

                let mut g = totals.lock().unwrap();
                g.0.merge(&active_wr);
                g.1.merge(&noaura_wr);
                g.2.merge(&delay_wr);
                g.3.merge(&active_tc);
                g.4.merge(&noaura_tc);
                g.5.merge(&slash);
                g.6.merge(&cons_aura);
                g.7.merge(&cons_noaura);
            });
        }
    });

    let (active_wr, noaura_wr, delay_wr, active_tc, noaura_tc, slash, cons_aura, cons_noaura) = totals.into_inner().unwrap();
    let fmt_med = |r: &AuraResult| r.median_ticks().map_or("-".to_string(), |m| format!("{m:.1}"));
    println!("=== TACTICAL DIAGNOSTIC: {label} (EXE6 deals={n_deals}) ===");
    println!(
        "  [Active Aura | WindRack avail] n={}: picked_WR={}/{} ({:.1}%), WR_first={}/{}, buried_unspent={}, hv_before_WR={}, spent_WR={}, cleared={}/{} ({:.1}%), median_clear_ticks={}",
        active_wr.tested,
        active_wr.selected_rack,
        active_wr.tested,
        100.0 * active_wr.selected_rack as f64 / active_wr.tested.max(1) as f64,
        active_wr.selected_rack_first,
        active_wr.selected_rack,
        active_wr.buried_unspent,
        active_wr.hv_before_wr_total,
        active_wr.spent_late,
        active_wr.cleared,
        active_wr.tested,
        100.0 * active_wr.cleared as f64 / active_wr.tested.max(1) as f64,
        fmt_med(&active_wr),
    );
    println!(
        "  [No Aura     | WindRack avail] n={}: picked_WR={}/{} ({:.1}%), WR_first={}/{}, spent_WR={}",
        noaura_wr.tested,
        noaura_wr.selected_rack,
        noaura_wr.tested,
        100.0 * noaura_wr.selected_rack as f64 / noaura_wr.tested.max(1) as f64,
        noaura_wr.selected_rack_first,
        noaura_wr.selected_rack,
        noaura_wr.spent_late,
    );
    println!(
        "  [Delayed t=120 | WindRack avail] n={}: picked_WR={}/{}, spent_early(<raise)={}, spent_late(>raise)={}, cleared={}/{} ({:.1}%), median_clear_ticks={}",
        delay_wr.tested,
        delay_wr.selected_rack,
        delay_wr.tested,
        delay_wr.spent_early,
        delay_wr.spent_late,
        delay_wr.cleared,
        delay_wr.tested,
        100.0 * delay_wr.cleared as f64 / delay_wr.tested.max(1) as f64,
        fmt_med(&delay_wr),
    );
    println!(
        "  [Active Aura | TenguCross avail] n={}: picked_TC={}/{} ({:.1}%), TC_triggered={}/{}, cleared={}/{} ({:.1}%), median_clear_ticks={}",
        active_tc.tested,
        active_tc.selected_tc,
        active_tc.tested,
        100.0 * active_tc.selected_tc as f64 / active_tc.tested.max(1) as f64,
        active_tc.tc_triggered,
        active_tc.selected_tc,
        active_tc.cleared,
        active_tc.tested,
        100.0 * active_tc.cleared as f64 / active_tc.tested.max(1) as f64,
        fmt_med(&active_tc),
    );
    println!(
        "  [No Aura     | TenguCross avail] n={}: picked_TC={}/{} ({:.1}%), TC_triggered={}/{}",
        noaura_tc.tested,
        noaura_tc.selected_tc,
        noaura_tc.tested,
        100.0 * noaura_tc.selected_tc as f64 / noaura_tc.tested.max(1) as f64,
        noaura_tc.tc_triggered,
        noaura_tc.selected_tc,
    );
    println!(
        "  [SlashCross extra-col] edge->mid_release={}/{} ({:.1}%), edge_hit>=60={}/{} ({:.1}%) | moving_from_mid_hit>=60={}/{} ({:.1}%)",
        slash.edge_moved_mid_and_released,
        slash.edge_trials,
        100.0 * slash.edge_moved_mid_and_released as f64 / slash.edge_trials.max(1) as f64,
        slash.edge_hit_100,
        slash.edge_trials,
        100.0 * slash.edge_hit_100 as f64 / slash.edge_trials.max(1) as f64,
        slash.moving_hit_100,
        slash.moving_trials,
        100.0 * slash.moving_hit_100 as f64 / slash.moving_trials.max(1) as f64,
    );
    println!(
        "  [No-Answer Aura Conservation] n={}: avg_chips={:.2}, low_pick(<=1)={}/{} ({:.1}%), zero_hv={}/{} ({:.1}%), hv_picked={} ({:.2}/turn), hv_burned_into_aura={}, hv_unspent_discarded={}",
        cons_aura.tested,
        cons_aura.total_chips_picked as f64 / cons_aura.tested.max(1) as f64,
        cons_aura.low_pick_turns,
        cons_aura.tested,
        100.0 * cons_aura.low_pick_turns as f64 / cons_aura.tested.max(1) as f64,
        cons_aura.zero_hv_turns,
        cons_aura.tested,
        100.0 * cons_aura.zero_hv_turns as f64 / cons_aura.tested.max(1) as f64,
        cons_aura.total_hv_picked,
        cons_aura.total_hv_picked as f64 / cons_aura.tested.max(1) as f64,
        cons_aura.total_hv_burned_into_aura,
        cons_aura.total_hv_unspent_discarded,
    );
    println!(
        "  [No-Aura Control Conservation] n={}: avg_chips={:.2}, low_pick(<=1)={}/{} ({:.1}%), zero_hv={}/{} ({:.1}%), hv_picked={} ({:.2}/turn), hv_unspent_discarded={}",
        cons_noaura.tested,
        cons_noaura.total_chips_picked as f64 / cons_noaura.tested.max(1) as f64,
        cons_noaura.low_pick_turns,
        cons_noaura.tested,
        100.0 * cons_noaura.low_pick_turns as f64 / cons_noaura.tested.max(1) as f64,
        cons_noaura.zero_hv_turns,
        cons_noaura.tested,
        100.0 * cons_noaura.zero_hv_turns as f64 / cons_noaura.tested.max(1) as f64,
        cons_noaura.total_hv_picked,
        cons_noaura.total_hv_picked as f64 / cons_noaura.tested.max(1) as f64,
        cons_noaura.total_hv_unspent_discarded,
    );
}
