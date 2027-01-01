//! Fair public-state mirrored-pair loss forensics across EXE6, EXE5, and EXE4.
//! Runs the exact 8-tick delayed AI controller (including EXE5 critical mic shout & party change)
//! against a black-box benchmark opponent on mirrored pairs and prints:
//!   - W-L-D, Elo, and exact 2-0 / 1-1 / 0-2 mirrored-pair breakdown per title
//!   - Loss vs Win autopsy: turns, end-HP margins, Turn 1/2/3 HP lead, chip vs buster damage,
//!     dimmed vs undimmed damage taken, busy vs idle damage taken, chips picked/cast/unused,
//!     transform rate/turn, dying with chips/defensive chips in hand, EXE5 mic shout & party switch stats.

use nettai_ai::net::Network;
use nettai_ai::observe::{
    AttackHistory, MatchMemory, Names, Observation, ObservationExtras, probe_custom_screen_buttons,
};
use nettai_ai::protocol::ButtonEffect;
use nettai_ai::search::{self, FightContext, FightHistory, ProtocolCache, SearchConfig, opener_wait};
use nettai_ai::sim;
use nettai_battle::battle::{fight, mode};
use nettai_battle::content::ChipFlags;
use nettai_battle::custom::screen::{FORM_LIST_ENTRIES, Phase, SLOTS};
use nettai_battle::input::{CustomScreenChoice, Keys};
use nettai_battle::{Content, PlayerTick};
use nettai_content_api::PanelPos;
use nettai_match::{Picks, Set};
use nettai_netplay::rng::SplitMix64;
use nettai_training::builds::{Combos, Holdout, Maker};
use nettai_training::heuristic;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const INPUT_RING: usize = 64;

#[derive(Default, Clone)]
struct GameForensics {
    game: String,
    seed: u64,
    leg: usize,
    ai_side: usize,
    outcome: i8, // +1 win, -1 loss, 0 draw
    truncated: bool,
    turns: u32,
    fight_ticks: u32,
    ai_init_hp: i32,
    opp_init_hp: i32,
    ai_end_hp: i32,
    opp_end_hp: i32,
    hp_lead_turn: [Option<f32>; 3], // end of turn 1, 2, 3
    chips_picked: u32,
    chips_cast: u32,
    chips_unused: u32,
    dmg_dealt_total: i32,
    dmg_dealt_dimmed: i32,
    dmg_dealt_chip_win: i32,
    dmg_taken_total: i32,
    dmg_taken_dimmed: i32,
    dmg_taken_busy: i32,
    dmg_taken_idle: i32,
    transformed: bool,
    transform_turn: u32,
    opp_transformed: bool,
    died_with_chips: u32,
    died_with_heal_or_def: bool,
    mic_shouts: u32,
    fight_switches: u32,
    screen_switches: u32,
    opening_opener_ai: u32,
    opening_opener_opp: u32,
}

fn is_heal_or_def_chip(content: &Content, id: nettai_content_api::ChipHandle) -> bool {
    let c = content.chip(id);
    let k = content.defs.chips.get(id.0 as usize).map_or("", |d| d.key.as_str());
    k.contains("recov")
        || k.contains("invis")
        || k.contains("barrier")
        || k.contains("aura")
        || k.contains("anti_")
        || k.contains("sanct")
        || (!c.flags.contains(ChipFlags::HAS_DAMAGE) && c.damage == 0)
}

