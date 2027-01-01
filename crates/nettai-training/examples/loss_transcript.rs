//! Public-state turn-by-turn transcript of losing games across EXE6, EXE5, and EXE4.
//! Prints dealt hand -> picked hand, forms, HP progression, unused chips, and big hits (>= 60 HP)
//! with exact NaviAction breakdown (Idle / Move / Attack / Flinch / Dimmed).

use nettai_ai::net::Network;
use nettai_ai::observe::{
    AttackHistory, MatchMemory, Names, Observation, ObservationExtras, probe_custom_screen_buttons,
};
use nettai_ai::protocol::ButtonEffect;
use nettai_ai::search::{self, FightContext, FightHistory, ProtocolCache, SearchConfig, opener_wait};
use nettai_ai::sim;
use nettai_battle::battle::{fight, mode};
use nettai_battle::custom::screen::{FORM_LIST_ENTRIES, Phase, SLOTS, SlotKind};
use nettai_battle::input::{CustomScreenChoice, Keys};
use nettai_battle::kinds::player::{EngineAction, NaviAction};
use nettai_battle::{Content, PlayerTick};
use nettai_content_api::PanelPos;
use nettai_match::{Picks, Set};
use nettai_netplay::rng::SplitMix64;
use nettai_training::builds::{Combos, Holdout, Maker};
use nettai_training::heuristic;
use std::sync::Arc;

const INPUT_RING: usize = 64;

fn action_tag(b: &nettai_battle::Battle, side: u8) -> &'static str {
    let Some(r) = sim::navi_ref(b, side) else { return "None" };
    let Some(aid) = b.objects.get(r).actor else { return "NoAct" };
    match b.actors.get(aid).navi_action {
        NaviAction::Idle => "Idle",
        NaviAction::Flinch => "Flinch",
        NaviAction::Engine(EngineAction::Move) => "Move",
        NaviAction::Engine(_) => "EngAct",
        NaviAction::Content(_) => "Attack",
        _ => "Other",
    }
}

fn chip_name(content: &Content, id: nettai_content_api::ChipHandle) -> &str {
    content.defs.chips.get(id.0 as usize).map_or("?", |d| d.key.as_str())
}

fn form_name(content: &Content, f: nettai_content_api::FormHandle) -> &str {
    content.defs.forms.get(f.0 as usize).map_or("?", |d| d.key.as_str())
}

