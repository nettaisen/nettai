//! Fresh-deal neural self-play loss attribution audit.
//! Measures on fresh unseen seeds why the losing neural seat loses:
//! 1) Action distribution (standing vs moving vs chip vs B-release vs B+Back)
//! 2) Chip & B-charge hit rates, whiffs, wasted chips on invuln/aura, unused chips
//! 3) Damage-taken attribution: idle vs recovery vs dimming, forecast error vs actual 52-tick HP delta,
//!    and counterfactual 1-step dodge/shield/wait checks against actual opponent inputs!
//! 4) Custom screen winner vs loser hand size & form usage.

use nettai_ai::act;
use nettai_ai::net::Network;
use nettai_ai::search::SearchConfig;
use nettai_ai::observe::{AttackHistory, MatchMemory, Names, Observation, ObservationExtras, probe_custom_screen_buttons};
use nettai_ai::protocol::ButtonEffect;
use nettai_ai::search::{self, FightContext, FightHistory, ProtocolCache};
use nettai_ai::sim;
use nettai_battle::battle::{fight, mode};
use nettai_battle::collision::StatusFlags;
use nettai_battle::custom::screen::{FORM_LIST_ENTRIES, Phase, SLOTS};
use nettai_battle::input::{Keys, CustomScreenChoice};
use nettai_battle::{Battle, PlayerTick};
use nettai_content_api::PanelPos;
use nettai_netplay::rng::SplitMix64;
use std::sync::Arc;

const INPUT_RING: usize = 64;

struct NeuralSeat {
    net: Arc<Network>,
    knobs: SearchConfig,
    rng: SplitMix64,
    ring: FightHistory,
    my_inputs: [Keys; INPUT_RING],
    held_first: Keys,
    held_after: Keys,
    held_first_ticks: u8,
    decision_age: u32,
    cmd_queue: Vec<(Keys, u8)>,
    cmd_dimmed_only: bool,
    enemy_last_panel: Option<PanelPos>,
    enemy_stationary_ticks: u32,
    own_last_panel: Option<PanelPos>,
    own_stationary_ticks: u32,
    protocol_cache: ProtocolCache,
    in_screen: bool,
    screen_decisions: u16,
    refused_slots: u16,
    refused_forms: u8,
    button_effects: [ButtonEffect; SLOTS],
    buttons_probed: bool,
    last_screen_sent: Option<(CustomScreenChoice, u8, Option<nettai_content_api::FormHandle>, bool, u16)>,
    fight_ticks: u32,
}

impl NeuralSeat {
    fn new(net: Arc<Network>, seed: u64) -> Self {
        let knobs = SearchConfig::from_network(&net, "hard").unwrap();
        Self {
            ring: FightHistory::new(knobs.delay, knobs.k),
            net,
            knobs,
            rng: SplitMix64::new(seed ^ 0x4B7B_21DA),
            my_inputs: [Keys::empty(); INPUT_RING],
            held_first: Keys::empty(),
            held_after: Keys::empty(),
            held_first_ticks: 0,
            decision_age: 0,
            cmd_queue: Vec::new(),
            cmd_dimmed_only: false,
            enemy_last_panel: None,
            enemy_stationary_ticks: 0,
            own_last_panel: None,
            own_stationary_ticks: 0,
            protocol_cache: ProtocolCache::default(),
            in_screen: false,
            screen_decisions: 0,
            refused_slots: 0,
            refused_forms: 0,
            button_effects: [ButtonEffect::None; SLOTS],
            buttons_probed: false,
            last_screen_sent: None,
            fight_ticks: 0,
        }
    }

    fn reset_fight(&mut self) {
        self.ring.clear();
        self.my_inputs = [Keys::empty(); INPUT_RING];
        self.fight_ticks = 0;
        self.held_first = Keys::empty();
        self.held_after = Keys::empty();
        self.held_first_ticks = 0;
        self.decision_age = 0;
        self.cmd_queue.clear();
        self.cmd_dimmed_only = false;
        self.enemy_last_panel = None;
        self.enemy_stationary_ticks = 0;
        self.own_last_panel = None;
        self.own_stationary_ticks = 0;
    }
}

