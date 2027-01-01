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

fn pct(a: u32, b: u32) -> f64 {
    if b == 0 { 0.0 } else { 100.0 * a as f64 / b as f64 }
}

fn main() {
    let path = std::env::var("NETTAI_AI_WEIGHTS").expect("set NETTAI_AI_WEIGHTS");
    let net = Arc::new(Network::from_safetensors(&std::fs::read(&path).unwrap()).unwrap());
    let content = nettai_match::testing::exe6_content();
    let names = Arc::new(Names::of(&content));
    let life_aura = find_chip_by_key(&content, "life_aura").expect("life_aura");
    let barrier = find_chip_by_key(&content, "barrier").expect("barrier");
    let wind_rack = find_chip_by_key(&content, "wind_racket").expect("wind_racket");
    let r10 = find_chip_by_key(&content, "recovery_10").expect("recovery_10");
    let r300 = find_chip_by_key(&content, "recovery_300").expect("recovery_300");
    let anti_recov = find_chip_by_key(&content, "anti_recovery").expect("anti_recovery");
    let buster_up = find_chip_by_key(&content, "buster_up").expect("buster_up");
    let tengu = find_form_by_key(&content, "tengu_cross").expect("tengu_cross");
    let heat = find_form_by_key(&content, "heat_cross").expect("heat_cross");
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

                // 1. Visible TenguCross vs HeatCross
                let (mut s_tengu, mut s_heat) = (AuraBaitStats::default(), AuraBaitStats::default());
                if let Some(bt) = setup_custom_with_aura_and_decoy(&content_c, seed, life_aura, barrier, Some(tengu)) {
                    s_tengu = run_aura_case(bt, MatchMemory::default(), life_aura, barrier, true, &net_c, &names_c, seed as u64);
                }
                if let Some(bh) = setup_custom_with_aura_and_decoy(&content_c, seed, life_aura, barrier, Some(heat)) {
                    s_heat = run_aura_case(bh, MatchMemory::default(), life_aura, barrier, false, &net_c, &names_c, seed as u64);
                }

                // 2. Multi-Turn WindRack Memory (`WR_UNSPENT` vs `WR_SPENT` via MatchMemory opp_used!)
                let (mut s_wr_un, mut s_wr_sp) = (AuraBaitStats::default(), AuraBaitStats::default());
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
                let (mut s_sh_on, mut s_sh_off) = (ShieldBaitStats::default(), ShieldBaitStats::default());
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
                let (mut s_rc_tr, mut s_rc_cl) = (RecovBaitStats::default(), RecovBaitStats::default());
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

                // 5. Free `*`-code utility buff: `BusterUp *` in Slot 0 on Turn-1 Custom Screen
                let mut s_bu = BusterUpStats::default();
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

                res.lock().unwrap().push((s_tengu, s_heat, s_wr_un, s_wr_sp, s_sh_on, s_sh_off, s_rc_tr, s_rc_cl, s_bu));
            });
        }
    });

    let (mut t_tengu, mut t_heat) = (AuraBaitStats::default(), AuraBaitStats::default());
    let (mut t_wru, mut t_wrs) = (AuraBaitStats::default(), AuraBaitStats::default());
    let (mut t_sh1, mut t_sh0) = (ShieldBaitStats::default(), ShieldBaitStats::default());
    let (mut t_rc1, mut t_rc0) = (RecovBaitStats::default(), RecovBaitStats::default());
    let mut t_bu = BusterUpStats::default();
    for (a, b, c, d, e, f, g, h, bu) in results.lock().unwrap().iter().copied() {
        t_tengu.add(a); t_heat.add(b);
        t_wru.add(c); t_wrs.add(d);
        t_sh1.add(e); t_sh0.add(f);
        t_rc1.add(g); t_rc0.add(h);
        t_bu.add(bu);
    }

    println!("=== BAITING DIAGNOSTIC (report-only, EXE6, exact 8-tick controller): {path} ===");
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
    println!(
        "  [5.  Free Utility | BusterUp * ] n={}: picked={}/{} ({:.1}%), cast_boost={}/{} ({:.1}%), picked_but_unused={}/{}",
        t_bu.n, t_bu.picked, t_bu.n, pct(t_bu.picked, t_bu.n),
        t_bu.cast, t_bu.n, pct(t_bu.cast, t_bu.n), t_bu.unused, t_bu.picked.max(1),
    );
}