fn run_leg(
    game_name: &str,
    content: &Arc<Content>,
    names: &Names,
    net: &Network,
    knobs: &SearchConfig,
    deal_seed: u64,
    leg: usize,
    obs: &mut Observation,
    scratch: &mut nettai_ai::net::Scratch,
) -> GameForensics {
    let maker = Maker::new(content).expect("maker");
    let mut picks = Picks::new(deal_seed as u32);
    let b0 = maker.random_with(&mut picks, &Holdout::default(), 0.75, 0.5, Combos::NONE).expect("side 0");
    let b1 = b0.clone();
    let match_seed = picks.next() as u32;
    let ai_side = leg & 1;
    let opp_side = ai_side ^ 1;
    let m = if ai_side == 0 {
        maker.round_with([b0.side, b1.side], None, match_seed).expect("round")
    } else {
        maker.round_with([b1.side, b0.side], None, match_seed).expect("round")
    };
    let mut b = Set::of(content, &m, match_seed).start();

    let r_seed = deal_seed.wrapping_add((leg as u64 + 1) * 0x517C_C1B7);
    let mut rng = SplitMix64::new(r_seed);
    let mut opp = heuristic::Fighter::inline(heuristic::Level::Hard, rng.next_u64()).with_open_custom(false);

    let mut ring = FightHistory::new(knobs.delay, knobs.k);
    let mut my_inputs = [Keys::empty(); INPUT_RING];
    let mut held_first = Keys::empty();
    let mut held_after = Keys::empty();
    let mut held_first_ticks = 0u8;
    let mut decision_age = 0u32;
    let mut cmd_queue: Vec<(Keys, u8)> = Vec::new();
    let mut cmd_dimmed_only = false;
    let mut enemy_last_panel: Option<PanelPos> = None;
    let mut enemy_stationary_ticks = 0u32;
    let mut own_last_panel: Option<PanelPos> = None;
    let mut own_stationary_ticks = 0u32;
    let mut protocol_cache = ProtocolCache::default();
    let mut in_screen = false;
    let mut screen_decisions = 0u16;
    let mut refused_slots = 0u16;
    let mut refused_forms = 0u8;
    let mut button_effects = [ButtonEffect::None; SLOTS];
    let mut buttons_probed = false;
    let mut last_screen_sent: Option<(CustomScreenChoice, u8, Option<nettai_content_api::FormHandle>, bool, u16)> = None;
    let mut switched_this_screen = false;
    let mut pending_switch_to: Option<u8> = None;
    let mut pending_mic: u8 = 0;

    let mut attack_log = AttackHistory::default();
    let mut mem = MatchMemory::default();
    let mut opener_at: Option<u32> = None;
    let mut opener_side: usize = 0;
    let mut ft = 0u32;
    let mut total_fight_ticks = 0u32;
    let mut screen_ticks = 0u32;
    let mut total_ticks = 0u32;
    let max_fight_ticks = 72_000u32;
    let max_total = max_fight_ticks * 4 + 24_000;

    let mut out = GameForensics {
        game: game_name.to_string(),
        seed: deal_seed,
        leg,
        ai_side,
        ..Default::default()
    };

    let mut saw_fight = false;
    let mut init_hp_done = false;
    let mut prev_hand_rem = 0u8;
    let mut recent_chip_window = 0u32;
    let mut prev_ai_hp = 0i32;
    let mut prev_opp_hp = 0i32;
    let mut base_form_ai = None;
    let mut base_form_opp = None;

    loop {
        if let Some(nettai_battle::RoundEnd::Error(_)) = b.round_end() {
            out.truncated = true;
            break;
        }
        if b.round.mode == mode::FIGHTING && matches!(b.fight.state, fight::WIN | fight::LOSE | fight::DRAW) {
            let local = b.round.local_side as usize & 1;
            let res_local: i8 = match b.fight.state {
                fight::WIN => 1,
                fight::LOSE => -1,
                _ => 0,
            };
            out.outcome = if ai_side == local { res_local } else { -res_local };
            break;
        }
        if total_fight_ticks > max_fight_ticks || screen_ticks > 6000 || total_ticks > max_total {
            out.truncated = true;
            break;
        }

        let in_custom = b.round.mode == mode::CUSTOM;
        let fighting = sim::fight_runs(&b);
        if !init_hp_done && (in_custom || fighting) {
            let h0 = sim::navi_hp(&b, ai_side as u8) as i32;
            let h1 = sim::navi_hp(&b, opp_side as u8) as i32;
            if h0 > 0 && h1 > 0 {
                out.ai_init_hp = h0;
                out.opp_init_hp = h1;
                prev_ai_hp = h0;
                prev_opp_hp = h1;
                base_form_ai = Some(b.stats[ai_side].form);
                base_form_opp = Some(b.stats[opp_side].form);
                init_hp_done = true;
            }
        }

        if in_custom {
            screen_ticks += 1;
            opener_at = None;
        } else {
            screen_ticks = 0;
            if fighting && !b.is_dimmed() {
                total_fight_ticks += 1;
            }
        }

        let mut opener_l = [false; 2];
        if sim::may_open(&b) {
            let at = *opener_at.get_or_insert_with(|| {
                opener_side = (rng.next_u64() & 1) as usize;
                total_ticks + opener_wait(rng.next_u64())
            });
            if sim::presses_l(total_ticks, at) {
                opener_l[opener_side] = true;
                if opener_side == ai_side {
                    out.opening_opener_ai += 1;
                } else {
                    out.opening_opener_opp += 1;
                }
            }
        } else {
            opener_at = None;
        }

        let mut ticks = [PlayerTick::default(); 2];

        // Opponent (black-box, matching collector.rs bit-for-bit)
        if in_custom {
            if b.custom.sides[opp_side].screen.is_some_and(|s| s.phase == Phase::Choosing) {
                ticks[opp_side] = PlayerTick::default().with_choice(opp.screen_tick(&b, opp_side as u8));
            }
        } else {
            let mut k = opp.fight_tick(&b, opp_side as u8);
            if fighting {
                if opener_l[opp_side] {
                    k.insert(Keys::L);
                }
                ticks[opp_side] = PlayerTick::buttons(k);
            }
        }

        // AI (exact 8-tick controller + EXE5 mic shout & party change)
        ring.banner(&b, ai_side as u8, &rng, attack_log, mem);
        if in_custom {
            if !in_screen {
                if saw_fight {
                    // End of previous turn!
                    let rem = b.hands[ai_side].remaining() as u32;
                    out.chips_unused += rem;
                    if out.turns >= 1 && out.turns <= 3 {
                        let a_f = sim::navi_hp(&b, ai_side as u8) as f32 / out.ai_init_hp.max(1) as f32;
                        let o_f = sim::navi_hp(&b, opp_side as u8) as f32 / out.opp_init_hp.max(1) as f32;
                        out.hp_lead_turn[(out.turns - 1) as usize] = Some(a_f - o_f);
                    }
                }
                ring.clear();
                my_inputs = [Keys::empty(); INPUT_RING];
                ft = 0;
                held_first = Keys::empty();
                held_after = Keys::empty();
                held_first_ticks = 0;
                decision_age = 0;
                cmd_queue.clear();
                cmd_dimmed_only = false;
                enemy_last_panel = None;
                enemy_stationary_ticks = 0;
                own_last_panel = None;
                own_stationary_ticks = 0;
                mem.clear_turn_temporal();
                in_screen = true;
                screen_decisions = 0;
                refused_slots = 0;
                refused_forms = 0;
                button_effects = [ButtonEffect::None; SLOTS];
                buttons_probed = false;
                last_screen_sent = None;
                switched_this_screen = false;
                pending_switch_to = None;
                pending_mic = 0;
            }
            if let Some(screen) = b.custom.sides[ai_side].screen.as_ref().filter(|s| s.phase == Phase::Choosing) {
                let cur_att = screen.slots.iter().enumerate().fold(0u16, |m, (i, sl)| {
                    if sl.attached.is_some() { m | (1 << i) } else { m }
                });
                if let Some((prev, sel0, form0, trade0, att0)) = last_screen_sent.take()
                    && screen.selected == sel0
                    && screen.form == form0
                    && screen.trade.is_some() == trade0
                    && cur_att == att0
                {
                    match prev {
                        CustomScreenChoice::Pick(sl) | CustomScreenChoice::Press(sl) if (sl as usize) < SLOTS => {
                            refused_slots |= 1 << sl;
                        }
                        CustomScreenChoice::ChooseForm(k) if (k as usize) < FORM_LIST_ENTRIES => {
                            refused_forms |= 1 << k;
                        }
                        _ => {}
                    }
                } else {
                    buttons_probed = false;
                }
                if !buttons_probed {
                    button_effects = probe_custom_screen_buttons(&b, ai_side as u8);
                    buttons_probed = true;
                }
                let only_ok = screen_decisions >= SearchConfig::screen_decisions_of(net);
                let extra = ObservationExtras {
                    delay: knobs.delay,
                    log: attack_log,
                    refused_slots,
                    refused_forms,
                    screen_decisions,
                    only_ok,
                    button_effects,
                    enemy_stationary_ticks,
                    own_stationary_ticks,
                    memory: mem,
                    parallel_custom_screen_sim: false,
                    switched_this_screen,
                };
                if let Some(dec) = search::decide_custom_screen(
                    &b, ai_side as u8, &extra, knobs, 0.0, rng.next_u64(), names, net, obs, scratch,
                ) {
                    screen_decisions = screen_decisions.saturating_add(1);
                    if let Some(slot) = dec.switch_to {
                        switched_this_screen = true;
                        out.screen_switches += 1;
                        let mut tk = PlayerTick::default();
                        tk.switch_to = Some(slot);
                        ticks[ai_side] = tk;
                    } else {
                        last_screen_sent = Some((dec.choice, screen.selected, screen.form, screen.trade.is_some(), cur_att));
                        ticks[ai_side] = PlayerTick::default().with_choice(Some(dec.choice));
                    }
                }
            }
        } else {
            if in_screen {
                in_screen = false;
                if fighting || b.round.mode == mode::FIGHTING {
                    out.turns += 1;
                    let rem = b.hands[ai_side].remaining();
                    out.chips_picked += rem as u32;
                    prev_hand_rem = rem;
                    saw_fight = true;
                }
            } else if fighting && !saw_fight {
                out.turns += 1;
                let rem = b.hands[ai_side].remaining();
                out.chips_picked += rem as u32;
                prev_hand_rem = rem;
                saw_fight = true;
            }
            if fighting {
                if !b.is_dimmed() {
                    let op = sim::navi_panel(&b, ai_side as u8);
                    match (op, own_last_panel) {
                        (Some(cur), Some(prev)) if cur == prev => own_stationary_ticks = own_stationary_ticks.saturating_add(1),
                        (Some(cur), _) => { own_last_panel = Some(cur); own_stationary_ticks = 0; }
                        (None, _) => {}
                    }
                }
                let cur_ft = ft;
                let k = knobs.k;
                ring.record(cur_ft, &b, attack_log, mem);
                if !cmd_queue.is_empty() {
                    let flinched = sim::navi_ref(&b, ai_side as u8)
                        .and_then(|nr| b.objects.get(nr).actor)
                        .is_some_and(|a| b.actors.get(a).navi_action == nettai_battle::kinds::player::NaviAction::Flinch);
                    if (cmd_dimmed_only && !b.is_dimmed()) || (!cmd_dimmed_only && (b.is_dimmed() || flinched)) {
                        cmd_queue.clear();
                    }
                }
                if cmd_queue.is_empty() && cur_ft.is_multiple_of(k)
                    && let Some((snap_tick, snap, log0, mem0)) = ring.take(cur_ft)
                {
                    let ep = if snap.sees(ai_side as u8, opp_side as u8) {
                        sim::enemy_seen_panel(&snap, ai_side as u8)
                    } else {
                        None
                    };
                    match (ep, enemy_last_panel) {
                        (Some(cur), Some(prev)) if cur == prev => enemy_stationary_ticks = enemy_stationary_ticks.saturating_add(k),
                        (Some(cur), _) => { enemy_last_panel = Some(cur); enemy_stationary_ticks = 0; }
                        (None, _) => enemy_stationary_ticks = enemy_stationary_ticks.saturating_add(k),
                    }
                    let mut past_inputs = Vec::with_capacity(cur_ft.saturating_sub(snap_tick) as usize);
                    for t in snap_tick..cur_ft {
                        past_inputs.push(my_inputs[(t as usize) % INPUT_RING]);
                    }
                    let ctx = FightContext {
                        snap,
                        side: ai_side as u8,
                        past_inputs,
                        luck: rng.next_u64(),
                        knobs: knobs.clone(),
                        attack_log: log0,
                        enemy_stationary_ticks,
                        own_stationary_ticks,
                        memory: mem0,
                        protocol_cache: std::mem::take(&mut protocol_cache),
                        search_temp: 0.0,
                        telemetry: None,
                    };
                    let dec = search::decide_fight(ctx, names, net, obs, scratch);
                    held_first = dec.first;
                    held_after = dec.after;
                    held_first_ticks = dec.first_ticks;
                    decision_age = 0;
                    pending_switch_to = dec.switch_to;
                    pending_mic = dec.mic;
                    if !dec.cmd_queue.is_empty() {
                        cmd_queue = dec.cmd_queue;
                        cmd_dimmed_only = dec.cmd_dimmed_only;
                    }
                    protocol_cache = dec.protocol_cache;
                }
                let mut out_k = if !cmd_queue.is_empty() {
                    let keys = cmd_queue[0].0;
                    if cmd_queue[0].1 <= 1 { cmd_queue.remove(0); } else { cmd_queue[0].1 -= 1; }
                    keys
                } else if decision_age < held_first_ticks as u32 {
                    held_first
                } else {
                    held_after
                };
                my_inputs[(cur_ft as usize) % INPUT_RING] = out_k & !(Keys::L | Keys::R);
                decision_age = decision_age.saturating_add(1);
                ft = ft.wrapping_add(1);
                if opener_l[ai_side] {
                    out_k.insert(Keys::L);
                }
                let mut tk = PlayerTick::buttons(out_k);
                if let Some(s) = pending_switch_to.take() {
                    tk.switch_to = Some(s);
                    out.fight_switches += 1;
                }
                if pending_mic > 0 {
                    tk.mic = std::mem::take(&mut pending_mic);
                    out.mic_shouts += 1;
                }
                ticks[ai_side] = tk;
            }
        }

        let was_dimmed = b.is_dimmed();
        let was_idle = sim::navi_idle(&b, ai_side as u8);
        if !sim::step_ticks(&mut b, ticks) {
            out.truncated = true;
            break;
        }
        total_ticks += 1;

        if b.round.mode != mode::CUSTOM {
            attack_log.push(&b);
            mem.push(&b, ai_side as u8);
        }
        if init_hp_done {
            if let Some(bf) = base_form_ai && !out.transformed && b.stats[ai_side].form != bf {
                out.transformed = true;
                out.transform_turn = out.turns.max(1);
            }
            if let Some(bf) = base_form_opp && !out.opp_transformed && b.stats[opp_side].form != bf {
                out.opp_transformed = true;
            }
            let cur_rem = b.hands[ai_side].remaining();
            if cur_rem < prev_hand_rem && saw_fight {
                out.chips_cast += (prev_hand_rem - cur_rem) as u32;
                recent_chip_window = 60;
            }
            prev_hand_rem = cur_rem;
            if recent_chip_window > 0 && !b.is_dimmed() {
                recent_chip_window -= 1;
            }

            let ai_hp = sim::navi_hp(&b, ai_side as u8) as i32;
            let opp_hp = sim::navi_hp(&b, opp_side as u8) as i32;
            if opp_hp < prev_opp_hp {
                let d = prev_opp_hp - opp_hp;
                out.dmg_dealt_total += d;
                if was_dimmed || b.is_dimmed() {
                    out.dmg_dealt_dimmed += d;
                }
                if recent_chip_window > 0 || was_dimmed || b.is_dimmed() {
                    out.dmg_dealt_chip_win += d;
                }
            }
            if ai_hp < prev_ai_hp {
                let d = prev_ai_hp - ai_hp;
                out.dmg_taken_total += d;
                if was_dimmed || b.is_dimmed() {
                    out.dmg_taken_dimmed += d;
                }
                if was_idle {
                    out.dmg_taken_idle += d;
                } else {
                    out.dmg_taken_busy += d;
                }
            }
            prev_ai_hp = ai_hp;
            prev_opp_hp = opp_hp;
        }
    }

    out.fight_ticks = total_fight_ticks;
    out.ai_end_hp = sim::navi_hp(&b, ai_side as u8) as i32;
    out.opp_end_hp = sim::navi_hp(&b, opp_side as u8) as i32;
    if out.outcome < 0 {
        let h = &b.hands[ai_side];
        let rem = h.remaining() as usize;
        out.died_with_chips = rem as u32;
        let cur = h.cursor as usize;
        for i in 0..rem {
            if let Some(id) = h.ids.get(cur + i).and_then(|&o| o)
                && is_heal_or_def_chip(content, id)
            {
                out.died_with_heal_or_def = true;
            }
        }
    }
    out
}