fn run_one(
    content: &Arc<Content>,
    names: &Names,
    net: &Network,
    knobs: &SearchConfig,
    deal_seed: u64,
    leg: usize,
) -> (i8, String) {
    let maker = Maker::new(content).expect("maker");
    let mut picks = Picks::new(deal_seed as u32);
    let b0 = maker.random_with(&mut picks, &Holdout::default(), 0.75, 0.5, Combos::NONE).expect("b0");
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

    let mut obs = Observation::new();
    let mut scratch = net.scratch();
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
    let mut total_ticks = 0u32;
    let mut turn = 0u32;
    let mut prev_ai_hp = 0i32;
    let mut prev_opp_hp = 0i32;
    let mut init_done = false;
    let mut log_str = String::new();
    let mut outcome = 0i8;

    loop {
        if let Some(nettai_battle::RoundEnd::Error(_)) = b.round_end() {
            break;
        }
        if b.round.mode == mode::FIGHTING && matches!(b.fight.state, fight::WIN | fight::LOSE | fight::DRAW) {
            let local = b.round.local_side as usize & 1;
            let res_local: i8 = match b.fight.state {
                fight::WIN => 1,
                fight::LOSE => -1,
                _ => 0,
            };
            outcome = if ai_side == local { res_local } else { -res_local };
            break;
        }
        if total_fight_ticks > 72_000 || total_ticks > 280_000 {
            break;
        }
        let in_custom = b.round.mode == mode::CUSTOM;
        let fighting = sim::fight_runs(&b);
        if !init_done && (in_custom || fighting) {
            let h0 = sim::navi_hp(&b, ai_side as u8) as i32;
            let h1 = sim::navi_hp(&b, opp_side as u8) as i32;
            if h0 > 0 && h1 > 0 {
                prev_ai_hp = h0;
                prev_opp_hp = h1;
                init_done = true;
            }
        }
        if !in_custom && fighting && !b.is_dimmed() {
            total_fight_ticks += 1;
        }
        let mut opener_l = [false; 2];
        if sim::may_open(&b) {
            let at = *opener_at.get_or_insert_with(|| {
                opener_side = (rng.next_u64() & 1) as usize;
                total_ticks + opener_wait(rng.next_u64())
            });
            if sim::presses_l(total_ticks, at) {
                opener_l[opener_side] = true;
            }
        } else {
            opener_at = None;
        }

        let mut ticks = [PlayerTick::default(); 2];
        if in_custom {
            if b.custom.sides[opp_side].screen.is_some_and(|s| s.phase == Phase::Choosing) {
                ticks[opp_side] = PlayerTick::default().with_choice(opp.screen_tick(&b, opp_side as u8));
            }
        } else {
            let mut k = opp.fight_tick(&b, opp_side as u8);
            if fighting {
                if opener_l[opp_side] { k.insert(Keys::L); }
                ticks[opp_side] = PlayerTick::buttons(k);
            }
        }

        ring.banner(&b, ai_side as u8, &rng, attack_log, mem);
        if in_custom {
            if !in_screen {
                if turn > 0 {
                    let rem = b.hands[ai_side].remaining();
                    if rem > 0 {
                        let h = &b.hands[ai_side];
                        let cur = h.cursor as usize;
                        let left: Vec<&str> = (0..rem as usize)
                            .filter_map(|i| h.ids.get(cur + i).and_then(|&o| o).map(|id| chip_name(content, id)))
                            .collect();
                        log_str.push_str(&format!("    [Turn {turn} end unused: {:?}]\n", left));
                    }
                }
                ring.clear();
                my_inputs = [Keys::empty(); INPUT_RING];
                ft = 0;
                held_first = Keys::empty(); held_after = Keys::empty(); held_first_ticks = 0; decision_age = 0;
                cmd_queue.clear(); cmd_dimmed_only = false;
                enemy_last_panel = None; enemy_stationary_ticks = 0;
                own_last_panel = None; own_stationary_ticks = 0;
                mem.clear_turn_temporal();
                in_screen = true;
                screen_decisions = 0; refused_slots = 0; refused_forms = 0;
                button_effects = [ButtonEffect::None; SLOTS]; buttons_probed = false;
                last_screen_sent = None; switched_this_screen = false;
                pending_switch_to = None; pending_mic = 0;
            }
            if let Some(screen) = b.custom.sides[ai_side].screen.as_ref().filter(|s| s.phase == Phase::Choosing) {
                if screen_decisions == 0 {
                    let folder = &b.custom.sides[ai_side].folder;
                    let dealt: Vec<String> = (0..SLOTS)
                        .filter_map(|i| {
                            if matches!(screen.slots[i].kind, SlotKind::Chip { .. } | SlotKind::Offered(_)) {
                                screen.chip_in(i as u8, folder).map(|fc| {
                                    let cch = if fc.code == nettai_battle::content::ChipCode::ASTERISK {
                                        '*'
                                    } else {
                                        (b'A' + fc.code.0) as char
                                    };
                                    format!("{}({})", chip_name(content, fc.id), cch)
                                })
                            } else { None }
                        })
                        .collect();
                    let next_t = turn + 1;
                    log_str.push_str(&format!(
                        "  T{next_t} CS | AI={}HP({}) vs Opp={}HP({}) | dealt={:?}\n",
                        sim::navi_hp(&b, ai_side as u8), form_name(content, b.stats[ai_side].form),
                        sim::navi_hp(&b, opp_side as u8), form_name(content, b.stats[opp_side].form),
                        dealt
                    ));
                }
                let cur_att = screen.slots.iter().enumerate().fold(0u16, |m, (i, sl)| if sl.attached.is_some() { m | (1 << i) } else { m });
                if let Some((prev, sel0, form0, trade0, att0)) = last_screen_sent.take()
                    && screen.selected == sel0 && screen.form == form0 && screen.trade.is_some() == trade0 && cur_att == att0
                {
                    match prev {
                        CustomScreenChoice::Pick(sl) | CustomScreenChoice::Press(sl) if (sl as usize) < SLOTS => refused_slots |= 1 << sl,
                        CustomScreenChoice::ChooseForm(k) if (k as usize) < FORM_LIST_ENTRIES => refused_forms |= 1 << k,
                        _ => {}
                    }
                } else { buttons_probed = false; }
                if !buttons_probed { button_effects = probe_custom_screen_buttons(&b, ai_side as u8); buttons_probed = true; }
                let extra = ObservationExtras {
                    delay: knobs.delay, log: attack_log, refused_slots, refused_forms, screen_decisions,
                    only_ok: screen_decisions >= SearchConfig::screen_decisions_of(net),
                    button_effects, enemy_stationary_ticks, own_stationary_ticks, memory: mem,
                    parallel_custom_screen_sim: false, switched_this_screen,
                };
                if let Some(dec) = search::decide_custom_screen(&b, ai_side as u8, &extra, knobs, 0.15, rng.next_u64(), names, net, &mut obs, &mut scratch) {
                    screen_decisions = screen_decisions.saturating_add(1);
                    if let Some(slot) = dec.switch_to {
                        switched_this_screen = true;
                        let mut tk = PlayerTick::default(); tk.switch_to = Some(slot); ticks[ai_side] = tk;
                    } else {
                        last_screen_sent = Some((dec.choice, screen.selected, screen.form, screen.trade.is_some(), cur_att));
                        ticks[ai_side] = PlayerTick::default().with_choice(Some(dec.choice));
                    }
                }
            }
        } else {
            if in_screen {
                in_screen = false;
                turn += 1;
                let h = &b.hands[ai_side];
                let picked: Vec<&str> = (0..h.remaining() as usize)
                    .filter_map(|i| h.ids.get(h.cursor as usize + i).and_then(|&o| o).map(|id| chip_name(content, id)))
                    .collect();
                log_str.push_str(&format!(
                    "    -> FIGHT T{turn} | AI form={} picked={:?} | Opp form={}\n",
                    form_name(content, b.stats[ai_side].form), picked, form_name(content, b.stats[opp_side].form)
                ));
            }
            if fighting {
                let cur_ft = ft;
                let k = knobs.k;
                ring.record(cur_ft, &b, attack_log, mem);
                if !cmd_queue.is_empty() {
                    let flinched = sim::navi_ref(&b, ai_side as u8)
                        .and_then(|nr| b.objects.get(nr).actor)
                        .is_some_and(|a| b.actors.get(a).navi_action == NaviAction::Flinch);
                    if (cmd_dimmed_only && !b.is_dimmed()) || (!cmd_dimmed_only && (b.is_dimmed() || flinched)) {
                        cmd_queue.clear();
                    }
                }
                if cmd_queue.is_empty() && cur_ft.is_multiple_of(k)
                    && let Some((snap_tick, snap, log0, mem0)) = ring.take(cur_ft)
                {
                    let mut past = Vec::with_capacity(cur_ft.saturating_sub(snap_tick) as usize);
                    for t in snap_tick..cur_ft { past.push(my_inputs[(t as usize) % INPUT_RING]); }
                    let ctx = FightContext {
                        snap, side: ai_side as u8, past_inputs: past, luck: rng.next_u64(), knobs: knobs.clone(),
                        attack_log: log0, enemy_stationary_ticks, own_stationary_ticks, memory: mem0,
                        protocol_cache: std::mem::take(&mut protocol_cache), search_temp: 0.15, telemetry: None,
                    };
                    let dec = search::decide_fight(ctx, names, net, &mut obs, &mut scratch);
                    held_first = dec.first; held_after = dec.after; held_first_ticks = dec.first_ticks; decision_age = 0;
                    pending_switch_to = dec.switch_to; pending_mic = dec.mic;
                    if !dec.cmd_queue.is_empty() { cmd_queue = dec.cmd_queue; cmd_dimmed_only = dec.cmd_dimmed_only; }
                    protocol_cache = dec.protocol_cache;
                }
                let mut out_k = if !cmd_queue.is_empty() {
                    let keys = cmd_queue[0].0;
                    if cmd_queue[0].1 <= 1 { cmd_queue.remove(0); } else { cmd_queue[0].1 -= 1; }
                    keys
                } else if decision_age < held_first_ticks as u32 { held_first } else { held_after };
                my_inputs[(cur_ft as usize) % INPUT_RING] = out_k & !(Keys::L | Keys::R);
                decision_age = decision_age.saturating_add(1);
                ft = ft.wrapping_add(1);
                if opener_l[ai_side] { out_k.insert(Keys::L); }
                let mut tk = PlayerTick::buttons(out_k);
                tk.switch_to = pending_switch_to.take();
                tk.mic = std::mem::take(&mut pending_mic);
                if tk.mic > 0 {
                    log_str.push_str(&format!("    [t={ft} AI MIC SHOUT!]\n"));
                }
                ticks[ai_side] = tk;
            }
        }

        let was_dim = b.is_dimmed();
        let act_before = action_tag(&b, ai_side as u8);
        let ap = sim::navi_panel(&b, ai_side as u8);
        let op = sim::navi_panel(&b, opp_side as u8);
        if !sim::step_ticks(&mut b, ticks) { break; }
        total_ticks += 1;
        if b.round.mode != mode::CUSTOM { attack_log.push(&b); mem.push(&b, ai_side as u8); }
        if init_done {
            let h0 = sim::navi_hp(&b, ai_side as u8) as i32;
            let h1 = sim::navi_hp(&b, opp_side as u8) as i32;
            if h0 < prev_ai_hp && (prev_ai_hp - h0) >= 60 {
                log_str.push_str(&format!(
                    "    [HIT TAKEN t={ft}: -{}HP -> {h0} | dim={} act={act_before} pos={:?} opp={:?}]\n",
                    prev_ai_hp - h0, was_dim || b.is_dimmed(), ap.map(|p| (p.x, p.y)), op.map(|p| (p.x, p.y))
                ));
            }
            if h1 < prev_opp_hp && (prev_opp_hp - h1) >= 60 {
                log_str.push_str(&format!(
                    "    [HIT DEALT t={ft}: -{}HP -> opp={h1} | dim={}]\n",
                    prev_opp_hp - h1, was_dim || b.is_dimmed()
                ));
            }
            if h0 > prev_ai_hp + 50 {
                log_str.push_str(&format!("    [AI HEAL t={ft}: +{}HP -> {h0}]\n", h0 - prev_ai_hp));
            }
            if h1 > prev_opp_hp + 50 {
                log_str.push_str(&format!("    [OPP HEAL t={ft}: +{}HP -> {h1}]\n", h1 - prev_opp_hp));
            }
            prev_ai_hp = h0;
            prev_opp_hp = h1;
        }
    }
    log_str.push_str(&format!(
        "  END: outcome={outcome} | AI={}HP Opp={}HP | turns={turn} ticks={total_fight_ticks}\n",
        sim::navi_hp(&b, ai_side as u8), sim::navi_hp(&b, opp_side as u8)
    ));
    (outcome, log_str)
}