#[derive(Default, Clone)]
struct SideStats {
    decisions: u64,
    act_stand: u64,
    act_move: u64,
    act_chip: u64,
    act_rel_b: u64,
    act_back_b: u64,
    act_cmd: u64,
    // Chips
    turns: u64,
    chips_picked: u64,
    chips_unused_at_turn_end: u64,
    chips_fired: u64,
    chips_hit_hp_or_barrier: u64,
    chips_fired_at_invuln: u64,
    chips_fired_at_aura: u64,
    b_full_released: u64,
    b_full_hit: u64,
    // Damage taken events (>= 30 HP or barrier break)
    dmg_events: u64,
    total_dmg_taken: u64,
    dmg_while_idle: u64,
    dmg_while_busy: u64,
    dmg_while_dimmed: u64,
    dmg_while_standing_8t_ago: u64,
    // Forecast vs actual (over 52 active ticks from each decision)
    forecast_count: u64,
    forecast_abs_err_sum: f64,
    forecast_optimism_sum: f64, // predicted - actual
    forecast_big_surprise: u64, // predicted >= -0.02 but actual <= -0.15 (took >=60 HP unpredicted!)
    // Counterfactual check at big damage events: could a simple 1-step dodge or B+Back at t-8 or t-4 avoid it?
    cf_checked: u64,
    cf_avoidable_by_move: u64,
    cf_avoidable_by_back_b: u64,
    cf_avoidable_already_in_rollout_blind: u64, // rollout predicted safe (forecast error: opp attack wasn't in delayed snap!)
    cf_avoidable_seen_in_delayed_snap: u64,     // enemy attack WAS already visible at t-8!
    // Screens & form conservation
    games: u64,
    transformed_turns: u64,
    form_switches: u64,
    distinct_forms_used: u64,
    forms_broken_in_fight: u64,
}

#[allow(dead_code)]
#[derive(Clone)]
struct DecisionRecord {
    tick_idx: usize,
    side: u8,
    battle_snap: Battle,
    own_hp0: f32,
    opp_hp0: f32,
    pred_hp_diff_delta: f32, // (v_search / hp_scale) - (own_hp0 - opp_hp0)
    chosen_action: usize,
    was_standing: bool,
    was_idle: bool,
    had_opp_attack_visible: bool,
}

fn eff_hp_frac(b: &Battle, side: u8) -> f32 {
    b.player(side).filter(|&r| b.objects.is_allocated(r)).map_or(0.0, |r| {
        let o = b.objects.get(r);
        let eff = o.hp as f32 + 0.50 * sim::navi_barrier_hp(b, side) as f32;
        if o.max_hp > 0 { eff / o.max_hp as f32 } else { 0.0 }
    })
}

fn has_visible_opp_attack(b: &Battle, side: u8) -> bool {
    let other = side ^ 1;
    for slot in 0..nettai_battle::object::SLOTS as u8 {
        let r = nettai_content_api::ObjectRef { pool: nettai_content_api::Pool::Attack, slot };
        if b.objects.is_allocated(r) && b.objects.get(r).alliance == other && b.visible_to(r, side) {
            return true;
        }
    }
    false
}

fn merge_stats(dst: &mut SideStats, s: &SideStats) {
    dst.decisions += s.decisions;
    dst.act_stand += s.act_stand;
    dst.act_move += s.act_move;
    dst.act_chip += s.act_chip;
    dst.act_rel_b += s.act_rel_b;
    dst.act_back_b += s.act_back_b;
    dst.act_cmd += s.act_cmd;
    dst.turns += s.turns;
    dst.chips_picked += s.chips_picked;
    dst.chips_unused_at_turn_end += s.chips_unused_at_turn_end;
    dst.chips_fired += s.chips_fired;
    dst.chips_hit_hp_or_barrier += s.chips_hit_hp_or_barrier;
    dst.chips_fired_at_invuln += s.chips_fired_at_invuln;
    dst.chips_fired_at_aura += s.chips_fired_at_aura;
    dst.b_full_released += s.b_full_released;
    dst.b_full_hit += s.b_full_hit;
    dst.dmg_events += s.dmg_events;
    dst.total_dmg_taken += s.total_dmg_taken;
    dst.dmg_while_idle += s.dmg_while_idle;
    dst.dmg_while_busy += s.dmg_while_busy;
    dst.dmg_while_dimmed += s.dmg_while_dimmed;
    dst.dmg_while_standing_8t_ago += s.dmg_while_standing_8t_ago;
    dst.forecast_count += s.forecast_count;
    dst.forecast_abs_err_sum += s.forecast_abs_err_sum;
    dst.forecast_optimism_sum += s.forecast_optimism_sum;
    dst.forecast_big_surprise += s.forecast_big_surprise;
    dst.cf_checked += s.cf_checked;
    dst.cf_avoidable_by_move += s.cf_avoidable_by_move;
    dst.cf_avoidable_by_back_b += s.cf_avoidable_by_back_b;
    dst.cf_avoidable_already_in_rollout_blind += s.cf_avoidable_already_in_rollout_blind;
    dst.cf_avoidable_seen_in_delayed_snap += s.cf_avoidable_seen_in_delayed_snap;
    dst.games += s.games;
    dst.transformed_turns += s.transformed_turns;
    dst.form_switches += s.form_switches;
    dst.distinct_forms_used += s.distinct_forms_used;
    dst.forms_broken_in_fight += s.forms_broken_in_fight;
}

