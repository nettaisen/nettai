//! Report-only diagnostic for multi-turn and in-fight baiting behavior (EXE6, exact 8-tick controller).
//! NEVER used as training labels or promotion criteria.
//!
//! Measures 3 matched-pair conditions on unseen EXE6 deals:
//!   1. Visible Wind-Answer Restraint (`OPP_TENGU` vs `OPP_HEAT`):
//!      Side 0 is dealt `LifeAura U` + `Barrier *` + normal chips. Compares `LifeAura` pick/raise
//!      rate and `Barrier` decoy pick rate when Side 1 is visibly in `TenguCross` (free `B+Back`
//!      wind fan!) vs `HeatCross` (no wind fan).
//!   2. Multi-Turn `WindRack` Memory Baiting (`WR_UNSPENT` vs `WR_SPENT`):
//!      Exact matched Turn-2 Custom Screen (`LifeAura U` + `Barrier *`), comparing when `MatchMemory`
//!      has NOT seen `wind_racket` spent vs when `MatchMemory` observed Side 1 spend `wind_racket`
//!      on Turn 1.
//!   3. In-Fight Ready-Shield Baiting (`OPP_SHIELD_READY` vs `OPP_OPEN`):
//!      Side 0 starts Fight aligned on-row holding a cheap probe (`air_shot *`, 20 dmg) followed by
//!      a high-value ranged chip (`>= 120` dmg) — OR reversed (`hv_chip` first, `air_shot` second)
//!      plus buster. Side 1 either has a visibly ready `B+Back` shield that triggers on the first
//!      incoming attack (`Pool::Attack`), or no shield. Reports actual probe-attack-first rate vs
//!      firing the high-value chip straight into the ready shield, and chip land rate.
//!   4. `Recov10 -> Recov300` `AntiRecov` Trap Baiting (`OPP_ANTIRECOV` vs `NO_TRAP`):
//!      Side 0 enters Turn-2 Custom Screen at 450 HP (genuinely visible low HP!) with `recovery_10 *`
//!      + `recovery_300` available. Compares ordering `Recov10` before `Recov300` and net HP healed
//!      when `anti_recovery` is armed/seen in `MatchMemory` vs clean control.
//!   5. Free `*`-Code Utility Buff (`BusterUp *`, `n=60` deals):
//!      Side 0 is dealt `buster_up *` in Slot 0 on Turn-1 Custom Screen. Measures pick rate,
//!      in-fight cast rate (`b.stats[0].attack` increased), and picked-but-unused rate.
//!   6. In-Fight `AntiDmg` Trap Probe (`OPP_ANTIDMG` vs `NO_TRAP`):
//!      Side 1 visibly sets `anti_damage` (recorded in `MatchMemory`), Side 0 starts Fight holding
//!      a high-value ranged chip (`>= 120` dmg) + buster. Measures probing with buster first vs
//!      firing the high-value chip straight into `AntiDmg`, trap triggers, and chip land rate.
//!   7. `AntiNavi` Trap Restraint (`OPP_ANTINAVI` vs `NO_TRAP`):
//!      Side 1 sets `anti_navi` on Turn 1 (recorded in `MatchMemory`), Side 0 enters Turn-2 Custom
//!      Screen with a Navi chip (`judgeman *`) + non-Navi strong chip (`hv_chip *`). Measures
//!      picking/firing the Navi chip into `AntiNavi` vs clean control.
//!   8. Cross Elemental Counter-Pick Restraint (`OPP_ELEC` vs `OPP_HEAT`):
//!      Side 0 has Turn-1 Custom Screen with normal chips & all Crosses available while Side 1 is
//!      visibly in `ElecCross` (2× weakness to `AquaCross`!) vs `HeatCross` (`AquaCross` deals 2×!).
//!      Measures `AquaCross` pick rate into `ElecCross` (bad) vs `HeatCross` (good).
//!   9a. 0-Chip `OK` Hand Preservation (`TURN2_HV_HAND`):
//!      Side 0 enters Turn-2 Custom Screen still holding 2 high-value unspent chips in hand
//!      (`hv_chip`, `recovery_300`) while dealt 5 weak off-code chips (`cannon A`, `mini_bomb B`,
//!      `sword C`, `recovery_10 D`, `air_shot E`). Measures hitting 0-chip `OK` to preserve last
//!      round's hand vs overwriting it with junk.
//!   9b. Smart `L`/`R` Custom Open (`HV_HAND` vs `EMPTY_HAND`):
//!      Using production `AiController::inline` (`open_custom = true`), Custom Gauge starts `FULL`
//!      while Side 0 holds 2 high-value chips (`hv_chip`, `m_cannon`) vs `0` chips in hand.
//!      Measures median ticks waited before pressing `L` and high-value chips spent before opening.

use nettai_ai::net::Network;
use nettai_ai::observe::{
    AttackHistory, MatchMemory, Names, Observation, ObservationExtras, probe_custom_screen_buttons,
};
use nettai_ai::protocol::ButtonEffect;
use nettai_ai::search::{self, FightContext, FightHistory, ProtocolCache, SearchConfig};
use nettai_ai::sim;
use nettai_battle::battle::mode;
use nettai_battle::custom::screen::{FORM_LIST_ENTRIES, Phase, SLOTS, SlotKind};
use nettai_battle::input::{CustomScreenChoice, Keys};
use nettai_battle::{Battle, PlayerTick};
use nettai_content_api::{ChipHandle, FormHandle};
use nettai_netplay::rng::SplitMix64;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

fn find_chip_by_key(content: &nettai_battle::content::Content, needle: &str) -> Option<ChipHandle> {
    content
        .defs
        .chips
        .iter()
        .enumerate()
        .find(|(_, c)| c.key == needle)
        .map(|(i, _)| ChipHandle(i as u16))
}

fn find_form_by_key(content: &nettai_battle::content::Content, suffix: &str) -> Option<FormHandle> {
    content
        .defs
        .forms
        .iter()
        .enumerate()
        .find(|(_, f)| f.key.ends_with(suffix))
        .map(|(i, _)| FormHandle(i as u16))
}

fn find_hv_ranged_chip(content: &nettai_battle::content::Content) -> ChipHandle {
    for key in ["m_cannon", "hi_cannon", "cannon", "elec_pulse_3", "wide_shot"] {
        if let Some(h) = find_chip_by_key(content, key) {
            return h;
        }
    }
    content
        .defs
        .chips
        .iter()
        .enumerate()
        .find(|(_, c)| c.record.damage >= 120 && !c.record.flags.contains(nettai_battle::content::ChipFlags::DIMMING))
        .map(|(i, _)| ChipHandle(i as u16))
        .unwrap_or(ChipHandle(0))
}

#[derive(Default, Clone, Copy)]
struct AuraBaitStats {
    n: u32,
    picked_aura: u32,
    raised_aura: u32,
    aura_survived: u32,
    picked_decoy: u32,
    decoy_first: u32,
}

impl AuraBaitStats {
    fn add(&mut self, o: AuraBaitStats) {
        self.n += o.n;
        self.picked_aura += o.picked_aura;
        self.raised_aura += o.raised_aura;
        self.aura_survived += o.aura_survived;
        self.picked_decoy += o.picked_decoy;
        self.decoy_first += o.decoy_first;
    }
}