fn elo_diff(w: usize, l: usize, d: usize) -> f64 {
    let n = (w + l + d).max(1) as f64;
    let p = ((w as f64 + 0.5 * d as f64) / n).clamp(1e-6, 1.0 - 1e-6);
    400.0 * (p / (1.0 - p)).log10()
}

fn main() {
    let path = std::env::var("NETTAI_AI_WEIGHTS").expect("set NETTAI_AI_WEIGHTS");
    let net = Arc::new(Network::from_safetensors(&std::fs::read(&path).unwrap()).unwrap());
    let knobs = Arc::new(SearchConfig::from_network(&net, "hard").unwrap());
    let deals_per_seed: usize = std::env::var("DEALS_PER_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(20);
    let seeds: Vec<u64> = std::env::var("SEEDS")
        .ok()
        .map(|s| s.split(',').filter_map(|t| t.trim().parse::<u64>().ok()).collect())
        .filter(|v: &Vec<u64>| !v.is_empty())
        .unwrap_or_else(|| vec![9000, 24680, 97531]);

    let games: Vec<(&'static str, Arc<Content>, Arc<Names>)> = vec![
        ("exe6", nettai_match::testing::exe6_content(), Arc::new(Names::of(&nettai_match::testing::exe6_content()))),
        ("exe5", nettai_match::testing::exe5_content(), Arc::new(Names::of(&nettai_match::testing::exe5_content()))),
        ("exe4", nettai_match::testing::exe4_content(), Arc::new(Names::of(&nettai_match::testing::exe4_content()))),
    ];

    let mut jobs: Vec<(usize, usize, u64, usize)> = Vec::new();
    for g_idx in 0..games.len() {
        let mut deal_idx = 0usize;
        for d in 0..deals_per_seed {
            for &seed in &seeds {
                let deal_seed = seed
                    .wrapping_add((g_idx as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))
                    .wrapping_add(d as u64);
                jobs.push((g_idx, deal_idx, deal_seed, 0));
                jobs.push((g_idx, deal_idx, deal_seed, 1));
                deal_idx += 1;
            }
        }
    }

    let threads = std::thread::available_parallelism().map_or(8, |n| n.get()).min(96);
    let next = Arc::new(AtomicUsize::new(0));
    let out_vec: Arc<Mutex<Vec<(usize, usize, GameForensics)>>> = Arc::new(Mutex::new(Vec::with_capacity(jobs.len())));
    let jobs = Arc::new(jobs);

    let t0 = std::time::Instant::now();
    std::thread::scope(|sc| {
        for _ in 0..threads {
            let games_c = games.clone();
            let net_c = net.clone();
            let knobs_c = knobs.clone();
            let jobs_c = jobs.clone();
            let nxt = next.clone();
            let ov = out_vec.clone();
            sc.spawn(move || {
                let mut obs = Observation::new();
                let mut scratch = net_c.scratch();
                loop {
                    let idx = nxt.fetch_add(1, Ordering::Relaxed);
                    if idx >= jobs_c.len() { break; }
                    let (gi, di, dseed, leg) = jobs_c[idx];
                    let (gname, ref content, ref names) = games_c[gi];
                    let r = run_leg(gname, content, names, &net_c, &knobs_c, dseed, leg, &mut obs, &mut scratch);
                    ov.lock().unwrap().push((gi, di, r));
                }
            });
        }
    });
    let elapsed = t0.elapsed().as_secs_f64();
    let rows = std::mem::take(&mut *out_vec.lock().unwrap());

    println!("=== LOSS FORENSICS ({} games in {:.1}s) | weights={} ===", rows.len(), elapsed, path);
    let mut tot_w = 0usize;
    let mut tot_l = 0usize;
    let mut tot_d = 0usize;
    let mut tot_t = 0usize;

    for gi in 0..games.len() {
        let gname = games[gi].0;
        let grows: Vec<&(usize, usize, GameForensics)> = rows.iter().filter(|x| x.0 == gi).collect();
        let w = grows.iter().filter(|x| !x.2.truncated && x.2.outcome > 0).count();
        let l = grows.iter().filter(|x| !x.2.truncated && x.2.outcome < 0).count();
        let d = grows.iter().filter(|x| !x.2.truncated && x.2.outcome == 0).count();
        let tr = grows.iter().filter(|x| x.2.truncated).count();
        tot_w += w; tot_l += l; tot_d += d; tot_t += tr;

        // Pair breakdown
        let n_deals = deals_per_seed * seeds.len();
        let mut p20 = 0usize; let mut p11 = 0usize; let mut p02 = 0usize;
        for di in 0..n_deals {
            let mut pw = 0usize; let mut pl = 0usize; let mut pt = 0usize;
            for x in grows.iter().filter(|x| x.1 == di) {
                if x.2.truncated { pt += 1; } else if x.2.outcome > 0 { pw += 1; } else if x.2.outcome < 0 { pl += 1; }
            }
            if pt == 0 {
                match (pw, pl) {
                    (2, 0) => p20 += 1,
                    (1, 1) => p11 += 1,
                    (0, 2) => p02 += 1,
                    _ => {}
                }
            }
        }

        println!(
            "\n--- {} | {}-{}-{}(T{}) | {:.1}% | {:.1} Elo | Pairs: 2-0={}  1-1={}  0-2={} ---",
            gname.to_uppercase(), w, l, d, tr, 100.0 * w as f64 / (w + l + d).max(1) as f64,
            1500.0 + elo_diff(w, l, d), p20, p11, p02
        );

        for (label, want_win) in [("LOSSES", false), ("WINS  ", true)] {
            let sub: Vec<&GameForensics> = grows
                .iter()
                .map(|x| &x.2)
                .filter(|g| !g.truncated && if want_win { g.outcome > 0 } else { g.outcome < 0 })
                .collect();
            let n = sub.len().max(1) as f64;
            let avg_turns = sub.iter().map(|g| g.turns as f64).sum::<f64>() / n;
            let avg_ticks = sub.iter().map(|g| g.fight_ticks as f64).sum::<f64>() / n;
            let avg_margin = sub.iter().map(|g| (g.ai_end_hp - g.opp_end_hp) as f64).sum::<f64>() / n;
            let avg_opp_rem = sub.iter().map(|g| g.opp_end_hp as f64).sum::<f64>() / n;
            let avg_picked = sub.iter().map(|g| g.chips_picked as f64 / g.turns.max(1) as f64).sum::<f64>() / n;
            let avg_cast = sub.iter().map(|g| g.chips_cast as f64 / g.turns.max(1) as f64).sum::<f64>() / n;
            let avg_unused = sub.iter().map(|g| g.chips_unused as f64 / g.turns.max(1) as f64).sum::<f64>() / n;
            let avg_dealt = sub.iter().map(|g| g.dmg_dealt_total as f64).sum::<f64>() / n;
            let avg_dealt_chip = sub.iter().map(|g| g.dmg_dealt_chip_win as f64).sum::<f64>() / n;
            let avg_dealt_dim = sub.iter().map(|g| g.dmg_dealt_dimmed as f64).sum::<f64>() / n;
            let avg_taken = sub.iter().map(|g| g.dmg_taken_total as f64).sum::<f64>() / n;
            let avg_taken_dim = sub.iter().map(|g| g.dmg_taken_dimmed as f64).sum::<f64>() / n;
            let avg_taken_busy = sub.iter().map(|g| g.dmg_taken_busy as f64).sum::<f64>() / n;
            let tf_pct = 100.0 * sub.iter().filter(|g| g.transformed).count() as f64 / n;
            let opp_tf_pct = 100.0 * sub.iter().filter(|g| g.opp_transformed).count() as f64 / n;
            let close_losses = sub.iter().filter(|g| g.opp_end_hp <= 250).count();
            let died_chips_pct = 100.0 * sub.iter().filter(|g| g.died_with_chips > 0).count() as f64 / n;
            let died_def_pct = 100.0 * sub.iter().filter(|g| g.died_with_heal_or_def).count() as f64 / n;
            let mut t_leads = [0.0f64; 3];
            for ti in 0..3 {
                let vs: Vec<f32> = sub.iter().filter_map(|g| g.hp_lead_turn[ti]).collect();
                t_leads[ti] = if vs.is_empty() { 0.0 } else { vs.iter().map(|&v| v as f64).sum::<f64>() / vs.len() as f64 };
            }
            println!(
                "  {} (n={:3}): turns={:.1} ticks={:.0} margin={:+.0}HP (opp_rem={:.0}HP, close<=250={}) | T1/T2/T3_lead={:+.2}/{:+.2}/{:+.2}",
                label, sub.len(), avg_turns, avg_ticks, avg_margin, avg_opp_rem, close_losses, t_leads[0], t_leads[1], t_leads[2]
            );
            println!(
                "    chips/t: picked={:.2} cast={:.2} unused={:.2} | dealt={:.0} (chip_win={:.0}, dim={:.0}) | taken={:.0} (dim={:.0} [{:.0}%], busy={:.0} [{:.0}%])",
                avg_picked, avg_cast, avg_unused, avg_dealt, avg_dealt_chip, avg_dealt_dim,
                avg_taken, avg_taken_dim, 100.0 * avg_taken_dim / avg_taken.max(1.0),
                avg_taken_busy, 100.0 * avg_taken_busy / avg_taken.max(1.0)
            );
            println!(
                "    forms: ai={:.0}% opp={:.0}% | died_w_chips={:.0}% died_w_def_or_heal={:.0}%",
                tf_pct, opp_tf_pct, died_chips_pct, died_def_pct
            );
        }
        let mic_games: Vec<&GameForensics> = grows.iter().map(|x| &x.2).filter(|g| g.mic_shouts > 0).collect();
        let sw_f: u32 = grows.iter().map(|x| x.2.fight_switches).sum();
        let sw_s: u32 = grows.iter().map(|x| x.2.screen_switches).sum();
        if !mic_games.is_empty() || sw_f > 0 || sw_s > 0 || gname == "exe5" {
            let mw = mic_games.iter().filter(|g| g.outcome > 0).count();
            println!(
                "    EXE5 special: mic_shout_games={}/{} (wins={}) | fight_switches={} screen_switches={}",
                mic_games.len(), grows.len(), mw, sw_f, sw_s
            );
        }
    }
    println!(
        "\n=== TOTAL HARD360: {}-{}-{}(T{}) | {:.2}% | {:.1} Elo ===",
        tot_w, tot_l, tot_d, tot_t,
        100.0 * tot_w as f64 / (tot_w + tot_l + tot_d).max(1) as f64,
        1500.0 + elo_diff(tot_w, tot_l, tot_d)
    );
}