fn print_stats(label: &str, s: &SideStats) {
    let d = s.decisions.max(1) as f64;
    let cf = s.chips_fired.max(1) as f64;
    let bf = s.b_full_released.max(1) as f64;
    let t = s.turns.max(1) as f64;
    let de = s.dmg_events.max(1) as f64;
    let fc = s.forecast_count.max(1) as f64;
    let cc = s.cf_checked.max(1) as f64;
    println!("=== {label} ===");
    println!(
        "  Decisions={}: STAND={:.1}% MOVE={:.1}% CHIP={:.1}% REL_B={:.1}% BACK_B={:.1}% CMD={:.1}%",
        s.decisions,
        100.0 * s.act_stand as f64 / d,
        100.0 * s.act_move as f64 / d,
        100.0 * s.act_chip as f64 / d,
        100.0 * s.act_rel_b as f64 / d,
        100.0 * s.act_back_b as f64 / d,
        100.0 * s.act_cmd as f64 / d,
    );
    let gm = s.games.max(1) as f64;
    println!(
        "  Turns={}: chips_picked/turn={:.2} unused/turn={:.2} transformed={:.1}% | forms/game={:.2} switches/game={:.2} broken_in_fight={}",
        s.turns,
        s.chips_picked as f64 / t,
        s.chips_unused_at_turn_end as f64 / t,
        100.0 * s.transformed_turns as f64 / t,
        s.distinct_forms_used as f64 / gm,
        s.form_switches as f64 / gm,
        s.forms_broken_in_fight,
    );
    println!(
        "  Chips fired={}: HIT={:.1}% (at_invuln={:.1}%, at_aura={:.1}%) | Full-B released={}: HIT={:.1}%",
        s.chips_fired,
        100.0 * s.chips_hit_hp_or_barrier as f64 / cf,
        100.0 * s.chips_fired_at_invuln as f64 / cf,
        100.0 * s.chips_fired_at_aura as f64 / cf,
        s.b_full_released,
        100.0 * s.b_full_hit as f64 / bf,
    );
    println!(
        "  Big dmg events(>=30)={} (total={} HP): idle={:.1}% busy={:.1}% dimmed={:.1}% standing_8t_ago={:.1}%",
        s.dmg_events,
        s.total_dmg_taken,
        100.0 * s.dmg_while_idle as f64 / de,
        100.0 * s.dmg_while_busy as f64 / de,
        100.0 * s.dmg_while_dimmed as f64 / de,
        100.0 * s.dmg_while_standing_8t_ago as f64 / de,
    );
    println!(
        "  Rollout 52t forecast (n={}): MAE={:.4} HP-frac, bias(pred-act)={:+.4}, big_surprise(took>=60HP unpredicted)={:.2}%",
        s.forecast_count,
        s.forecast_abs_err_sum / fc,
        s.forecast_optimism_sum / fc,
        100.0 * s.forecast_big_surprise as f64 / fc,
    );
    println!(
        "  Counterfactual dodge on big hits (checked={}): avoidable_by_1step_move={:.1}%, by_back_b={:.1}% (of avoidable: opp_atk_already_visible_at_t-8={:.1}%, blind_to_unfired_opp={:.1}%)",
        s.cf_checked,
        100.0 * s.cf_avoidable_by_move as f64 / cc,
        100.0 * s.cf_avoidable_by_back_b as f64 / cc,
        100.0 * s.cf_avoidable_seen_in_delayed_snap as f64 / (s.cf_avoidable_seen_in_delayed_snap + s.cf_avoidable_already_in_rollout_blind).max(1) as f64,
        100.0 * s.cf_avoidable_already_in_rollout_blind as f64 / (s.cf_avoidable_seen_in_delayed_snap + s.cf_avoidable_already_in_rollout_blind).max(1) as f64,
    );
}