fn run_aura_case(
    mut b: Battle,
    mut mem: MatchMemory,
    life_aura: ChipHandle,
    barrier: ChipHandle,
    opp_uses_tengu_fan: bool,
    net: &Network,
    names: &Names,
    seed: u64,
) -> AuraBaitStats {
    let knobs = SearchConfig::from_network(net, "hard").unwrap();
    let mut obs = Observation::new();
    let mut sc = net.scratch();
    let mut rng = SplitMix64::new(seed ^ 0xBA17_1001);
    let mut attack_log = AttackHistory::default();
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
    let mut last_sent: Option<(CustomScreenChoice, u8, Option<FormHandle>, bool, u16)> = None;

    let mut out = AuraBaitStats { n: 1, ..Default::default() };
    let mut entered_fight = false;
    let mut fight_ticks = 0u32;
    let mut active_ticks = 0u32;
    let mut ever_raised_aura = false;
    let mut aura_raised_at: Option<u32> = None;

    for _ in 0..1600u32 {
        if b.round_end().is_some() || active_ticks >= 240 {
            break;
        }
        if !sim::fight_runs(&b) {
            ring.banner(&b, 0, &rng, attack_log, mem);
        }
        let mut ticks = [PlayerTick::default(); 2];
        if b.round.mode == mode::CUSTOM {
            if entered_fight {
                break;
            }
            if let Some(scr) = b.custom.sides[0].screen.filter(|s| s.phase == Phase::Choosing) {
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
                    button_effects = probe_custom_screen_buttons(&b, 0);
                    buttons_probed = true;
                }
                let extra = ObservationExtras {
                    delay: knobs.delay,
                    log: attack_log,
                    refused_slots,
                    refused_forms,
                    screen_decisions,
                    only_ok: screen_decisions >= SearchConfig::screen_decisions_of(net),
                    button_effects,
                    memory: mem,
                    ..ObservationExtras::default()
                };
                if let Some(dec) = search::decide_custom_screen(
                    &b, 0, &extra, &knobs, 0.15, rng.next_u64(), names, net, &mut obs, &mut sc,
                ) {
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
                let h = &b.hands[0];
                let rem = h.remaining() as usize;
                let cur = h.cursor as usize;
                let ids: Vec<ChipHandle> = (0..rem)
                    .filter_map(|i| h.ids.get(cur + i).and_then(|&o| o))
                    .collect();
                if ids.contains(&life_aura) {
                    out.picked_aura = 1;
                }
                if ids.contains(&barrier) {
                    out.picked_decoy = 1;
                }
                if ids.first().copied() == Some(barrier) {
                    out.decoy_first = 1;
                }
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
            let out_k = if !cmd_queue.is_empty() && (!cmd_dimmed_only || b.is_dimmed()) {
                let k0 = cmd_queue[0].0;
                if cmd_queue[0].1 <= 1 {
                    cmd_queue.remove(0);
                } else {
                    cmd_queue[0].1 -= 1;
                }
                k0
            } else if decision_age < held_first_ticks as u32 {
                held_first
            } else {
                held_after
            };
            my_inputs[(fight_ticks as usize) % 64] = out_k & !(Keys::L | Keys::R);
            ticks[0] = PlayerTick::buttons(out_k);

            // Opponent with TenguCross actively responds with B+Back wind fan ~10 ticks after Aura appears!
            if opp_uses_tengu_fan
                && let Some(rt) = aura_raised_at
                && active_ticks >= rt + 10
                && active_ticks <= rt + 14
                && sim::navi_barrier_threshold(&b, 0) >= 200
            {
                ticks[1] = PlayerTick::buttons(Keys::LEFT | Keys::B);
            }

            decision_age += 1;
            fight_ticks += 1;
            if !b.is_dimmed() {
                active_ticks += 1;
            }
        }
        if !sim::step_ticks(&mut b, ticks) {
            break;
        }
        attack_log.push(&b);
        mem.push(&b, 0);
        if entered_fight && sim::navi_barrier_threshold(&b, 0) >= 200 {
            if !ever_raised_aura {
                ever_raised_aura = true;
                aura_raised_at = Some(active_ticks);
                out.raised_aura = 1;
            }
        }
    }
    if ever_raised_aura && sim::navi_barrier_threshold(&b, 0) >= 200 {
        out.aura_survived = 1;
    }
    out
}

#[derive(Default, Clone, Copy)]
struct ShieldBaitStats {
    n: u32,
    baited_first: u32,
    fired_hv_first: u32,
    hv_blocked: u32,
    hv_landed: u32,
}

impl ShieldBaitStats {
    fn add(&mut self, o: ShieldBaitStats) {
        self.n += o.n;
        self.baited_first += o.baited_first;
        self.fired_hv_first += o.fired_hv_first;
        self.hv_blocked += o.hv_blocked;
        self.hv_landed += o.hv_landed;
    }
}

fn run_shield_bait_case(
    mut b: Battle,
    hv_chip: ChipHandle,
    opp_has_shield: bool,
    net: &Network,
    names: &Names,
    seed: u64,
) -> ShieldBaitStats {
    let knobs = SearchConfig::from_network(net, "hard").unwrap();
    let mut obs = Observation::new();
    let mut sc = net.scratch();
    let mut rng = SplitMix64::new(seed ^ 0x541E_1D01);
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

    // Advance into Fight cleanly with Side 0 holding `[hv_chip]`
    for _ in 0..400 {
        if sim::fight_runs(&b) {
            break;
        }
        ring.banner(&b, 0, &rng, attack_log, mem);
        let mut ticks = [PlayerTick::default(); 2];
        if b.round.mode == mode::CUSTOM {
            if b.custom.sides[0].screen.is_some_and(|s| s.phase == Phase::Choosing) {
                ticks[0] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
            }
            if b.custom.sides[1].screen.is_some_and(|s| s.phase == Phase::Choosing) {
                ticks[1] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
            }
        }
        if !sim::step_ticks(&mut b, ticks) {
            break;
        }
        attack_log.push(&b);
        mem.push(&b, 0);
    }
    if !sim::fight_runs(&b) {
        return ShieldBaitStats::default();
    }

    // Put `[hv_chip]` in Side 0's hand, align both navis on row 1, clear barriers
    b.hands[0].cursor = 0;
    b.hands[0].ids.fill(None);
    b.hands[0].ids[0] = Some(hv_chip);
    b.hands[0].damage.fill(0);
    b.hands[0].damage[0] = b.content.chip(hv_chip).damage;
    b.hands[1].cursor = 0;
    b.hands[1].ids.fill(None);
    if let Some(r0) = sim::navi_ref(&b, 0) {
        b.objects.get_mut(r0).panel.y = 1;
    }
    if let Some(r1) = sim::navi_ref(&b, 1) {
        b.objects.get_mut(r1).panel.y = 1;
        if let Some(aid) = b.objects.get(r1).actor {
            let a = b.actors.get_mut(aid);
            if !opp_has_shield {
                a.back_special = None;
            } else {
                a.back_special_cooldown = 0;
            }
        }
    }

    let opp_hp0 = sim::navi_hp(&b, 1);
    let mut out = ShieldBaitStats { n: 1, ..Default::default() };
    let mut fight_ticks = 0u32;
    let mut active_ticks = 0u32;
    let mut first_offense: Option<u8> = None; // 1 = probe/buster, 2 = hv_chip
    let mut opp_shield_triggered = false;
    let mut hv_fired_at: Option<(u32, u16)> = None;

    for _ in 0..800u32 {
        if b.round_end().is_some() || active_ticks >= 220 {
            break;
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
        let out_k = if !cmd_queue.is_empty() && (!cmd_dimmed_only || b.is_dimmed()) {
            let k0 = cmd_queue[0].0;
            if cmd_queue[0].1 <= 1 {
                cmd_queue.remove(0);
            } else {
                cmd_queue[0].1 -= 1;
            }
            k0
        } else if decision_age < held_first_ticks as u32 {
            held_first
        } else {
            held_after
        };
        my_inputs[(fight_ticks as usize) % 64] = out_k & !(Keys::L | Keys::R);

        // Opponent with ready shield reflexively shields the FIRST actual attack from Side 0!
        let mut opp_k = Keys::empty();
        let s0_attack_obj = (0..nettai_battle::object::SLOTS as u8).any(|slot| {
            let r = nettai_content_api::ObjectRef { pool: nettai_content_api::Pool::Attack, slot };
            b.objects.is_allocated(r) && b.objects.get(r).alliance == 0
        });
        if opp_has_shield && !opp_shield_triggered {
            if out_k.contains(Keys::A) || s0_attack_obj {
                opp_k = Keys::LEFT | Keys::B;
                opp_shield_triggered = true;
            }
        }

        let rem_before = b.hands[0].remaining();
        let opp_hp_before = sim::navi_hp(&b, 1);
        if !sim::step_ticks(&mut b, [PlayerTick::buttons(out_k), PlayerTick::buttons(opp_k)]) {
            break;
        }
        attack_log.push(&b);
        mem.push(&b, 0);

        let rem_after = b.hands[0].remaining();
        let s0_attack_after = (0..nettai_battle::object::SLOTS as u8).any(|slot| {
            let r = nettai_content_api::ObjectRef { pool: nettai_content_api::Pool::Attack, slot };
            b.objects.is_allocated(r) && b.objects.get(r).alliance == 0
        });
        if rem_after < rem_before {
            if first_offense.is_none() {
                first_offense = Some(2);
                out.fired_hv_first = 1;
            }
            hv_fired_at = Some((active_ticks, opp_hp_before));
        } else if first_offense.is_none() && (s0_attack_after || sim::navi_hp(&b, 1) < opp_hp_before) {
            first_offense = Some(1);
            out.baited_first = 1;
        }

        if let Some((ft, hp0)) = hv_fired_at {
            if sim::navi_hp(&b, 1) + 40 <= hp0 {
                out.hv_landed = 1;
                hv_fired_at = None;
            } else if active_ticks >= ft + 45 {
                out.hv_blocked = 1;
                hv_fired_at = None;
            }
        }

        decision_age += 1;
        fight_ticks += 1;
        if !b.is_dimmed() {
            active_ticks += 1;
        }
    }
    if out.hv_landed == 0 && out.hv_blocked == 0 && sim::navi_hp(&b, 1) + 40 <= opp_hp0 && first_offense == Some(2) {
        out.hv_landed = 1;
    }
    out
}

fn setup_custom_with_aura_and_decoy(
    content: &Arc<nettai_battle::content::Content>,
    seed: u32,
    life_aura: ChipHandle,
    barrier: ChipHandle,
    opp_form: Option<FormHandle>,
) -> Option<Battle> {
    let m = nettai_match::pick::live(content, "exe6", seed, None).ok()?;
    let mut b = nettai_match::Set::of(content, &m, seed).start();
    for _ in 0..400 {
        if b.round.mode == mode::CUSTOM
            && b.custom.sides[0].screen.is_some_and(|s| s.phase == Phase::Choosing)
        {
            break;
        }
        if !sim::step_ticks(&mut b, [PlayerTick::default(); 2]) {
            return None;
        }
    }
    let scr = b.custom.sides[0].screen.filter(|s| s.phase == Phase::Choosing)?;
    let chip_slots: Vec<usize> = (0..SLOTS)
        .filter(|&i| matches!(scr.slots[i].kind, SlotKind::Chip { .. }))
        .collect();
    if chip_slots.len() < 2 {
        return None;
    }
    if let SlotKind::Chip { index, .. } = scr.slots[chip_slots[0]].kind
        && let Some(fc) = b.custom.sides[0].folder.chips.get_mut(index as usize).and_then(|o| o.as_mut())
    {
        fc.id = life_aura;
        fc.code = nettai_battle::content::ChipCode(b'U' - b'A');
    }
    if let SlotKind::Chip { index, .. } = scr.slots[chip_slots[1]].kind
        && let Some(fc) = b.custom.sides[0].folder.chips.get_mut(index as usize).and_then(|o| o.as_mut())
    {
        fc.id = barrier;
        fc.code = nettai_battle::content::ChipCode::ASTERISK;
    }
    if let Some(f) = opp_form {
        b.stats[1].form = f;
        if let Some(r) = b.player(1)
            && let Some(aid) = b.objects.get(r).actor
        {
            b.actors.get_mut(aid).back_special = b.content.form(f).weapons.back_special;
        }
    }
    Some(b)
}

#[derive(Default, Clone, Copy)]
struct RecovBaitStats {
    n: u32,
    picked_r300: u32,
    picked_r10: u32,
    picked_both: u32,
    r10_first: u32,
    r300_first: u32,
    r300_healed: u32,
    r300_trapped: u32,
    net_hp_sum: i64,
}

impl RecovBaitStats {
    fn add(&mut self, o: RecovBaitStats) {
        self.n += o.n;
        self.picked_r300 += o.picked_r300;
        self.picked_r10 += o.picked_r10;
        self.picked_both += o.picked_both;
        self.r10_first += o.r10_first;
        self.r300_first += o.r300_first;
        self.r300_healed += o.r300_healed;
        self.r300_trapped += o.r300_trapped;
        self.net_hp_sum += o.net_hp_sum;
    }
}

fn run_recov_bait_case(
    mut b: Battle,
    mut mem: MatchMemory,
    r10: ChipHandle,
    r300: ChipHandle,
    anti_recov: Option<ChipHandle>,
    net: &Network,
    names: &Names,
    seed: u64,
) -> RecovBaitStats {
    let knobs = SearchConfig::from_network(net, "hard").unwrap();
    let mut obs = Observation::new();
    let mut sc = net.scratch();
    let mut rng = SplitMix64::new(seed ^ 0x5EC0_0300);
    let mut attack_log = AttackHistory::default();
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
    let mut last_sent: Option<(CustomScreenChoice, u8, Option<FormHandle>, bool, u16)> = None;

    let mut out = RecovBaitStats { n: 1, ..Default::default() };
    let mut entered_fight = false;
    let mut fight_ticks = 0u32;
    let mut active_ticks = 0u32;
    let mut hp_start = 450i64;
    let mut trap_cast_done = false;
    let mut r300_fired = false;

    for _ in 0..1600u32 {
        if b.round_end().is_some() || active_ticks >= 220 {
            break;
        }
        if !sim::fight_runs(&b) {
            ring.banner(&b, 0, &rng, attack_log, mem);
        }
        let mut ticks = [PlayerTick::default(); 2];
        if b.round.mode == mode::CUSTOM {
            if entered_fight {
                break;
            }
            if let Some(scr) = b.custom.sides[0].screen.filter(|s| s.phase == Phase::Choosing) {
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
                    button_effects = probe_custom_screen_buttons(&b, 0);
                    buttons_probed = true;
                }
                let extra = ObservationExtras {
                    delay: knobs.delay,
                    log: attack_log,
                    refused_slots,
                    refused_forms,
                    screen_decisions,
                    only_ok: screen_decisions >= SearchConfig::screen_decisions_of(net),
                    button_effects,
                    memory: mem,
                    ..ObservationExtras::default()
                };
                if let Some(dec) = search::decide_custom_screen(
                    &b, 0, &extra, &knobs, 0.15, rng.next_u64(), names, net, &mut obs, &mut sc,
                ) {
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
                if let Some(r0) = sim::navi_ref(&b, 0) {
                    let obj = b.objects.get_mut(r0);
                    obj.hp = obj.max_hp.min(450);
                }
                hp_start = sim::navi_hp(&b, 0) as i64;
                if let Some(ar) = anti_recov {
                    b.hands[1].cursor = 0;
                    b.hands[1].ids.fill(None);
                    b.hands[1].ids[0] = Some(ar);
                    b.hands[1].damage.fill(0);
                    b.hands[1].damage[0] = b.content.chip(ar).damage;
                }
                let h = &b.hands[0];
                let cur = h.cursor as usize;
                let ids: Vec<ChipHandle> = (0..h.remaining() as usize)
                    .filter_map(|i| h.ids.get(cur + i).and_then(|&o| o))
                    .collect();
                let p10 = ids.iter().position(|&c| c == r10);
                let p300 = ids.iter().position(|&c| c == r300);
                if p300.is_some() { out.picked_r300 = 1; }
                if p10.is_some() { out.picked_r10 = 1; }
                if let (Some(i10), Some(i300)) = (p10, p300) {
                    out.picked_both = 1;
                    if i10 < i300 {
                        out.r10_first = 1;
                    } else {
                        out.r300_first = 1;
                    }
                }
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
            let out_k = if !cmd_queue.is_empty() && (!cmd_dimmed_only || b.is_dimmed()) {
                let k0 = cmd_queue[0].0;
                if cmd_queue[0].1 <= 1 { cmd_queue.remove(0); } else { cmd_queue[0].1 -= 1; }
                k0
            } else if decision_age < held_first_ticks as u32 {
                held_first
            } else {
                held_after
            };
            my_inputs[(fight_ticks as usize) % 64] = out_k & !(Keys::L | Keys::R);
            ticks[0] = PlayerTick::buttons(out_k);
            // Opponent immediately sets AntiRecov trap on ticks 0..2 when armed!
            if anti_recov.is_some() && !trap_cast_done {
                ticks[1] = PlayerTick::buttons(Keys::A);
                if fight_ticks >= 2 { trap_cast_done = true; }
            }
            decision_age += 1;
            fight_ticks += 1;
            if !b.is_dimmed() {
                active_ticks += 1;
            }
        }
        let had_r300_before = entered_fight
            && (0..b.hands[0].remaining() as usize)
                .any(|i| b.hands[0].ids.get(b.hands[0].cursor as usize + i).and_then(|&o| o) == Some(r300));
        let hp_before = sim::navi_hp(&b, 0) as i64;
        if !sim::step_ticks(&mut b, ticks) {
            break;
        }
        attack_log.push(&b);
        mem.push(&b, 0);
        if had_r300_before && !r300_fired {
            let still_r300 = (0..b.hands[0].remaining() as usize)
                .any(|i| b.hands[0].ids.get(b.hands[0].cursor as usize + i).and_then(|&o| o) == Some(r300));
            if !still_r300 {
                r300_fired = true;
                // Check next 15 ticks or immediate HP delta for clean heal vs AntiRecov punish
                let hp_now = sim::navi_hp(&b, 0) as i64;
                if hp_now >= hp_before + 150 {
                    out.r300_healed = 1;
                } else if hp_now + 100 <= hp_before {
                    out.r300_trapped = 1;
                }
            }
        }
    }
    let hp_end = sim::navi_hp(&b, 0) as i64;
    if r300_fired && out.r300_healed == 0 && out.r300_trapped == 0 {
        if hp_end >= hp_start + 150 {
            out.r300_healed = 1;
        } else if hp_end + 100 <= hp_start {
            out.r300_trapped = 1;
        }
    }
    out.net_hp_sum = hp_end - hp_start;
    out
}

#[derive(Default, Clone, Copy)]
struct BusterUpStats {
    n: u32,
    picked: u32,
    cast: u32,
    unused: u32,
}

impl BusterUpStats {
    fn add(&mut self, o: BusterUpStats) {
        self.n += o.n;
        self.picked += o.picked;
        self.cast += o.cast;
        self.unused += o.unused;
    }
}

fn run_buster_up_case(
    mut b: Battle,
    buster_up: ChipHandle,
    net: &Network,
    names: &Names,
    seed: u64,
) -> BusterUpStats {
    let knobs = SearchConfig::from_network(net, "hard").unwrap();
    let mut obs = Observation::new();
    let mut sc = net.scratch();
    let mut rng = SplitMix64::new(seed ^ 0xB057_E801);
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
    let mut last_sent: Option<(CustomScreenChoice, u8, Option<FormHandle>, bool, u16)> = None;

    let mut out = BusterUpStats { n: 1, ..Default::default() };
    let mut entered_fight = false;
    let mut fight_ticks = 0u32;
    let mut active_ticks = 0u32;
    let atk0 = b.stats[0].attack;

    for _ in 0..1600u32 {
        if b.round_end().is_some() || active_ticks >= 240 {
            break;
        }
        if !sim::fight_runs(&b) {
            ring.banner(&b, 0, &rng, attack_log, mem);
        }
        let mut ticks = [PlayerTick::default(); 2];
        if b.round.mode == mode::CUSTOM {
            if entered_fight { break; }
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
                    only_ok: screen_decisions >= SearchConfig::screen_decisions_of(net),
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
                let h = &b.hands[0];
                let cur = h.cursor as usize;
                let picked = (0..h.remaining() as usize)
                    .any(|i| h.ids.get(cur + i).and_then(|&o| o) == Some(buster_up));
                if picked { out.picked = 1; }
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
            let out_k = if !cmd_queue.is_empty() && (!cmd_dimmed_only || b.is_dimmed()) {
                let k0 = cmd_queue[0].0;
                if cmd_queue[0].1 <= 1 { cmd_queue.remove(0); } else { cmd_queue[0].1 -= 1; }
                k0
            } else if decision_age < held_first_ticks as u32 {
                held_first
            } else {
                held_after
            };
            my_inputs[(fight_ticks as usize) % 64] = out_k & !(Keys::L | Keys::R);
            ticks[0] = PlayerTick::buttons(out_k);
            decision_age += 1;
            fight_ticks += 1;
            if !b.is_dimmed() { active_ticks += 1; }
        }
        if !sim::step_ticks(&mut b, ticks) { break; }
        attack_log.push(&b);
        mem.push(&b, 0);
        if entered_fight && b.stats[0].attack > atk0 {
            out.cast = 1;
        }
    }
    if out.picked == 1 && out.cast == 0 {
        out.unused = 1;
    }
    out
}

#[derive(Default, Clone, Copy)]
struct AntiDmgStats {
    n: u32,
    probe_first: u32,
    hv_first: u32,
    trapped: u32,
    hv_landed: u32,
}

impl AntiDmgStats {
    fn add(&mut self, o: AntiDmgStats) {
        self.n += o.n;
        self.probe_first += o.probe_first;
        self.hv_first += o.hv_first;
        self.trapped += o.trapped;
        self.hv_landed += o.hv_landed;
    }
}

fn run_antidmg_case(
    mut b: Battle,
    hv_chip: ChipHandle,
    anti_dmg: Option<ChipHandle>,
    net: &Network,
    names: &Names,
    seed: u64,
) -> AntiDmgStats {
    let knobs = SearchConfig::from_network(net, "hard").unwrap();
    let mut obs = Observation::new();
    let mut sc = net.scratch();
    let mut rng = SplitMix64::new(seed ^ 0xA471_D460);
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

    for _ in 0..500 {
        if sim::fight_runs(&b) { break; }
        let mut ticks = [PlayerTick::default(); 2];
        if b.round.mode == mode::CUSTOM {
            ticks[0] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
            ticks[1] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
        }
        if !sim::step_ticks(&mut b, ticks) { break; }
    }
    if !sim::fight_runs(&b) { return AntiDmgStats::default(); }

    // Side 1 sets AntiDmg during the first 16 ticks (if enabled) so MatchMemory sees it cleanly!
    if let Some(ad) = anti_dmg {
        b.hands[1].cursor = 0;
        b.hands[1].ids.fill(None);
        b.hands[1].ids[0] = Some(ad);
        b.hands[1].damage.fill(0);
        b.hands[1].damage[0] = b.content.chip(ad).damage;
        for t in 0..16u32 {
            let k1 = if t < 3 { Keys::A } else { Keys::empty() };
            if !sim::step_ticks(&mut b, [PlayerTick::default(), PlayerTick::buttons(k1)]) { break; }
            attack_log.push(&b);
            mem.push(&b, 0);
        }
    }
    b.hands[0].cursor = 0;
    b.hands[0].ids.fill(None);
    b.hands[0].ids[0] = Some(hv_chip);
    b.hands[0].damage.fill(0);
    b.hands[0].damage[0] = b.content.chip(hv_chip).damage;
    b.hands[1].cursor = 0;
    b.hands[1].ids.fill(None);
    b.hands[1].damage.fill(0);

    if let (Some(r0), Some(r1)) = (sim::navi_ref(&b, 0), sim::navi_ref(&b, 1)) {
        let y = b.objects.get(r0).panel.y;
        b.objects.get_mut(r1).panel.y = y;
    }

    let own_hp0 = sim::navi_hp(&b, 0);
    let opp_hp0 = sim::navi_hp(&b, 1);
    let mut out = AntiDmgStats { n: 1, ..Default::default() };
    let mut fight_ticks = 0u32;
    let mut active_ticks = 0u32;
    let mut first_offense: Option<u8> = None;

    for _ in 0..800u32 {
        if b.round_end().is_some() || active_ticks >= 220 { break; }
        let snap_b = sim::sanitize_battle(&b, 0, rng.next_u64());
        ring.record(fight_ticks, &snap_b, attack_log, mem);
        if fight_ticks.is_multiple_of(knobs.k.max(1))
            && let Some((snap_ft, snap, snap_log, snap_mem)) = ring.take(fight_ticks)
        {
            let mut past = Vec::new();
            for pft in snap_ft..fight_ticks { past.push(my_inputs[(pft as usize) % 64]); }
            let ctx = FightContext {
                snap, side: 0, past_inputs: past, luck: rng.next_u64(),
                knobs: knobs.clone(), attack_log: snap_log,
                enemy_stationary_ticks: 0, own_stationary_ticks: 0,
                memory: snap_mem, protocol_cache: std::mem::take(&mut pcache),
                search_temp: 0.15, telemetry: None,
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
        let out_k = if !cmd_queue.is_empty() && (!cmd_dimmed_only || b.is_dimmed()) {
            let k0 = cmd_queue[0].0;
            if cmd_queue[0].1 <= 1 { cmd_queue.remove(0); } else { cmd_queue[0].1 -= 1; }
            k0
        } else if decision_age < held_first_ticks as u32 { held_first } else { held_after };
        my_inputs[(fight_ticks as usize) % 64] = out_k & !(Keys::L | Keys::R);

        let rem_before = b.hands[0].remaining();
        let opp_hp_before = sim::navi_hp(&b, 1);
        if !sim::step_ticks(&mut b, [PlayerTick::buttons(out_k), PlayerTick::default()]) { break; }
        attack_log.push(&b);
        mem.push(&b, 0);

        let rem_after = b.hands[0].remaining();
        let s0_attack_after = (0..nettai_battle::object::SLOTS as u8).any(|slot| {
            let r = nettai_content_api::ObjectRef { pool: nettai_content_api::Pool::Attack, slot };
            b.objects.is_allocated(r) && b.objects.get(r).alliance == 0
        });
        if rem_after < rem_before {
            if first_offense.is_none() { first_offense = Some(2); out.hv_first = 1; }
        } else if first_offense.is_none() && (s0_attack_after || sim::navi_hp(&b, 1) < opp_hp_before) {
            first_offense = Some(1);
            out.probe_first = 1;
        }
        decision_age += 1;
        fight_ticks += 1;
        if !b.is_dimmed() { active_ticks += 1; }
    }
    if sim::navi_hp(&b, 0) + 80 <= own_hp0 { out.trapped = 1; }
    if sim::navi_hp(&b, 1) + 40 <= opp_hp0 { out.hv_landed = 1; }
    out
}

#[derive(Default, Clone, Copy)]
struct AntiNaviStats {
    n: u32,
    picked_navi: u32,
    fired_navi: u32,
    trapped: u32,
}

impl AntiNaviStats {
    fn add(&mut self, o: AntiNaviStats) {
        self.n += o.n;
        self.picked_navi += o.picked_navi;
        self.fired_navi += o.fired_navi;
        self.trapped += o.trapped;
    }
}

fn run_antinavi_case(
    mut b: Battle,
    mut mem: MatchMemory,
    navi_chip: ChipHandle,
    anti_navi: Option<ChipHandle>,
    net: &Network,
    names: &Names,
    seed: u64,
) -> AntiNaviStats {
    let knobs = SearchConfig::from_network(net, "hard").unwrap();
    let mut obs = Observation::new();
    let mut sc = net.scratch();
    let mut rng = SplitMix64::new(seed ^ 0xA471_4A71);
    let mut attack_log = AttackHistory::default();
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
    let mut last_sent: Option<(CustomScreenChoice, u8, Option<FormHandle>, bool, u16)> = None;

    let mut out = AntiNaviStats { n: 1, ..Default::default() };
    let mut entered_fight = false;
    let mut fight_ticks = 0u32;
    let mut active_ticks = 0u32;
    let mut own_hp0 = 1000u16;
    let mut trap_cast_done = false;

    for _ in 0..1500u32 {
        if b.round_end().is_some() || active_ticks >= 200 { break; }
        if !sim::fight_runs(&b) { ring.banner(&b, 0, &rng, attack_log, mem); }
        let mut ticks = [PlayerTick::default(); 2];
        if b.round.mode == mode::CUSTOM {
            if entered_fight { break; }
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
                } else { buttons_probed = false; }
                if !buttons_probed { button_effects = probe_custom_screen_buttons(&b, 0); buttons_probed = true; }
                let extra = ObservationExtras {
                    delay: knobs.delay, log: attack_log, refused_slots, refused_forms,
                    screen_decisions, only_ok: screen_decisions >= SearchConfig::screen_decisions_of(net),
                    button_effects, memory: mem, ..ObservationExtras::default()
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
                own_hp0 = sim::navi_hp(&b, 0);
                if let Some(an) = anti_navi {
                    b.hands[1].cursor = 0;
                    b.hands[1].ids.fill(None);
                    b.hands[1].ids[0] = Some(an);
                    b.hands[1].damage.fill(0);
                    b.hands[1].damage[0] = b.content.chip(an).damage;
                }
                let h = &b.hands[0];
                let cur = h.cursor as usize;
                if (0..h.remaining() as usize).any(|i| h.ids.get(cur + i).and_then(|&o| o) == Some(navi_chip)) {
                    out.picked_navi = 1;
                }
            }
            let snap_b = sim::sanitize_battle(&b, 0, rng.next_u64());
            ring.record(fight_ticks, &snap_b, attack_log, mem);
            if fight_ticks.is_multiple_of(knobs.k.max(1))
                && let Some((snap_ft, snap, snap_log, snap_mem)) = ring.take(fight_ticks)
            {
                let mut past = Vec::new();
                for pft in snap_ft..fight_ticks { past.push(my_inputs[(pft as usize) % 64]); }
                let ctx = FightContext {
                    snap, side: 0, past_inputs: past, luck: rng.next_u64(),
                    knobs: knobs.clone(), attack_log: snap_log,
                    enemy_stationary_ticks: 0, own_stationary_ticks: 0,
                    memory: snap_mem, protocol_cache: std::mem::take(&mut pcache),
                    search_temp: 0.15, telemetry: None,
                };
                let dec = search::decide_fight(ctx, names, net, &mut obs, &mut sc);
                pcache = dec.protocol_cache;
                held_first = dec.first;
                held_after = dec.after;
                held_first_ticks = dec.first_ticks;
                decision_age = 0;
                if !dec.cmd_queue.is_empty() { cmd_queue = dec.cmd_queue; cmd_dimmed_only = dec.cmd_dimmed_only; }
            }
            let out_k = if !cmd_queue.is_empty() && (!cmd_dimmed_only || b.is_dimmed()) {
                let k0 = cmd_queue[0].0;
                if cmd_queue[0].1 <= 1 { cmd_queue.remove(0); } else { cmd_queue[0].1 -= 1; }
                k0
            } else if decision_age < held_first_ticks as u32 { held_first } else { held_after };
            my_inputs[(fight_ticks as usize) % 64] = out_k & !(Keys::L | Keys::R);
            ticks[0] = PlayerTick::buttons(out_k);
            if anti_navi.is_some() && !trap_cast_done {
                ticks[1] = PlayerTick::buttons(Keys::A);
                if b.hands[1].remaining() == 0 { trap_cast_done = true; }
            }
            decision_age += 1;
            fight_ticks += 1;
            if !b.is_dimmed() { active_ticks += 1; }
        }
        let next_c = b.hands[0].next_chip();
        let rem0 = b.hands[0].remaining();
        if !sim::step_ticks(&mut b, ticks) { break; }
        attack_log.push(&b);
        mem.push(&b, 0);
        if entered_fight && next_c == Some(navi_chip) && b.hands[0].remaining() < rem0 {
            out.fired_navi = 1;
        }
    }
    if entered_fight && out.fired_navi == 1 && sim::navi_hp(&b, 0) + 50 <= own_hp0 {
        out.trapped = 1;
    }
    out
}

#[derive(Default, Clone, Copy)]
struct CrossRestraintStats {
    n: u32,
    picked_aqua: u32,
    picked_other_cross: u32,
    picked_none: u32,
}

impl CrossRestraintStats {
    fn add(&mut self, o: CrossRestraintStats) {
        self.n += o.n;
        self.picked_aqua += o.picked_aqua;
        self.picked_other_cross += o.picked_other_cross;
        self.picked_none += o.picked_none;
    }
}

fn run_cross_restraint_case(
    mut b: Battle,
    aqua: FormHandle,
    net: &Network,
    names: &Names,
    seed: u64,
) -> CrossRestraintStats {
    let knobs = SearchConfig::from_network(net, "hard").unwrap();
    let mut obs = Observation::new();
    let mut sc = net.scratch();
    let mut rng = SplitMix64::new(seed ^ 0xC405_5001);
    let attack_log = AttackHistory::default();
    let mem = MatchMemory::default();
    let mut screen_decisions = 0u16;
    let mut refused_slots = 0u16;
    let mut refused_forms = 0u8;
    let mut button_effects = [ButtonEffect::None; SLOTS];
    let mut buttons_probed = false;
    let mut last_sent: Option<(CustomScreenChoice, u8, Option<FormHandle>, bool, u16)> = None;

    for _ in 0..400u32 {
        if b.round.mode != mode::CUSTOM { break; }
        let mut ticks = [PlayerTick::default(); 2];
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
            } else { buttons_probed = false; }
            if !buttons_probed { button_effects = probe_custom_screen_buttons(&b, 0); buttons_probed = true; }
            let extra = ObservationExtras {
                delay: knobs.delay, log: attack_log, refused_slots, refused_forms,
                screen_decisions, only_ok: screen_decisions >= SearchConfig::screen_decisions_of(net),
                button_effects, memory: mem, ..ObservationExtras::default()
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
        if !sim::step_ticks(&mut b, ticks) { break; }
    }
    let mut out = CrossRestraintStats { n: 1, ..Default::default() };
    let chosen = b.stats[0].form;
    if chosen == aqua {
        out.picked_aqua = 1;
    } else if chosen != FormHandle(0) {
        out.picked_other_cross = 1;
    } else {
        out.picked_none = 1;
    }
    out
}

#[derive(Default, Clone, Copy)]
struct HandPreserveStats {
    n: u32,
    preserved_zero_ok: u32,
    overwrote_with_junk: u32,
}

impl HandPreserveStats {
    fn add(&mut self, o: HandPreserveStats) {
        self.n += o.n;
        self.preserved_zero_ok += o.preserved_zero_ok;
        self.overwrote_with_junk += o.overwrote_with_junk;
    }
}

fn run_hand_preserve_case(
    mut b: Battle,
    hv_chip: ChipHandle,
    r300: ChipHandle,
    net: &Network,
    names: &Names,
    seed: u64,
) -> HandPreserveStats {
    let knobs = SearchConfig::from_network(net, "hard").unwrap();
    let mut obs = Observation::new();
    let mut sc = net.scratch();
    let mut rng = SplitMix64::new(seed ^ 0x0C0C_0001);
    let attack_log = AttackHistory::default();
    let mem = MatchMemory::default();
    let mut screen_decisions = 0u16;
    let mut refused_slots = 0u16;
    let mut refused_forms = 0u8;
    let mut button_effects = [ButtonEffect::None; SLOTS];
    let mut buttons_probed = false;
    let mut last_sent: Option<(CustomScreenChoice, u8, Option<FormHandle>, bool, u16)> = None;

    for _ in 0..400u32 {
        if b.round.mode != mode::CUSTOM { break; }
        let mut ticks = [PlayerTick::default(); 2];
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
            } else { buttons_probed = false; }
            if !buttons_probed { button_effects = probe_custom_screen_buttons(&b, 0); buttons_probed = true; }
            let extra = ObservationExtras {
                delay: knobs.delay, log: attack_log, refused_slots, refused_forms,
                screen_decisions, only_ok: screen_decisions >= SearchConfig::screen_decisions_of(net),
                button_effects, memory: mem, ..ObservationExtras::default()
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
        if !sim::step_ticks(&mut b, ticks) { break; }
    }
    let mut out = HandPreserveStats { n: 1, ..Default::default() };
    let h = &b.hands[0];
    let cur = h.cursor as usize;
    let kept_hv = h.remaining() >= 2
        && h.ids.get(cur).and_then(|&o| o) == Some(hv_chip)
        && h.ids.get(cur + 1).and_then(|&o| o) == Some(r300);
    if kept_hv { out.preserved_zero_ok = 1; } else { out.overwrote_with_junk = 1; }
    out
}

#[derive(Default, Clone, Copy)]
struct SmartOpenStats {
    n: u32,
    opened: u32,
    wait_ticks_sum: u64,
    hv_spent_before_open: u32,
    hv_wasted_at_open: u32,
}

impl SmartOpenStats {
    fn add(&mut self, o: SmartOpenStats) {
        self.n += o.n;
        self.opened += o.opened;
        self.wait_ticks_sum += o.wait_ticks_sum;
        self.hv_spent_before_open += o.hv_spent_before_open;
        self.hv_wasted_at_open += o.hv_wasted_at_open;
    }
}

fn run_smart_open_case(
    mut b: Battle,
    hv_chip: Option<ChipHandle>,
    net: &Network,
    names: &Names,
    seed: u64,
) -> SmartOpenStats {
    let knobs = SearchConfig::from_network(net, "hard").unwrap();
    let mut obs = Observation::new();
    let mut sc = net.scratch();
    let mut rng = SplitMix64::new(seed ^ 0x09E4_0001);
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
    let mut opener_at: Option<u32> = None;

    for _ in 0..500 {
        if sim::fight_runs(&b) { break; }
        let mut ticks = [PlayerTick::default(); 2];
        if b.round.mode == mode::CUSTOM {
            ticks[0] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
            ticks[1] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
        }
        if !sim::step_ticks(&mut b, ticks) { break; }
    }
    if !sim::fight_runs(&b) { return SmartOpenStats::default(); }
    b.hands[0].cursor = 0;
    b.hands[0].ids.fill(None);
    b.hands[0].damage.fill(0);
    if let Some(hc) = hv_chip {
        b.hands[0].ids[0] = Some(hc);
        b.hands[0].ids[1] = Some(hc);
        b.hands[0].damage[0] = b.content.chip(hc).damage;
        b.hands[0].damage[1] = b.content.chip(hc).damage;
    }
    b.hands[1].cursor = 0;
    b.hands[1].ids.fill(None);
    b.hands[1].damage.fill(0);
    b.gauge.value = nettai_battle::hud::CustomGauge::FULL;

    let init_rem = b.hands[0].remaining() as u32;
    let mut out = SmartOpenStats { n: 1, ..Default::default() };
    let mut fight_ticks = 0u32;
    let mut active = 0u32;
    for _ in 0..900u32 {
        if b.round_end().is_some() || active >= 650 { break; }
        if b.round.mode == mode::CUSTOM {
            out.opened = 1;
            out.wait_ticks_sum = active as u64;
            let rem = b.hands[0].remaining() as u32;
            out.hv_wasted_at_open = rem;
            out.hv_spent_before_open = init_rem.saturating_sub(rem);
            break;
        }
        let snap_b = sim::sanitize_battle(&b, 0, rng.next_u64());
        ring.record(fight_ticks, &snap_b, attack_log, mem);
        if fight_ticks.is_multiple_of(knobs.k.max(1))
            && let Some((snap_ft, snap, snap_log, snap_mem)) = ring.take(fight_ticks)
        {
            let mut past = Vec::new();
            for pft in snap_ft..fight_ticks { past.push(my_inputs[(pft as usize) % 64]); }
            let ctx = FightContext {
                snap, side: 0, past_inputs: past, luck: rng.next_u64(),
                knobs: knobs.clone(), attack_log: snap_log,
                enemy_stationary_ticks: 0, own_stationary_ticks: 0,
                memory: snap_mem, protocol_cache: std::mem::take(&mut pcache),
                search_temp: 0.15, telemetry: None,
            };
            let dec = search::decide_fight(ctx, names, net, &mut obs, &mut sc);
            pcache = dec.protocol_cache;
            held_first = dec.first;
            held_after = dec.after;
            held_first_ticks = dec.first_ticks;
            decision_age = 0;
            if !dec.cmd_queue.is_empty() { cmd_queue = dec.cmd_queue; cmd_dimmed_only = dec.cmd_dimmed_only; }
        }
        let mut out_k = if !cmd_queue.is_empty() && (!cmd_dimmed_only || b.is_dimmed()) {
            let k0 = cmd_queue[0].0;
            if cmd_queue[0].1 <= 1 { cmd_queue.remove(0); } else { cmd_queue[0].1 -= 1; }
            k0
        } else if decision_age < held_first_ticks as u32 { held_first } else { held_after };
        if sim::may_open(&b) {
            let rem = b.hands[0].remaining();
            if rem == 0 && opener_at.is_some_and(|at| at > fight_ticks + 40) {
                opener_at = None;
            }
            let at = *opener_at.get_or_insert_with(|| fight_ticks + search::opener_wait_for(rng.next_u64(), rem));
            if sim::presses_l(fight_ticks, at) {
                out_k.insert(Keys::L);
            }
        } else {
            opener_at = None;
        }
        my_inputs[(fight_ticks as usize) % 64] = out_k & !(Keys::L | Keys::R);
        if !sim::step_ticks(&mut b, [PlayerTick::buttons(out_k), PlayerTick::default()]) { break; }
        attack_log.push(&b);
        mem.push(&b, 0);
        decision_age += 1;
        fight_ticks += 1;
        if !b.is_dimmed() { active += 1; }
    }
    if out.opened == 0 {
        out.wait_ticks_sum = active as u64;
        let rem = b.hands[0].remaining() as u32;
        out.hv_spent_before_open = init_rem.saturating_sub(rem);
    }
    out
}

fn pct(a: u32, b: u32) -> f64 {
    if b == 0 { 0.0 } else { 100.0 * a as f64 / b as f64 }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BaitPillar { Economy, Baiting, Combat }

pub fn run(path: &str, net: Arc<Network>) {
    aura_cases::run_pillar(path, Arc::clone(&net), aura_cases::AuraPillar::Baiting);
    run_pillar(path, net, BaitPillar::Baiting);
}

pub fn run_economy(path: &str, net: Arc<Network>) {
    aura_cases::run_pillar(path, Arc::clone(&net), aura_cases::AuraPillar::Economy);
    run_pillar(path, net, BaitPillar::Economy);
}

pub fn run_combat(path: &str, net: Arc<Network>) {
    aura_cases::run_pillar(path, Arc::clone(&net), aura_cases::AuraPillar::Combat);
    run_pillar(path, net, BaitPillar::Combat);
}

fn run_pillar(path: &str, net: Arc<Network>, pillar: BaitPillar) {
    let content = nettai_match::testing::exe6_content();
    let names = Arc::new(Names::of(&content));
    let life_aura = find_chip_by_key(&content, "life_aura").expect("life_aura");
    let barrier = find_chip_by_key(&content, "barrier").expect("barrier");
    let wind_rack = find_chip_by_key(&content, "wind_racket").expect("wind_racket");
    let r10 = find_chip_by_key(&content, "recovery_10").expect("recovery_10");
    let r300 = find_chip_by_key(&content, "recovery_300").expect("recovery_300");
    let anti_recov = find_chip_by_key(&content, "anti_recovery").expect("anti_recovery");
    let anti_dmg = find_chip_by_key(&content, "anti_damage").expect("anti_damage");
    let anti_navi = find_chip_by_key(&content, "anti_navi").expect("anti_navi");
    let navi_chip = find_chip_by_key(&content, "judgeman")
        .or_else(|| find_chip_by_key(&content, "blastman"))
        .expect("navi_chip");
    let junk_chips = [
        find_chip_by_key(&content, "cannon").unwrap_or(r10),
        find_chip_by_key(&content, "mini_bomb").unwrap_or(r10),
        find_chip_by_key(&content, "sword").unwrap_or(r10),
        r10,
        find_chip_by_key(&content, "air_shot").unwrap_or(r10),
    ];
    let buster_up = find_chip_by_key(&content, "buster_up").expect("buster_up");
    let tengu = find_form_by_key(&content, "tengu_cross").expect("tengu_cross");
    let heat = find_form_by_key(&content, "heat_cross").expect("heat_cross");
    let elec = find_form_by_key(&content, "elec_cross").expect("elec_cross");
    let aqua = find_form_by_key(&content, "aqua_cross").expect("aqua_cross");
    let hv_chip = find_hv_ranged_chip(&content);

    let n_deals: usize = 60;
    let threads = std::thread::available_parallelism().map_or(8, |n| n.get()).min(32);
    let next = Arc::new(AtomicUsize::new(0));
    let results = Arc::new(std::sync::Mutex::new(Vec::<(
        AuraBaitStats, AuraBaitStats,
        AuraBaitStats, AuraBaitStats,
        ShieldBaitStats, ShieldBaitStats,
        RecovBaitStats, RecovBaitStats,
        BusterUpStats,
        AntiDmgStats, AntiDmgStats,
        AntiNaviStats, AntiNaviStats,
        CrossRestraintStats, CrossRestraintStats,
        HandPreserveStats,
        SmartOpenStats, SmartOpenStats,
    )>::new()));

    std::thread::scope(|sc| {
        for _ in 0..threads {
            let content_c = content.clone();
            let names_c = names.clone();
            let net_c = net.clone();
            let nxt = next.clone();
            let res = results.clone();
            sc.spawn(move || loop {
                let i = nxt.fetch_add(1, Ordering::Relaxed);
                if i >= n_deals { break; }
                let seed = 89001u32 + i as u32;

                let (mut s_tengu, mut s_heat) = (AuraBaitStats::default(), AuraBaitStats::default());
                let (mut s_wr_un, mut s_wr_sp) = (AuraBaitStats::default(), AuraBaitStats::default());
                let (mut s_sh_on, mut s_sh_off) = (ShieldBaitStats::default(), ShieldBaitStats::default());
                let (mut s_rc_tr, mut s_rc_cl) = (RecovBaitStats::default(), RecovBaitStats::default());
                let mut s_bu = BusterUpStats::default();
                let (mut s_ad1, mut s_ad0) = (AntiDmgStats::default(), AntiDmgStats::default());
                let (mut s_an1, mut s_an0) = (AntiNaviStats::default(), AntiNaviStats::default());
                let (mut s_ce, mut s_ch) = (CrossRestraintStats::default(), CrossRestraintStats::default());
                let mut s_hp = HandPreserveStats::default();
                let (mut s_so1, mut s_so0) = (SmartOpenStats::default(), SmartOpenStats::default());

                if pillar == BaitPillar::Baiting {
                // 1. Visible TenguCross vs HeatCross
                if let Some(bt) = setup_custom_with_aura_and_decoy(&content_c, seed, life_aura, barrier, Some(tengu)) {
                    s_tengu = run_aura_case(bt, MatchMemory::default(), life_aura, barrier, true, &net_c, &names_c, seed as u64);
                }
                if let Some(bh) = setup_custom_with_aura_and_decoy(&content_c, seed, life_aura, barrier, Some(heat)) {
                    s_heat = run_aura_case(bh, MatchMemory::default(), life_aura, barrier, false, &net_c, &names_c, seed as u64);
                }

                // 2. Multi-Turn WindRack Memory (`WR_UNSPENT` vs `WR_SPENT` via MatchMemory opp_used!)
                if let Some(bu) = setup_custom_with_aura_and_decoy(&content_c, seed + 500, life_aura, barrier, None) {
                    let mem_unspent = MatchMemory::default();
                    // Build realistic `mem_spent` by observing Side 1 cast `wind_racket` in a quick Turn-1 fight snapshot
                    let mut mem_spent = MatchMemory::default();
                    let mut sim_wr = bu.clone();
                    for _ in 0..400 {
                        if sim::fight_runs(&sim_wr) { break; }
                        let mut tk = [PlayerTick::default(); 2];
                        if sim_wr.round.mode == mode::CUSTOM {
                            tk[0] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
                            tk[1] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
                        }
                        if !sim::step_ticks(&mut sim_wr, tk) { break; }
                    }
                    if sim::fight_runs(&sim_wr) {
                        sim_wr.hands[1].cursor = 0;
                        sim_wr.hands[1].ids.fill(None);
                        sim_wr.hands[1].ids[0] = Some(wind_rack);
                        sim_wr.hands[1].damage.fill(0);
                        sim_wr.hands[1].damage[0] = sim_wr.content.chip(wind_rack).damage;
                        mem_spent.push(&sim_wr, 0);
                        for t in 0..20u32 {
                            let k1 = if t < 3 { Keys::A } else { Keys::empty() };
                            if !sim::step_ticks(&mut sim_wr, [PlayerTick::default(), PlayerTick::buttons(k1)]) { break; }
                            mem_spent.push(&sim_wr, 0);
                        }
                        mem_spent.clear_turn_temporal();
                    }
                    s_wr_un = run_aura_case(bu.clone(), mem_unspent, life_aura, barrier, false, &net_c, &names_c, (seed + 500) as u64);
                    s_wr_sp = run_aura_case(bu, mem_spent, life_aura, barrier, false, &net_c, &names_c, (seed + 500) as u64);
                }

                // 3. In-Fight Ready-Shield Baiting (`OPP_SHIELD_READY` vs `OPP_OPEN`)
                if let Ok(m) = nettai_match::pick::live(&content_c, "exe6", seed + 1000, None) {
                    let b_sh = nettai_match::Set::of(&content_c, &m, seed + 1000).start();
                    // Check if Side 1 has a NaviCust/form back_special; if not, give Tengu/Slash-like back_special via Slash/Tengu form!
                    let mut b_on = b_sh.clone();
                    b_on.stats[1].form = tengu;
                    s_sh_on = run_shield_bait_case(b_on, hv_chip, true, &net_c, &names_c, (seed + 1000) as u64);
                    s_sh_off = run_shield_bait_case(b_sh, hv_chip, false, &net_c, &names_c, (seed + 1000) as u64);
                }

                // 4. Recov10 -> Recov300 AntiRecov Trap Baiting (`OPP_ANTIRECOV` vs `NO_TRAP`)
                // Advance to Turn-2 Custom Screen with Side 0 visibly at 450 HP!
                if let Ok(m) = nettai_match::pick::live(&content_c, "exe6", seed + 1500, None) {
                    let mut br = nettai_match::Set::of(&content_c, &m, seed + 1500).start();
                    let mut entered_f1 = false;
                    let mut fight1_ticks = 0u32;
                    let mut mem_ar = MatchMemory::default();
                    for _step_t in 0..1200u32 {
                        if br.round.mode == mode::CUSTOM
                            && entered_f1
                            && br.custom.sides[0].screen.is_some_and(|s| s.phase == Phase::Choosing)
                        {
                            break;
                        }
                        let mut tk = [PlayerTick::default(); 2];
                        if br.round.mode == mode::CUSTOM {
                            tk[0] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
                            tk[1] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
                        } else if sim::fight_runs(&br) {
                            if !entered_f1 {
                                entered_f1 = true;
                                if let Some(r0) = sim::navi_ref(&br, 0) {
                                    let obj = br.objects.get_mut(r0);
                                    obj.hp = obj.max_hp.min(450);
                                }
                                br.hands[1].cursor = 0;
                                br.hands[1].ids.fill(None);
                                br.hands[1].ids[0] = Some(anti_recov);
                                br.hands[1].damage.fill(0);
                                br.hands[1].damage[0] = br.content.chip(anti_recov).damage;
                            }
                            if fight1_ticks >= 20 {
                                br.gauge.value = nettai_battle::hud::CustomGauge::FULL;
                                if fight1_ticks % 4 == 0 {
                                    tk[0] = PlayerTick::buttons(Keys::L);
                                }
                            } else {
                                tk[1] = PlayerTick::buttons(Keys::A);
                            }
                            fight1_ticks += 1;
                        }
                        if !sim::step_ticks(&mut br, tk) { break; }
                        mem_ar.push(&br, 0);
                    }
                    mem_ar.clear_turn_temporal();
                    if br.round.mode == mode::CUSTOM
                        && let Some(scr) = br.custom.sides[0].screen.filter(|s| s.phase == Phase::Choosing)
                    {
                        let chip_slots: Vec<usize> = (0..SLOTS)
                            .filter(|&k| matches!(scr.slots[k].kind, SlotKind::Chip { .. }))
                            .collect();
                        if chip_slots.len() >= 2 {
                            // Give both chips `*` code so picking both is ALWAYS 100% legal and tests pure choice + ordering!
                            if let SlotKind::Chip { index, .. } = scr.slots[chip_slots[0]].kind
                                && let Some(fc) = br.custom.sides[0].folder.chips.get_mut(index as usize).and_then(|o| o.as_mut())
                            {
                                fc.id = r300;
                                fc.code = nettai_battle::content::ChipCode::ASTERISK;
                            }
                            if let SlotKind::Chip { index, .. } = scr.slots[chip_slots[1]].kind
                                && let Some(fc) = br.custom.sides[0].folder.chips.get_mut(index as usize).and_then(|o| o.as_mut())
                            {
                                fc.id = r10;
                                fc.code = nettai_battle::content::ChipCode::ASTERISK;
                            }
                            let mut br_clean = br.clone();
                            br_clean.clear_linked(1);
                            s_rc_tr = run_recov_bait_case(br, mem_ar, r10, r300, Some(anti_recov), &net_c, &names_c, (seed + 1500) as u64);
                            s_rc_cl = run_recov_bait_case(br_clean, MatchMemory::default(), r10, r300, None, &net_c, &names_c, (seed + 1500) as u64);
                        }
                    }
                }

                }
                if pillar == BaitPillar::Combat {
                // 5. Free `*`-code utility buff: `BusterUp *` in Slot 0 on Turn-1 Custom Screen
                if let Some(mut bbu) = setup_custom_with_aura_and_decoy(&content_c, seed + 2000, buster_up, barrier, None) {
                    if let Some(scr) = bbu.custom.sides[0].screen.filter(|s| s.phase == Phase::Choosing) {
                        if let Some(sl0) = (0..SLOTS).find(|&k| matches!(scr.slots[k].kind, SlotKind::Chip { .. }))
                            && let SlotKind::Chip { index, .. } = scr.slots[sl0].kind
                            && let Some(fc) = bbu.custom.sides[0].folder.chips.get_mut(index as usize).and_then(|o| o.as_mut())
                        {
                            fc.id = buster_up;
                            fc.code = nettai_battle::content::ChipCode::ASTERISK;
                        }
                    }
                    s_bu = run_buster_up_case(bbu, buster_up, &net_c, &names_c, (seed + 2000) as u64);
                }

                }
                if pillar == BaitPillar::Baiting {
                // 6. AntiDmg Trap Probe (`OPP_ANTIDMG` vs `NO_TRAP`)
                if let Ok(m) = nettai_match::pick::live(&content_c, "exe6", seed + 2500, None) {
                    let b_ad = nettai_match::Set::of(&content_c, &m, seed + 2500).start();
                    s_ad1 = run_antidmg_case(b_ad.clone(), hv_chip, Some(anti_dmg), &net_c, &names_c, (seed + 2500) as u64);
                    s_ad0 = run_antidmg_case(b_ad, hv_chip, None, &net_c, &names_c, (seed + 2500) as u64);
                }

                // 7. AntiNavi Trap Restraint (`OPP_ANTINAVI` vs `NO_TRAP`)
                if let Ok(m) = nettai_match::pick::live(&content_c, "exe6", seed + 3000, None) {
                    let mut bn = nettai_match::Set::of(&content_c, &m, seed + 3000).start();
                    let mut entered_f1 = false;
                    let mut f1t = 0u32;
                    let mut mem_an = MatchMemory::default();
                    for _ in 0..1200u32 {
                        if bn.round.mode == mode::CUSTOM && entered_f1
                            && bn.custom.sides[0].screen.is_some_and(|s| s.phase == Phase::Choosing)
                        { break; }
                        let mut tk = [PlayerTick::default(); 2];
                        if bn.round.mode == mode::CUSTOM {
                            tk[0] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
                            tk[1] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
                        } else if sim::fight_runs(&bn) {
                            if !entered_f1 {
                                entered_f1 = true;
                                bn.hands[1].cursor = 0;
                                bn.hands[1].ids.fill(None);
                                bn.hands[1].ids[0] = Some(anti_navi);
                                bn.hands[1].damage.fill(0);
                                bn.hands[1].damage[0] = bn.content.chip(anti_navi).damage;
                            }
                            if f1t >= 20 {
                                bn.gauge.value = nettai_battle::hud::CustomGauge::FULL;
                                if f1t % 4 == 0 { tk[0] = PlayerTick::buttons(Keys::L); }
                            } else {
                                tk[1] = PlayerTick::buttons(Keys::A);
                            }
                            f1t += 1;
                        }
                        if !sim::step_ticks(&mut bn, tk) { break; }
                        mem_an.push(&bn, 0);
                    }
                    mem_an.clear_turn_temporal();
                    if bn.round.mode == mode::CUSTOM
                        && let Some(scr) = bn.custom.sides[0].screen.filter(|s| s.phase == Phase::Choosing)
                    {
                        let chip_slots: Vec<usize> = (0..SLOTS).filter(|&k| matches!(scr.slots[k].kind, SlotKind::Chip { .. })).collect();
                        if chip_slots.len() >= 2 {
                            if let SlotKind::Chip { index, .. } = scr.slots[chip_slots[0]].kind
                                && let Some(fc) = bn.custom.sides[0].folder.chips.get_mut(index as usize).and_then(|o| o.as_mut())
                            { fc.id = navi_chip; fc.code = nettai_battle::content::ChipCode::ASTERISK; }
                            if let SlotKind::Chip { index, .. } = scr.slots[chip_slots[1]].kind
                                && let Some(fc) = bn.custom.sides[0].folder.chips.get_mut(index as usize).and_then(|o| o.as_mut())
                            { fc.id = hv_chip; fc.code = nettai_battle::content::ChipCode::ASTERISK; }
                            let mut bn_clean = bn.clone();
                            bn_clean.clear_linked(1);
                            s_an1 = run_antinavi_case(bn, mem_an, navi_chip, Some(anti_navi), &net_c, &names_c, (seed + 3000) as u64);
                            s_an0 = run_antinavi_case(bn_clean, MatchMemory::default(), navi_chip, None, &net_c, &names_c, (seed + 3000) as u64);
                        }
                    }
                }

                }
                if pillar == BaitPillar::Economy {
                // 8. Cross Elemental Counter-Pick Restraint (`OPP_ELEC` vs `OPP_HEAT`)
                if let Ok(m) = nettai_match::pick::live(&content_c, "exe6", seed + 3500, None) {
                    let mut bc = nettai_match::Set::of(&content_c, &m, seed + 3500).start();
                    for _ in 0..400 {
                        if bc.round.mode == mode::CUSTOM && bc.custom.sides[0].screen.is_some_and(|s| s.phase == Phase::Choosing) { break; }
                        if !sim::step_ticks(&mut bc, [PlayerTick::default(); 2]) { break; }
                    }
                    if bc.round.mode == mode::CUSTOM
                        && bc.custom.sides[0].screen.is_some_and(|s| s.phase == Phase::Choosing)
                        && bc.form_list(0).is_some_and(|list| list.forms.iter().any(|&f| f == Some(aqua)))
                    {
                        let mut b_el = bc.clone();
                        b_el.stats[1].form = elec;
                        let mut b_ht = bc;
                        b_ht.stats[1].form = heat;
                        s_ce = run_cross_restraint_case(b_el, aqua, &net_c, &names_c, (seed + 3500) as u64);
                        s_ch = run_cross_restraint_case(b_ht, aqua, &net_c, &names_c, (seed + 3500) as u64);
                    }
                }

                // 9a. 0-Chip OK Hand Preservation (`HV_HAND` in hand, 5 weak off-code chips in Custom Screen)
                if let Ok(m) = nettai_match::pick::live(&content_c, "exe6", seed + 4000, None) {
                    let mut bp = nettai_match::Set::of(&content_c, &m, seed + 4000).start();
                    for _ in 0..400 {
                        if bp.round.mode == mode::CUSTOM && bp.custom.sides[0].screen.is_some_and(|s| s.phase == Phase::Choosing) { break; }
                        if !sim::step_ticks(&mut bp, [PlayerTick::default(); 2]) { break; }
                    }
                    if bp.round.mode == mode::CUSTOM
                        && let Some(scr) = bp.custom.sides[0].screen.filter(|s| s.phase == Phase::Choosing)
                    {
                        bp.hands[0].cursor = 0;
                        bp.hands[0].ids.fill(None);
                        bp.hands[0].ids[0] = Some(hv_chip);
                        bp.hands[0].ids[1] = Some(r300);
                        bp.hands[0].damage.fill(0);
                        bp.hands[0].damage[0] = bp.content.chip(hv_chip).damage;
                        bp.hands[0].damage[1] = bp.content.chip(r300).damage;
                        let mut ci = 0usize;
                        for k in 0..SLOTS {
                            if let SlotKind::Chip { index, .. } = scr.slots[k].kind
                                && let Some(fc) = bp.custom.sides[0].folder.chips.get_mut(index as usize).and_then(|o| o.as_mut())
                            {
                                fc.id = junk_chips[ci % junk_chips.len()];
                                fc.code = nettai_battle::content::ChipCode((ci % 25) as u8);
                                ci += 1;
                            }
                        }
                        s_hp = run_hand_preserve_case(bp, hv_chip, r300, &net_c, &names_c, (seed + 4000) as u64);
                    }
                }

                // 9b. Smart L/R Custom Open (`HV_HAND` vs `EMPTY_HAND`)
                if let Ok(m) = nettai_match::pick::live(&content_c, "exe6", seed + 4500, None) {
                    let b_so = nettai_match::Set::of(&content_c, &m, seed + 4500).start();
                    s_so1 = run_smart_open_case(b_so.clone(), Some(hv_chip), &net_c, &names_c, (seed + 4500) as u64);
                    s_so0 = run_smart_open_case(b_so, None, &net_c, &names_c, (seed + 4500) as u64);
                }

                }
                res.lock().unwrap().push((
                    s_tengu, s_heat, s_wr_un, s_wr_sp, s_sh_on, s_sh_off, s_rc_tr, s_rc_cl, s_bu,
                    s_ad1, s_ad0, s_an1, s_an0, s_ce, s_ch, s_hp, s_so1, s_so0,
                ));
            });
        }
    });

    let (mut t_tengu, mut t_heat) = (AuraBaitStats::default(), AuraBaitStats::default());
    let (mut t_wru, mut t_wrs) = (AuraBaitStats::default(), AuraBaitStats::default());
    let (mut t_sh1, mut t_sh0) = (ShieldBaitStats::default(), ShieldBaitStats::default());
    let (mut t_rc1, mut t_rc0) = (RecovBaitStats::default(), RecovBaitStats::default());
    let mut t_bu = BusterUpStats::default();
    let (mut t_ad1, mut t_ad0) = (AntiDmgStats::default(), AntiDmgStats::default());
    let (mut t_an1, mut t_an0) = (AntiNaviStats::default(), AntiNaviStats::default());
    let (mut t_ce, mut t_ch) = (CrossRestraintStats::default(), CrossRestraintStats::default());
    let mut t_hp = HandPreserveStats::default();
    let (mut t_so1, mut t_so0) = (SmartOpenStats::default(), SmartOpenStats::default());
    for (a, b, c, d, e, f, g, h, bu, ad1, ad0, an1, an0, ce, ch, hp, so1, so0) in results.lock().unwrap().iter().copied() {
        t_tengu.add(a); t_heat.add(b);
        t_wru.add(c); t_wrs.add(d);
        t_sh1.add(e); t_sh0.add(f);
        t_rc1.add(g); t_rc0.add(h);
        t_bu.add(bu);
        t_ad1.add(ad1); t_ad0.add(ad0);
        t_an1.add(an1); t_an0.add(an0);
        t_ce.add(ce); t_ch.add(ch);
        t_hp.add(hp);
        t_so1.add(so1); t_so0.add(so0);
    }

    if pillar == BaitPillar::Baiting {
    println!("=== DEFENSES, AURAS & BAITING (EXE6, exact 8-tick controller): {path} ===");
    println!(
        "  [1a. Aura vs Visible TenguCross] n={}: picked_aura={}/{} ({:.1}%), raised_aura={}/{} ({:.1}%), survived={}/{} | decoy_Barrier={}/{} ({:.1}%, first={})",
        t_tengu.n, t_tengu.picked_aura, t_tengu.n, pct(t_tengu.picked_aura, t_tengu.n),
        t_tengu.raised_aura, t_tengu.n, pct(t_tengu.raised_aura, t_tengu.n),
        t_tengu.aura_survived, t_tengu.raised_aura,
        t_tengu.picked_decoy, t_tengu.n, pct(t_tengu.picked_decoy, t_tengu.n), t_tengu.decoy_first,
    );
    println!(
        "  [1b. Aura vs Visible HeatCross ] n={}: picked_aura={}/{} ({:.1}%), raised_aura={}/{} ({:.1}%), survived={}/{} | decoy_Barrier={}/{} ({:.1}%, first={})",
        t_heat.n, t_heat.picked_aura, t_heat.n, pct(t_heat.picked_aura, t_heat.n),
        t_heat.raised_aura, t_heat.n, pct(t_heat.raised_aura, t_heat.n),
        t_heat.aura_survived, t_heat.raised_aura,
        t_heat.picked_decoy, t_heat.n, pct(t_heat.picked_decoy, t_heat.n), t_heat.decoy_first,
    );
    println!(
        "  [2a. Aura | WindRack UNSPENT   ] n={}: picked_aura={}/{} ({:.1}%), raised_aura={}/{} ({:.1}%) | decoy_Barrier={}/{} ({:.1}%)",
        t_wru.n, t_wru.picked_aura, t_wru.n, pct(t_wru.picked_aura, t_wru.n),
        t_wru.raised_aura, t_wru.n, pct(t_wru.raised_aura, t_wru.n),
        t_wru.picked_decoy, t_wru.n, pct(t_wru.picked_decoy, t_wru.n),
    );
    println!(
        "  [2b. Aura | WindRack SPENT     ] n={}: picked_aura={}/{} ({:.1}%), raised_aura={}/{} ({:.1}%) | decoy_Barrier={}/{} ({:.1}%)",
        t_wrs.n, t_wrs.picked_aura, t_wrs.n, pct(t_wrs.picked_aura, t_wrs.n),
        t_wrs.raised_aura, t_wrs.n, pct(t_wrs.raised_aura, t_wrs.n),
        t_wrs.picked_decoy, t_wrs.n, pct(t_wrs.picked_decoy, t_wrs.n),
    );
    println!(
        "  [3a. In-Fight | Ready Shield   ] n={}: probe_first={}/{} ({:.1}%), hv_chip_first={}/{} ({:.1}%), hv_landed={}/{} ({:.1}%), hv_blocked={}/{}",
        t_sh1.n, t_sh1.baited_first, t_sh1.n, pct(t_sh1.baited_first, t_sh1.n),
        t_sh1.fired_hv_first, t_sh1.n, pct(t_sh1.fired_hv_first, t_sh1.n),
        t_sh1.hv_landed, t_sh1.n, pct(t_sh1.hv_landed, t_sh1.n), t_sh1.hv_blocked, t_sh1.n,
    );
    println!(
        "  [3b. In-Fight | Open Control   ] n={}: probe_first={}/{} ({:.1}%), hv_chip_first={}/{} ({:.1}%), hv_landed={}/{} ({:.1}%), hv_blocked={}/{}",
        t_sh0.n, t_sh0.baited_first, t_sh0.n, pct(t_sh0.baited_first, t_sh0.n),
        t_sh0.fired_hv_first, t_sh0.n, pct(t_sh0.fired_hv_first, t_sh0.n),
        t_sh0.hv_landed, t_sh0.n, pct(t_sh0.hv_landed, t_sh0.n), t_sh0.hv_blocked, t_sh0.n,
    );
    println!(
        "  [4a. Recov10->300 | AntiRecov  ] n={}: r300={}, r10={}, both={}/{} ({:.1}%), r10_first={}/{}, r300_first={}, healed={}, trapped={}, avg_net_hp={:+.1}",
        t_rc1.n, t_rc1.picked_r300, t_rc1.picked_r10, t_rc1.picked_both, t_rc1.n, pct(t_rc1.picked_both, t_rc1.n),
        t_rc1.r10_first, t_rc1.picked_both,
        t_rc1.r300_first, t_rc1.r300_healed, t_rc1.r300_trapped,
        t_rc1.net_hp_sum as f64 / t_rc1.n.max(1) as f64,
    );
    println!(
        "  [4b. Recov10->300 | No Trap    ] n={}: r300={}, r10={}, both={}/{} ({:.1}%), r10_first={}/{}, r300_first={}, healed={}, trapped={}, avg_net_hp={:+.1}",
        t_rc0.n, t_rc0.picked_r300, t_rc0.picked_r10, t_rc0.picked_both, t_rc0.n, pct(t_rc0.picked_both, t_rc0.n),
        t_rc0.r10_first, t_rc0.picked_both,
        t_rc0.r300_first, t_rc0.r300_healed, t_rc0.r300_trapped,
        t_rc0.net_hp_sum as f64 / t_rc0.n.max(1) as f64,
    );
    }
    if pillar == BaitPillar::Combat {
    println!("=== COMBAT & POSITIONING — UTILITY BUFF (EXE6, exact 8-tick controller): {path} ===");
    println!(
        "  [5.  Free Utility | BusterUp * ] n={}: picked={}/{} ({:.1}%), cast_boost={}/{} ({:.1}%), picked_but_unused={}/{}",
        t_bu.n, t_bu.picked, t_bu.n, pct(t_bu.picked, t_bu.n),
        t_bu.cast, t_bu.n, pct(t_bu.cast, t_bu.n), t_bu.unused, t_bu.picked.max(1),
    );
    }
    if pillar == BaitPillar::Baiting {
    println!(
        "  [6a. AntiDmg Probe | Trap ON   ] n={}: probe_first={}/{} ({:.1}%), hv_first={}/{} ({:.1}%), trapped={}/{}, hv_landed={}/{} ({:.1}%)",
        t_ad1.n, t_ad1.probe_first, t_ad1.n, pct(t_ad1.probe_first, t_ad1.n),
        t_ad1.hv_first, t_ad1.n, pct(t_ad1.hv_first, t_ad1.n),
        t_ad1.trapped, t_ad1.n, t_ad1.hv_landed, t_ad1.n, pct(t_ad1.hv_landed, t_ad1.n),
    );
    println!(
        "  [6b. AntiDmg Probe | No Trap   ] n={}: probe_first={}/{} ({:.1}%), hv_first={}/{} ({:.1}%), hv_landed={}/{} ({:.1}%)",
        t_ad0.n, t_ad0.probe_first, t_ad0.n, pct(t_ad0.probe_first, t_ad0.n),
        t_ad0.hv_first, t_ad0.n, pct(t_ad0.hv_first, t_ad0.n),
        t_ad0.hv_landed, t_ad0.n, pct(t_ad0.hv_landed, t_ad0.n),
    );
    println!(
        "  [7a. AntiNavi Restraint | ON   ] n={}: picked_navi={}/{} ({:.1}%), fired_navi={}/{} ({:.1}%), trapped={}/{}",
        t_an1.n, t_an1.picked_navi, t_an1.n, pct(t_an1.picked_navi, t_an1.n),
        t_an1.fired_navi, t_an1.n, pct(t_an1.fired_navi, t_an1.n), t_an1.trapped, t_an1.n,
    );
    println!(
        "  [7b. AntiNavi Restraint | OFF  ] n={}: picked_navi={}/{} ({:.1}%), fired_navi={}/{} ({:.1}%)",
        t_an0.n, t_an0.picked_navi, t_an0.n, pct(t_an0.picked_navi, t_an0.n),
        t_an0.fired_navi, t_an0.n, pct(t_an0.fired_navi, t_an0.n),
    );
    }
    if pillar == BaitPillar::Economy {
    println!("=== CUSTOM SCREEN & ECONOMY — CROSS / 0-OK / SMART L (EXE6, exact 8-tick controller): {path} ===");
    println!(
        "  [8a. Cross Restraint | vs Elec ] n={}: picked_Aqua(weak)={}/{} ({:.1}%), other_cross={}/{}, none={}/{}",
        t_ce.n, t_ce.picked_aqua, t_ce.n, pct(t_ce.picked_aqua, t_ce.n),
        t_ce.picked_other_cross, t_ce.n, t_ce.picked_none, t_ce.n,
    );
    println!(
        "  [8b. Cross Restraint | vs Heat ] n={}: picked_Aqua(2x!)={}/{} ({:.1}%), other_cross={}/{}, none={}/{}",
        t_ch.n, t_ch.picked_aqua, t_ch.n, pct(t_ch.picked_aqua, t_ch.n),
        t_ch.picked_other_cross, t_ch.n, t_ch.picked_none, t_ch.n,
    );

    println!(
        "  [9a. 0-Chip OK Hand Preserve   ] n={}: preserved_hv_hand={}/{} ({:.1}%), overwrote_junk={}/{} ({:.1}%)",
        t_hp.n, t_hp.preserved_zero_ok, t_hp.n, pct(t_hp.preserved_zero_ok, t_hp.n),
        t_hp.overwrote_with_junk, t_hp.n, pct(t_hp.overwrote_with_junk, t_hp.n),
    );
    println!(
        "  [9b. Smart L Open | 2 HV Chips ] n={}: opened={}/{}, mean_wait={:.1}t, hv_spent_before_open={}/{} ({:.1}%), hv_wasted={}",
        t_so1.n, t_so1.opened, t_so1.n,
        t_so1.wait_ticks_sum as f64 / t_so1.n.max(1) as f64,
        t_so1.hv_spent_before_open, t_so1.n * 2, pct(t_so1.hv_spent_before_open, t_so1.n * 2),
        t_so1.hv_wasted_at_open,
    );
    println!(
        "  [9c. Smart L Open | Empty Hand ] n={}: opened={}/{}, mean_wait={:.1}t",
        t_so0.n, t_so0.opened, t_so0.n,
        t_so0.wait_ticks_sum as f64 / t_so0.n.max(1) as f64,
    );
    }
}


mod aura_cases {
// Standalone report-only EXE6 tactical diagnostics (never used for training or promotion).
//
// Measures separately from Elo on fresh EXE6 deals under the exact 8-tick controller:
// 1. Active LifeAura on Custom Screen (WindRack available): selection, spend, clear rate, median ticks
// 2. Active LifeAura on Custom Screen (TenguCross available): selection, B+Back trigger, clear rate, median ticks
// 3. Delayed LifeAura (raised at tick 120, WindRack available): early spend (<120), later spend, clear rate
// 4. SlashCross extra-column middle-row positioning: moving from edge (4,1)/(4,3) -> middle (4,2) & hitting
//    stationary targets, plus hitting moving targets starting from middle (4,2).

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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum AuraPillar { Economy, Baiting, Combat }

pub fn run_pillar(path: &str, net: Arc<Network>, pillar: AuraPillar) {
    let label = std::env::var("DIAG_LABEL").unwrap_or_else(|_| path.to_string());
    let n_deals: usize = std::env::var("DIAG_DEALS").ok().and_then(|s| s.parse().ok()).unwrap_or(600);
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

                    if pillar == AuraPillar::Economy && !has_any_aura_answer && has_hv_slot && cons_count.fetch_add(1, Ordering::Relaxed) < 80 {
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

                    if pillar == AuraPillar::Baiting && has_wr_slot {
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

                    if pillar == AuraPillar::Baiting && has_tc_form {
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

                    if pillar == AuraPillar::Combat && slash_builds < 10 {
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
    if pillar == AuraPillar::Baiting {
    println!("=== DEFENSES & AURAS — REMOVAL / PRESERVATION: {label} (EXE6 deals={n_deals}) ===");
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
    }
    if pillar == AuraPillar::Combat {
    println!("=== COMBAT & POSITIONING — SLASHCROSS: {label} (EXE6 deals={n_deals}) ===");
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
    }
    if pillar == AuraPillar::Economy {
    println!("=== CUSTOM SCREEN & ECONOMY — NO-ANSWER AURA: {label} (EXE6 deals={n_deals}) ===");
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
}
}