fn main() {
    let wpath = std::env::var("NETTAI_AI_WEIGHTS").expect("set NETTAI_AI_WEIGHTS");
    let net = Arc::new(Network::from_safetensors(&std::fs::read(&wpath).unwrap()).unwrap());
    let knobs = SearchConfig::from_network(&net, "hard").unwrap();
    let seeds: [u64; 3] = [9000, 24680, 97531];
    let games = vec![
        ("exe4", 2usize, nettai_match::testing::exe4_content()),
        ("exe6", 0usize, nettai_match::testing::exe6_content()),
        ("exe5", 1usize, nettai_match::testing::exe5_content()),
    ];
    for (gname, g_idx, content) in games {
        let names = Arc::new(Names::of(&content));
        let mut pairs: Vec<(u64, u64, u64)> = Vec::new();
        for d in 0..20u64 {
            for &seed in &seeds {
                let deal_seed = seed
                    .wrapping_add((g_idx as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))
                    .wrapping_add(d);
                pairs.push((seed, d, deal_seed));
            }
        }
        let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let found = Arc::new(std::sync::Mutex::new(Vec::<(u64, u64, String)>::new()));
        let pairs_ref = &pairs;
        let threads = std::thread::available_parallelism().map_or(8, |n| n.get()).min(60);
        std::thread::scope(|sc| {
            for _ in 0..threads {
                let c = content.clone();
                let nm = names.clone();
                let nt = net.clone();
                let kn = knobs.clone();
                let nxt = next.clone();
                let fnd = found.clone();
                sc.spawn(move || loop {
                    if fnd.lock().unwrap().len() >= 3 { break; }
                    let i = nxt.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= pairs_ref.len() { break; }
                    let (seed, d, deal_seed) = pairs_ref[i];
                    let (o0, s0) = run_one(&c, &nm, &nt, &kn, deal_seed, 0);
                    if o0 < 0 {
                        let (o1, _s1) = run_one(&c, &nm, &nt, &kn, deal_seed, 1);
                        if o1 < 0 {
                            fnd.lock().unwrap().push((seed, d, s0));
                        }
                    }
                });
            }
        });
        println!("\n==================== {} LOSS TRANSCRIPTS ====================", gname.to_uppercase());
        for (seed, d, s0) in found.lock().unwrap().iter().take(3) {
            println!("--- {gname} 0-2 PAIR (seed={seed} deal={d}) ---");
            println!("LEG 0:\n{s0}");
        }
    }
}