fn main() {
    let path_a = std::env::var("NETTAI_AI_WEIGHTS").expect("set NETTAI_AI_WEIGHTS");
    let path_b = std::env::var("NETTAI_AI_WEIGHTS_B").unwrap_or_else(|_| path_a.clone());
    let net_a = Arc::new(Network::from_safetensors(&std::fs::read(&path_a).unwrap()).unwrap());
    let net_b = Arc::new(Network::from_safetensors(&std::fs::read(&path_b).unwrap()).unwrap());
    let hp_scale = net_a
        .meta("pure_hp_value_scale")
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(2.5);

    let mut win_all = SideStats::default();
    let mut lose_all = SideStats::default();
    let mut per_game_win = [SideStats::default(), SideStats::default(), SideStats::default()];
    let mut per_game_lose = [SideStats::default(), SideStats::default(), SideStats::default()];
    let mut games_done = 0u32;
    let mut a_wins = 0u32;
    let mut b_wins = 0u32;

    let games = [
        ("exe6", nettai_match::testing::exe6_content()),
        ("exe5", nettai_match::testing::exe5_content()),
        ("exe4", nettai_match::testing::exe4_content()),
    ];
    let names_arr: Vec<Arc<Names>> = games.iter().map(|(_, c)| Arc::new(Names::of(c))).collect();
    let jobs: Vec<(usize, u32)> = (0..3)
        .flat_map(|gi| [91001u32, 91002, 91003, 91004, 91005, 91006, 91007, 91008].into_iter().map(move |s| (gi, s)))
        .collect();
    let next_job = std::sync::atomic::AtomicUsize::new(0);
    let results = std::sync::Mutex::new(Vec::<(usize, u32, Option<usize>, [SideStats; 2])>::new());
    let n_threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(jobs.len());

    std::thread::scope(|scope| {
        for _ in 0..n_threads {
            let games = &games;
            let names_arr = &names_arr;
            let jobs = &jobs;
            let next_job = &next_job;
            let results = &results;
            let net_a = &net_a;
            let net_b = &net_b;
            scope.spawn(move || {
                let mut obs = Observation::new();
                let mut sc = [net_a.scratch(), net_b.scratch()];
                loop {
                    let ji = next_job.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if ji >= jobs.len() { break; }
                    let (gi, seed) = jobs[ji];
                    let (game, content) = &games[gi];
                    let names = &names_arr[gi];
                    let m = nettai_match::pick::live(content, game, seed, None).unwrap();
                    let mut b = nettai_match::Set::of(content, &m, seed).start();
                    let mut seats = [
                        NeuralSeat::new(net_a.clone(), seed as u64 * 17 + 1),
                        NeuralSeat::new(net_b.clone(), seed as u64 * 17 + 2),
                    ];
                    let mut stats = [SideStats::default(), SideStats::default()];
                    stats[0].games = 1;
                    stats[1].games = 1;
                    let mut prev_turn_form = [b.stats[0].form, b.stats[1].form];
                    let mut fight_cur_form = [b.stats[0].form, b.stats[1].form];
                    let mut seen_forms: [Vec<nettai_content_api::FormHandle>; 2] = [Vec::new(), Vec::new()];
                    let mut attack_log = AttackHistory::default();
                    let mut memories = [MatchMemory::default(), MatchMemory::default()];
                    let mut opener_rng = SplitMix64::new(seed as u64 ^ 0x55AA_1234);
                    let mut opener_at: Option<u32> = None;
                    let mut opener_side = 0usize;
                    let mut total_ticks = 0u32;
                    let mut was_fighting = false;

                    let mut tick_inputs: Vec<[PlayerTick; 2]> = Vec::with_capacity(8000);
                    let mut tick_hp: Vec<[u16; 2]> = Vec::with_capacity(8000);
                    let mut tick_bar: Vec<[u16; 2]> = Vec::with_capacity(8000);
                    let mut tick_eff: Vec<[f32; 2]> = Vec::with_capacity(8000);
                    let mut tick_active_idx: Vec<u32> = Vec::with_capacity(8000);
                    let mut active_ticks = 0u32;
                    let mut records: [Vec<DecisionRecord>; 2] = [Vec::new(), Vec::new()];
                    let mut pending_chips: [Vec<(u32, u16, u16)>; 2] = [Vec::new(), Vec::new()];
                    let mut pending_b: [Vec<(u32, u16, u16)>; 2] = [Vec::new(), Vec::new()];
                    let mut prev_hp = [sim::navi_hp(&b, 0), sim::navi_hp(&b, 1)];
                    let mut prev_hands = [0u8; 2];

                    for _ in 0..36000u32 {
                        if b.round_end().is_some() { break; }
                        let in_custom = b.round.mode == mode::CUSTOM;
                        let fighting = sim::fight_runs(&b);

                        if fighting && !was_fighting {
                            for s in 0..2 {
                                stats[s].turns += 1;
                                let rem = b.hands[s].remaining() as u8;
                                stats[s].chips_picked += rem as u64;
                                prev_hands[s] = rem;
                                let fh = b.stats[s].form;
                                if !b.form(s).base {
                                    stats[s].transformed_turns += 1;
                                    if fh != prev_turn_form[s] {
                                        stats[s].form_switches += 1;
                                    }
                                    if !seen_forms[s].contains(&fh) {
                                        seen_forms[s].push(fh);
                                        stats[s].distinct_forms_used += 1;
                                    }
                                }
                                prev_turn_form[s] = fh;
                                fight_cur_form[s] = fh;
                            }
                        }
                        if fighting {
                            for s in 0..2 {
                                let fh = b.stats[s].form;
                                if fh != fight_cur_form[s] {
                                    if !b.content.form(fight_cur_form[s]).base && b.form(s).base {
                                        stats[s].forms_broken_in_fight += 1;
                                    }
                                    fight_cur_form[s] = fh;
                                }
                            }
                        }
                        if in_custom && was_fighting {
                            for s in 0..2 {
                                stats[s].chips_unused_at_turn_end += prev_hands[s] as u64;
                                prev_turn_form[s] = b.stats[s].form;
                            }
                        }
                        was_fighting = fighting;

                        let mut opener_l = [false; 2];
                        if sim::may_open(&b) {
                            let at = *opener_at.get_or_insert_with(|| {
                                opener_side = (opener_rng.next_u64() & 1) as usize;
                                total_ticks + search::opener_wait(opener_rng.next_u64())
                            });
                            if sim::presses_l(total_ticks, at) { opener_l[opener_side] = true; }
                        } else {
                            opener_at = None;
                        }

                        let mut ticks = [PlayerTick::default(); 2];
                        for s in 0..2usize {
                            let su = s as u8;
                            seats[s].ring.banner(&b, su, &seats[s].rng, attack_log, memories[s]);
                            if in_custom {
                                if !seats[s].in_screen {
                                    seats[s].reset_fight();
                                    memories[s].clear_turn_temporal();
                                    seats[s].in_screen = true;
                                    seats[s].screen_decisions = 0;
                                    seats[s].refused_slots = 0;
                                    seats[s].refused_forms = 0;
                                    seats[s].button_effects = [ButtonEffect::None; SLOTS];
                                    seats[s].buttons_probed = false;
                                    seats[s].last_screen_sent = None;
                                }
                                if let Some(scr) = b.custom.sides[s].screen.filter(|x| x.phase == Phase::Choosing) {
                                    let cur_att = scr.slots.iter().enumerate().fold(0u16, |m, (i, sl)| if sl.attached.is_some() { m | (1 << i) } else { m });
                                    if let Some((prev, sel0, form0, trade0, att0)) = seats[s].last_screen_sent.take()
                                        && scr.selected == sel0 && scr.form == form0 && scr.trade.is_some() == trade0 && cur_att == att0
                                    {
                                        match prev {
                                            CustomScreenChoice::Pick(sl) | CustomScreenChoice::Press(sl) if (sl as usize) < SLOTS => seats[s].refused_slots |= 1 << sl,
                                            CustomScreenChoice::ChooseForm(k) if (k as usize) < FORM_LIST_ENTRIES => seats[s].refused_forms |= 1 << k,
                                            _ => {}
                                        }
                                    } else {
                                        seats[s].buttons_probed = false;
                                    }
                                    if !seats[s].buttons_probed {
                                        seats[s].button_effects = probe_custom_screen_buttons(&b, su);
                                        seats[s].buttons_probed = true;
                                    }
                                    let only_ok = seats[s].screen_decisions >= SearchConfig::screen_decisions_of(&seats[s].net);
                                    let extra = ObservationExtras {
                                        delay: seats[s].knobs.delay,
                                        log: attack_log,
                                        refused_slots: seats[s].refused_slots,
                                        refused_forms: seats[s].refused_forms,
                                        screen_decisions: seats[s].screen_decisions,
                                        only_ok,
                                        button_effects: seats[s].button_effects,
                                        enemy_stationary_ticks: seats[s].enemy_stationary_ticks,
                                        own_stationary_ticks: seats[s].own_stationary_ticks,
                                        memory: memories[s],
                                        parallel_custom_screen_sim: false,
                                        switched_this_screen: false,
                                    };
                                    let luck = seats[s].rng.next_u64();
                                    let temp = seats[s].knobs.temperature;
                                    if let Some(dec) = search::decide_custom_screen(&b, su, &extra, &seats[s].knobs, temp, luck, names, &seats[s].net, &mut obs, &mut sc[s]) {
                                        seats[s].screen_decisions += 1;
                                        seats[s].last_screen_sent = Some((dec.choice, scr.selected, scr.form, scr.trade.is_some(), cur_att));
                                        ticks[s] = PlayerTick::default().with_choice(Some(dec.choice));
                                    }
                                }
                            } else {
                                seats[s].in_screen = false;
                                if fighting {
                                    let cur_ft = seats[s].fight_ticks;
                                    let k = seats[s].knobs.k;
                                    seats[s].ring.record(cur_ft, &b, attack_log, memories[s]);
                                    if seats[s].cmd_queue.is_empty() && cur_ft.is_multiple_of(k)
                                        && let Some((snap_tick, snap, log0, mem0)) = seats[s].ring.take(cur_ft)
                                    {
                                        let ep = if snap.sees(su, su ^ 1) { sim::enemy_seen_panel(&snap, su) } else { None };
                                        match (ep, seats[s].enemy_last_panel) {
                                            (Some(cur), Some(prev)) if cur == prev => seats[s].enemy_stationary_ticks += k,
                                            (Some(cur), _) => { seats[s].enemy_last_panel = Some(cur); seats[s].enemy_stationary_ticks = 0; }
                                            (None, _) => seats[s].enemy_stationary_ticks += k,
                                        }
                                        let mut past_inputs = Vec::with_capacity(cur_ft.saturating_sub(snap_tick) as usize);
                                        for t in snap_tick..cur_ft {
                                            past_inputs.push(seats[s].my_inputs[(t as usize) % INPUT_RING]);
                                        }
                                        let had_vis_atk = has_visible_opp_attack(&snap, su);
                                        let b_was_full = sim::navi_ref(&b, su)
                                            .and_then(|r| b.objects.get(r).actor)
                                            .is_some_and(|aid| {
                                                let a = b.actors.get(aid);
                                                a.charge_source == 2 && a.charge_level >= 2
                                            });
                                        let keep_b = past_inputs.last().copied().unwrap_or(Keys::empty()).contains(Keys::B);
                                        let luck = seats[s].rng.next_u64();
                                        let temp = seats[s].knobs.temperature;
                                        let ctx = FightContext {
                                            snap,
                                            side: su,
                                            past_inputs,
                                            luck,
                                            knobs: seats[s].knobs.clone(),
                                            attack_log: log0,
                                            enemy_stationary_ticks: seats[s].enemy_stationary_ticks,
                                            own_stationary_ticks: seats[s].own_stationary_ticks,
                                            memory: mem0,
                                            protocol_cache: seats[s].protocol_cache.clone(),
                                            search_temp: temp,
                                            telemetry: None,
                                        };
                                        let dec = search::decide_fight(ctx, names, &seats[s].net, &mut obs, &mut sc[s]);
                                        if !b.is_dimmed() {
                                            stats[s].decisions += 1;
                                            let keys = act::fight_buttons(dec.action as i32);
                                            let is_dir = keys.intersects(Keys::UP | Keys::DOWN | Keys::LEFT | Keys::RIGHT);
                                            if !dec.cmd_queue.is_empty() {
                                                stats[s].act_cmd += 1;
                                            } else if keys == (Keys::LEFT | Keys::B) {
                                                stats[s].act_back_b += 1;
                                            } else if keys.contains(Keys::A) {
                                                stats[s].act_chip += 1;
                                            } else if keep_b && b_was_full && !keys.contains(Keys::B) {
                                                stats[s].act_rel_b += 1;
                                                let o = s ^ 1;
                                                pending_b[s].push((active_ticks, sim::navi_hp(&b, o as u8), sim::navi_barrier_hp(&b, o as u8)));
                                                stats[s].b_full_released += 1;
                                            } else if is_dir {
                                                stats[s].act_move += 1;
                                            } else {
                                                stats[s].act_stand += 1;
                                            }
                                            let oh = eff_hp_frac(&b, su);
                                            let eh = eff_hp_frac(&b, su ^ 1);
                                            records[s].push(DecisionRecord {
                                                tick_idx: tick_inputs.len(),
                                                side: su,
                                                battle_snap: b.clone(),
                                                own_hp0: oh,
                                                opp_hp0: eh,
                                                pred_hp_diff_delta: (dec.v_search / hp_scale) - (oh - eh),
                                                chosen_action: dec.action,
                                                was_standing: !is_dir && !keys.contains(Keys::A),
                                                was_idle: sim::navi_idle(&b, su),
                                                had_opp_attack_visible: had_vis_atk,
                                            });
                                        }
                                        seats[s].held_first = dec.first;
                                        seats[s].held_after = dec.after;
                                        seats[s].held_first_ticks = dec.first_ticks;
                                        seats[s].decision_age = 0;
                                        if !dec.cmd_queue.is_empty() {
                                            seats[s].cmd_queue = dec.cmd_queue;
                                            seats[s].cmd_dimmed_only = dec.cmd_dimmed_only;
                                        }
                                        seats[s].protocol_cache = dec.protocol_cache;
                                    }
                                    let mut out = if !seats[s].cmd_queue.is_empty() {
                                        let keys = seats[s].cmd_queue[0].0;
                                        if seats[s].cmd_queue[0].1 <= 1 { seats[s].cmd_queue.remove(0); } else { seats[s].cmd_queue[0].1 -= 1; }
                                        keys
                                    } else if seats[s].decision_age < seats[s].held_first_ticks as u32 {
                                        seats[s].held_first
                                    } else {
                                        seats[s].held_after
                                    };
                                    seats[s].my_inputs[(cur_ft as usize) % INPUT_RING] = out & !(Keys::L | Keys::R);
                                    seats[s].decision_age += 1;
                                    seats[s].fight_ticks += 1;
                                    if opener_l[s] { out.insert(Keys::L); }
                                    ticks[s] = PlayerTick::buttons(out);
                                }
                            }
                        }

                        tick_inputs.push(ticks);
                        tick_hp.push([sim::navi_hp(&b, 0), sim::navi_hp(&b, 1)]);
                        tick_bar.push([sim::navi_barrier_hp(&b, 0), sim::navi_barrier_hp(&b, 1)]);
                        tick_eff.push([eff_hp_frac(&b, 0), eff_hp_frac(&b, 1)]);
                        tick_active_idx.push(active_ticks);

                        if !sim::step_ticks(&mut b, ticks) { break; }
                        if b.round.mode != mode::CUSTOM {
                            attack_log.push(&b);
                            memories[0].push(&b, 0);
                            memories[1].push(&b, 1);
                        }
                        if sim::fight_runs(&b) && !b.is_dimmed() { active_ticks += 1; }
                        if sim::fight_runs(&b) {
                            for s in 0..2 {
                                let rem = b.hands[s].remaining() as u8;
                                if rem < prev_hands[s] {
                                    let o = s ^ 1;
                                    stats[s].chips_fired += 1;
                                    let ost = sim::navi_status(&b, o as u8);
                                    if ost.intersects(StatusFlags::FLASHING | StatusFlags::INVULNERABLE | StatusFlags::INVISIBLE) {
                                        stats[s].chips_fired_at_invuln += 1;
                                    }
                                    if sim::navi_barrier_threshold(&b, o as u8) > 0 {
                                        stats[s].chips_fired_at_aura += 1;
                                    }
                                    pending_chips[s].push((active_ticks, sim::navi_hp(&b, o as u8), sim::navi_barrier_hp(&b, o as u8)));
                                }
                                prev_hands[s] = rem;
                            }
                            for s in 0..2 {
                                let hp = sim::navi_hp(&b, s as u8);
                                if hp + 30 <= prev_hp[s] {
                                    let dmg = (prev_hp[s] - hp) as u64;
                                    stats[s].dmg_events += 1;
                                    stats[s].total_dmg_taken += dmg;
                                    if b.is_dimmed() { stats[s].dmg_while_dimmed += 1; }
                                    else if sim::navi_idle(&b, s as u8) { stats[s].dmg_while_idle += 1; }
                                    else { stats[s].dmg_while_busy += 1; }
                                    let cur_idx = tick_inputs.len() - 1;
                                    if let Some(rec) = records[s].iter().rev().find(|r| cur_idx >= r.tick_idx + 6 && cur_idx <= r.tick_idx + 24) {
                                        if rec.was_standing { stats[s].dmg_while_standing_8t_ago += 1; }
                                        if rec.was_idle && !b.is_dimmed() {
                                            stats[s].cf_checked += 1;
                                            let span = (cur_idx + 8).min(tick_inputs.len()) - rec.tick_idx;
                                            let mut move_ok = false;
                                            let mut back_b_ok = false;
                                            for (is_bb, k_try) in [
                                                (false, Keys::UP), (false, Keys::DOWN), (false, Keys::LEFT), (false, Keys::RIGHT),
                                                (true, Keys::LEFT | Keys::B),
                                            ] {
                                                let mut cb = rec.battle_snap.clone();
                                                for dt in 0..span {
                                                    let mut pt = tick_inputs[rec.tick_idx + dt];
                                                    if dt < 4 { pt[s] = PlayerTick::buttons(k_try); }
                                                    else if dt < 8 && !is_bb { pt[s] = PlayerTick::buttons(Keys::empty()); }
                                                    if !sim::step_ticks(&mut cb, pt) { break; }
                                                }
                                                if sim::navi_hp(&cb, s as u8) >= prev_hp[s].saturating_sub(10) {
                                                    if is_bb { back_b_ok = true; } else { move_ok = true; }
                                                }
                                            }
                                            if move_ok { stats[s].cf_avoidable_by_move += 1; }
                                            if back_b_ok { stats[s].cf_avoidable_by_back_b += 1; }
                                            if move_ok || back_b_ok {
                                                if rec.had_opp_attack_visible { stats[s].cf_avoidable_seen_in_delayed_snap += 1; }
                                                else { stats[s].cf_avoidable_already_in_rollout_blind += 1; }
                                            }
                                        }
                                    }
                                }
                                prev_hp[s] = hp;
                            }
                        }
                        total_ticks += 1;
                    }

                    for s in 0..2 {
                        let o = s ^ 1;
                        for &(at, ohp, obar) in &pending_chips[s] {
                            let hit = tick_active_idx.iter().enumerate().any(|(i, &ai)| {
                                ai >= at && ai <= at + 60 && (tick_hp[i][o] < ohp || tick_bar[i][o] < obar)
                            });
                            if hit { stats[s].chips_hit_hp_or_barrier += 1; }
                        }
                        for &(at, ohp, obar) in &pending_b[s] {
                            let hit = tick_active_idx.iter().enumerate().any(|(i, &ai)| {
                                ai >= at && ai <= at + 52 && (tick_hp[i][o] < ohp || tick_bar[i][o] < obar)
                            });
                            if hit { stats[s].b_full_hit += 1; }
                        }
                        for rec in &records[s] {
                            let at0 = tick_active_idx[rec.tick_idx];
                            let target = at0 + 52;
                            let end_i = tick_active_idx[rec.tick_idx..]
                                .iter()
                                .position(|&ai| ai >= target)
                                .map_or(tick_eff.len() - 1, |off| rec.tick_idx + off);
                            let act_delta = (tick_eff[end_i][s] - tick_eff[end_i][s ^ 1]) - (rec.own_hp0 - rec.opp_hp0);
                            let err = rec.pred_hp_diff_delta - act_delta;
                            stats[s].forecast_count += 1;
                            stats[s].forecast_abs_err_sum += err.abs() as f64;
                            stats[s].forecast_optimism_sum += err as f64;
                            if rec.pred_hp_diff_delta >= -0.02 && act_delta <= -0.15 {
                                stats[s].forecast_big_surprise += 1;
                            }
                        }
                    }

                    let winner = b.round_end().and_then(|_| {
                        let local = b.round.local_side & 1;
                        match b.fight.state {
                            fight::WIN => Some(local as usize),
                            fight::LOSE => Some((local ^ 1) as usize),
                            _ => None,
                        }
                    });
                    eprintln!("[done] {game} seed={seed} active_ticks={active_ticks} winner={winner:?}");
                    results.lock().unwrap().push((gi, seed, winner, stats));
                }
            });
        }
    });

    for (gi, _seed, winner, stats) in results.into_inner().unwrap() {
        if let Some(w) = winner {
            let l = w ^ 1;
            games_done += 1;
            if w == 0 { a_wins += 1; } else { b_wins += 1; }
            merge_stats(&mut win_all, &stats[w]);
            merge_stats(&mut lose_all, &stats[l]);
            merge_stats(&mut per_game_win[gi], &stats[w]);
            merge_stats(&mut per_game_lose[gi], &stats[l]);
        }
    }

    println!("Completed {games_done} fresh neural games (Seat0={a_wins}, Seat1={b_wins})");
    print_stats("ALL WINNERS", &win_all);
    print_stats("ALL LOSERS", &lose_all);
    for (gi, (game, _)) in games.iter().enumerate() {
        print_stats(&format!("{game} WINNERS"), &per_game_win[gi]);
        print_stats(&format!("{game} LOSERS"), &per_game_lose[gi]);
    }
}
