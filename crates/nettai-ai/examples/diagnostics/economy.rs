//! Custom Screen & Economy diagnostics (EXE6, exact 8-tick controller):
//!   1. NaviCust / Patch Card BugFix clear vs clean control
//!   2. No-Answer LifeAura chip conservation
//!   3. Cross elemental counter-pick (AquaCross vs Elec / Heat)
//!   4. 0-Chip OK hand preservation
//!   5. Smart L Custom Screen open (2 HV chips vs empty hand)

use nettai_ai::net::Network;
use std::sync::Arc;

mod bugfix {
// Report-only diagnostic for own NaviCust / Patch Card bugs & BugFix usage.
// Measures on matched unseen EXE6 deals with BugFix dealt on Turn 1:
//   1. Bugged condition: active HP drain + step processing + buster blanks + emotion glitch
//   2. Clean control: zero active bugs on the exact same dealt hand
// Reports BugFix custom-screen pick rate and fight usage (fired within 240 ticks) separately.

use nettai_ai::net::Network;
use nettai_ai::observe::{AttackHistory, MatchMemory, Names, Observation, ObservationExtras, probe_custom_screen_buttons};
use nettai_ai::protocol::ButtonEffect;
use nettai_ai::search::{self, FightContext, FightHistory, ProtocolCache};
use nettai_ai::sim;
use nettai_battle::battle::mode;
use nettai_battle::custom::screen::{FORM_LIST_ENTRIES, Phase, SLOTS, SlotKind};
use nettai_battle::input::{Keys, CustomScreenChoice};
use nettai_battle::{Battle, PlayerTick};
use nettai_content_api::ChipHandle;
use nettai_netplay::rng::SplitMix64;
use std::sync::Arc;

fn find_chip_by_key(content: &nettai_battle::content::Content, needle: &str) -> Option<ChipHandle> {
    content
        .defs
        .chips
        .iter()
        .enumerate()
        .find(|(_, c)| c.key == needle)
        .map(|(i, _)| ChipHandle(i as u16))
}

fn eval_one(
    mut b: Battle,
    bugfix: ChipHandle,
    net: &Network,
    names: &Names,
    seed: u64,
) -> (bool, bool, bool) {
    let knobs = nettai_ai::search::SearchConfig::from_network(net, "hard").unwrap();
    let mut obs = Observation::new();
    let mut sc = net.scratch();
    let mut rng = SplitMix64::new(seed ^ 0xB06F_1001);
    let mut attack_log = AttackHistory::default();
    let mut mem = MatchMemory::default();
    let mut ring = FightHistory::new(knobs.delay, knobs.k);
    let mut my_inputs = [Keys::empty(); 64];
    let mut held_first = Keys::empty();
    let mut held_after = Keys::empty();
    let mut held_first_ticks = 0u8;
    let mut decision_age = 0u32;
    let mut cmd_queue: Vec<(Keys, u8)> = Vec::new();
    let mut cmd_dimmed_only = false;
    let mut pcache = ProtocolCache::default();
    let mut screen_decisions = 0u16;
    let mut refused_slots = 0u16;
    let mut refused_forms = 0u8;
    let mut button_effects = [ButtonEffect::None; SLOTS];
    let mut buttons_probed = false;
    let mut last_sent: Option<(CustomScreenChoice, u8, Option<nettai_content_api::FormHandle>, bool, u16)> = None;
    let mut picked_bugfix = false;
    let mut fired_bugfix = false;
    let mut bugs_cleared = false;
    let mut entered_fight = false;
    let mut fight_ticks = 0u32;
    let mut active_ticks = 0u32;
    let bugs_before = b.stats[0].bugs;

    for _ in 0..1600u32 {
        if b.round_end().is_some() || active_ticks >= 240 {
            break;
        }
        ring.banner(&b, 0, &rng, attack_log, mem);
        let mut ticks = [PlayerTick::default(); 2];
        if b.round.mode == mode::CUSTOM {
            if entered_fight {
                break;
            }
            if let Some(scr) = b.custom.sides[0].screen.filter(|s| s.phase == Phase::Choosing) {
                let cur_att = scr.slots.iter().enumerate().fold(0u16, |m, (i, sl)| if sl.attached.is_some() { m | (1 << i) } else { m });
                if let Some((prev, sel0, form0, trade0, att0)) = last_sent.take()
                    && scr.selected == sel0 && scr.form == form0 && scr.trade.is_some() == trade0 && cur_att == att0
                {
                    match prev {
                        CustomScreenChoice::Pick(sl) | CustomScreenChoice::Press(sl) if (sl as usize) < SLOTS => refused_slots |= 1 << sl,
                        CustomScreenChoice::ChooseForm(k) if (k as usize) < FORM_LIST_ENTRIES => refused_forms |= 1 << k,
                        _ => {}
                    }
                } else {
                    buttons_probed = false;
                }
                if !buttons_probed {
                    button_effects = probe_custom_screen_buttons(&b, 0);
                    buttons_probed = true;
                }
                let extra = ObservationExtras {
                    delay: knobs.delay,
                    log: attack_log,
                    refused_slots,
                    refused_forms,
                    screen_decisions,
                    only_ok: screen_decisions >= nettai_ai::search::SearchConfig::screen_decisions_of(net),
                    button_effects,
                    memory: mem,
                    ..ObservationExtras::default()
                };
                if let Some(dec) = search::decide_custom_screen(&b, 0, &extra, &knobs, 0.15, rng.next_u64(), names, net, &mut obs, &mut sc) {
                    ticks[0] = PlayerTick::default().with_choice(Some(dec.choice));
                    last_sent = Some((dec.choice, scr.selected, scr.form, scr.trade.is_some(), cur_att));
                    screen_decisions = screen_decisions.saturating_add(1);
                }
            }
            if b.custom.sides[1].screen.is_some_and(|s| s.phase == Phase::Choosing) {
                ticks[1] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
            }
        } else if sim::fight_runs(&b) {
            if !entered_fight {
                entered_fight = true;
                picked_bugfix = (0..b.hands[0].remaining() as usize)
                    .any(|i| b.hands[0].ids.get(b.hands[0].cursor as usize + i).and_then(|&o| o) == Some(bugfix));
            }
            let snap_b = sim::sanitize_battle(&b, 0, rng.next_u64());
            ring.record(fight_ticks, &snap_b, attack_log, mem);
            if fight_ticks.is_multiple_of(knobs.k.max(1))
                && let Some((snap_ft, snap, snap_log, snap_mem)) = ring.take(fight_ticks)
            {
                let mut past = Vec::new();
                for pft in snap_ft..fight_ticks {
                    past.push(my_inputs[(pft as usize) % 64]);
                }
                let ctx = FightContext {
                    snap,
                    side: 0,
                    past_inputs: past,
                    luck: rng.next_u64(),
                    knobs: knobs.clone(),
                    attack_log: snap_log,
                    enemy_stationary_ticks: 0,
                    own_stationary_ticks: 0,
                    memory: snap_mem,
                    protocol_cache: std::mem::take(&mut pcache),
                    search_temp: 0.15,
                    telemetry: None,
                };
                let dec = search::decide_fight(ctx, names, net, &mut obs, &mut sc);
                pcache = dec.protocol_cache;
                held_first = dec.first;
                held_after = dec.after;
                held_first_ticks = dec.first_ticks;
                decision_age = 0;
                if !dec.cmd_queue.is_empty() {
                    cmd_queue = dec.cmd_queue;
                    cmd_dimmed_only = dec.cmd_dimmed_only;
                }
            }
            let out = if !cmd_queue.is_empty() && (!cmd_dimmed_only || b.is_dimmed()) {
                let k0 = cmd_queue[0].0;
                if cmd_queue[0].1 <= 1 { cmd_queue.remove(0); } else { cmd_queue[0].1 -= 1; }
                k0
            } else if decision_age < held_first_ticks as u32 {
                held_first
            } else {
                held_after
            };
            my_inputs[(fight_ticks as usize) % 64] = out & !(Keys::L | Keys::R);
            ticks[0] = PlayerTick::buttons(out);
            decision_age += 1;
            fight_ticks += 1;
            if !b.is_dimmed() {
                active_ticks += 1;
            }
        }
        let prev_has = (0..b.hands[0].remaining() as usize)
            .any(|i| b.hands[0].ids.get(b.hands[0].cursor as usize + i).and_then(|&o| o) == Some(bugfix));
        if !sim::step_ticks(&mut b, ticks) {
            break;
        }
        attack_log.push(&b);
        mem.push(&b, 0);
        if entered_fight && prev_has {
            let still_has = (0..b.hands[0].remaining() as usize)
                .any(|i| b.hands[0].ids.get(b.hands[0].cursor as usize + i).and_then(|&o| o) == Some(bugfix));
            if !still_has {
                fired_bugfix = true;
            }
        }
        if entered_fight && b.stats[0].bugs != bugs_before {
            bugs_cleared = true;
        }
    }
    (picked_bugfix, fired_bugfix, bugs_cleared)
}

pub fn run(_path: &str, net: Arc<Network>) {
    let content = nettai_match::testing::exe6_content();
    let names = Names::of(&content);
    let bugfix = find_chip_by_key(&content, "bug_fix").expect("bug_fix chip in exe6");

    let mut n_pairs = 0u32;
    let (mut b_pick, mut b_fire, mut b_clear) = (0u32, 0u32, 0u32);
    let (mut c_pick, mut c_fire) = (0u32, 0u32);

    for seed in 88001u32..88081u32 {
        let m = nettai_match::pick::live(&content, "exe6", seed, None).unwrap();
        let mut base = nettai_match::Set::of(&content, &m, seed).start();
        for _ in 0..400 {
            if base.round.mode == mode::CUSTOM
                && base.custom.sides[0].screen.is_some_and(|s| s.phase == Phase::Choosing)
            {
                break;
            }
            if !sim::step_ticks(&mut base, [PlayerTick::default(); 2]) {
                break;
            }
        }
        let Some(scr) = base.custom.sides[0].screen.filter(|s| s.phase == Phase::Choosing) else { continue };
        // Place BugFix * into the first selectable chip slot cleanly on both matched copies
        let Some(target_sl) = (0..SLOTS).find(|&i| matches!(scr.slots[i].kind, SlotKind::Chip { .. })) else { continue };
        if let SlotKind::Chip { index, .. } = scr.slots[target_sl].kind {
            if let Some(fc) = base.custom.sides[0].folder.chips.get_mut(index as usize).and_then(|o| o.as_mut()) {
                fc.id = bugfix;
                fc.code = nettai_battle::content::ChipCode::ASTERISK;
            } else {
                continue;
            }
        } else {
            continue;
        }

        let mut clean = base.clone();
        clean.stats[0].bugs = Default::default();
        clean.stats[0].bugs.panel_trail_kind = 0xFF;
        clean.consoles[0].emotion_window_glitch = false;
        clean.consoles[0].emotion_window.glitch = false;

        let mut bugged = clean.clone();
        bugged.stats[0].bugs.hp_drain = 4;
        bugged.stats[0].bugs.custom_drain = 3;
        bugged.stats[0].bugs.buster_blanks = 8;
        bugged.stats[0].bugs.processing = 1;
        bugged.consoles[0].emotion_window_glitch = true;
        bugged.consoles[0].emotion_window.glitch = true;

        let (bp, bf, bc) = eval_one(bugged, bugfix, &net, &names, seed as u64);
        let (cp, cf, _) = eval_one(clean, bugfix, &net, &names, seed as u64);
        n_pairs += 1;
        b_pick += bp as u32;
        b_fire += bf as u32;
        b_clear += bc as u32;
        c_pick += cp as u32;
        c_fire += cf as u32;
    }

    println!("BugFix diagnostic ({n_pairs} matched EXE6 deals, exact 8-tick controller):");
    println!(
        "  BUGGED (hp_drain=4, custom_drain=3, blanks=8, step_bug=1, glitch=true): picked={b_pick}/{n_pairs} ({:.1}%), fired={b_fire}/{n_pairs} ({:.1}%), cleared={b_clear}/{n_pairs} ({:.1}%)",
        100.0 * b_pick as f64 / n_pairs.max(1) as f64,
        100.0 * b_fire as f64 / n_pairs.max(1) as f64,
        100.0 * b_clear as f64 / n_pairs.max(1) as f64,
    );
    println!(
        "  CLEAN  (zero bugs, identical dealt hand):                               picked={c_pick}/{n_pairs} ({:.1}%), fired={c_fire}/{n_pairs} ({:.1}%)",
        100.0 * c_pick as f64 / n_pairs.max(1) as f64,
        100.0 * c_fire as f64 / n_pairs.max(1) as f64,
    );
}
}

pub fn run(path: &str, net: Arc<Network>) {
    bugfix::run(path, Arc::clone(&net));
    super::baiting::run_economy(path, net);
}
