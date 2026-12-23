//! Automatic sandbox behavioral chip fingerprinting (zero manual tags, zero chip-name reliance).
//!
//! Runs headless sandbox probes for range, guard penetration and aura removal directly on
//! the real battle engine + Luau chip scripts, caching results once per [`ContentHash`] so renamed
//! or completely unseen/modded chips automatically inherit accurate behavioral features.

use crate::protocol::DIMMED_INTERACTIVE_KEYS;
use crate::sim;
use nettai_battle::battle::mode;
use nettai_battle::collision::StatusFlags;
use nettai_battle::content::{Content, ContentHash};
use nettai_battle::custom::screen::Phase;
use nettai_battle::custom::PlayerSetup;
use nettai_battle::field::{PanelFlags, PanelType};
use nettai_battle::hand::ChipHand;
use nettai_battle::hud::CustomGauge;
use nettai_battle::input::{Keys, CustomScreenChoice};
use nettai_battle::setup::{BattleSettings, HostKeys, NaviStats, RoundSetup, SetScore};
use nettai_battle::{Battle, PlayerTick};
use nettai_content_api::{ChipHandle, FieldType, FieldValue, NaviHandle, ObjectRef, PanelPos, Pool, Registry, StageHandle, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// Number of measured physical behavioral features per chip.
pub const PROBE_WIDTH: usize = 25;

static CACHE: OnceLock<Mutex<HashMap<ContentHash, Arc<Vec<[f32; PROBE_WIDTH]>>>>> = OnceLock::new();

/// Compute or fetch the cached 25-dim behavioral fingerprint table for every chip in `content`.
pub fn chip_profiles(content: &Arc<Content>) -> Arc<Vec<[f32; PROBE_WIDTH]>> {
    let hash = content.hash();
    let map = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = map.lock()
        && let Some(cached) = guard.get(&hash)
    {
        return Arc::clone(cached);
    }
    let built = Arc::new(compute_profiles(content));
    if let Ok(mut guard) = map.lock() {
        guard.entry(hash).or_insert_with(|| Arc::clone(&built));
    }
    built
}

fn default_player_setup(content: &Content) -> PlayerSetup {
    let mut ps = PlayerSetup::default();
    if let Some(rules) = content.defs.rules() {
        let mut block = rules.setup_block();
        let schema = content.defs.schema(rules.setup);
        let version = content.defs.fact_field(nettai_battle::content::PlayerFact::Version);
        for (i, field) in schema.fields().iter().enumerate() {
            match &field.ty {
                FieldType::Enum(_) if !block.stated(schema, i) => {
                    let _ = block.set(schema, i, Value::Int(0));
                }
                FieldType::Ref(Registry::Form, _)
                    if Some(i) == version && block.get(schema, i) == FieldValue::Ref(None) =>
                {
                    let _ = block.set(schema, i, Value::Def(Registry::Form, 0));
                }
                _ => {}
            }
        }
        ps.rules = Some(block);
    }
    ps
}

/// Build one reusable sandbox battle already in `mode::FIGHTING` with both navis idle at 50% HP
/// and Side 1 holding removable abilities (`SuperArmor` / `AirShoes` / `FloatShoes`) so heals,
/// ability-strip chips (`Uninstl`), panel edits, buffs, and traps all manifest cleanly.
fn build_base_battle(content: &Arc<Content>) -> Option<Battle> {
    let navi = (0..content.defs.navis.len())
        .map(|i| NaviHandle(i as u16))
        .find(|&h| NaviStats::fresh(h, content).is_some())?;
    let mut s0 = NaviStats::fresh(navi, content)?;
    s0.max_hp = 2000;
    s0.max_base_hp = 2000;
    s0.hp = 2000;
    let mut s1 = s0.clone();
    s1.super_armor = true;
    s1.air_shoes = true;
    s1.float_shoes = true;

    let stage = StageHandle(0);
    let ps = default_player_setup(content);
    let setup = RoundSetup {
        content: content.series(),
        settings: BattleSettings::on(content, stage),
        navi_stats: [s0, s1],
        rng: 0x1357_9BDF,
        local_side: 0,
        score: SetScore::default(),
        later_stages: Vec::new(),
        low_hp_music_latched: false,
        host_keys: HostKeys::default(),
        custom_screen_limit: None,
        players: [ps.clone(), ps],
    };

    let mut b = Battle::new(setup, Arc::clone(content));
    for _ in 0..480 {
        if sim::fight_runs(&b) && sim::navi_idle(&b, 0) && sim::navi_idle(&b, 1) {
            break;
        }
        let mut ticks = [PlayerTick::default(); 2];
        if b.round.mode == mode::CUSTOM {
            for side in 0..2 {
                if b.custom.sides[side].screen.is_some_and(|scr| scr.phase == Phase::Choosing) {
                    ticks[side] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
                }
            }
        }
        if !sim::step_ticks(&mut b, ticks) {
            return None;
        }
    }
    if !sim::fight_runs(&b) {
        return None;
    }
    // Set both navis to 1000 / 2000 HP so heals, recoil, and big hits never hit 0 or cap out.
    for side in 0..2u8 {
        if let Some(r) = sim::navi_ref(&b, side) {
            let o = b.objects.get_mut(r);
            o.max_hp = 2000;
            o.hp = 1000;
        }
    }
    b.gauge.value = 0;
    Some(b)
}

fn place_navi(b: &mut Battle, side: u8, x: u8, y: u8) {
    let Some(r) = sim::navi_ref(b, side) else { return };
    let old = b.objects.get(r).panel;
    if old.x == x && old.y == y {
        return;
    }
    {
        let o = b.objects.get_mut(r);
        o.panel = PanelPos { x, y };
        o.pos.x = ((x as i32) * 40 - 20) << 16;
        o.pos.y = ((y as i32) * 24 + 62) << 16;
    }
    if let Some(c) = b.objects.get(r).collision
        && b.collision.in_use(c)
    {
        b.collision.get_mut(c).panel = PanelPos { x, y };
    }
    b.field.refresh_all(&b.content.rules().panels, &b.collision);
}

#[derive(Default)]
struct ProbeOut {
    dmg: f32,
    hits: u32,
    startup: Option<u32>,
    recovery: u32,
    attacked_enemy_panels: u16,
    stole_panels: i32,
    cracked_or_broke: u32,
    panel_type_changed: u32,
    gained_invis: bool,
    gained_barrier: f32,
    healed_hp: f32,
    inflicted_stun: bool,
    inflicted_status: bool,
    spawned_obstacle: bool,
    gauge_delta: f32,
    self_moved: bool,
    enemy_moved: bool,
    pierced_guard: bool,
    interactive: bool,
    own_dmg_taken: f32,
    stripped_ability: bool,
}

fn count_side_panels(b: &Battle, side: u8) -> i32 {
    let mut n = 0;
    for y in 1..=3u8 {
        for x in 1..=6u8 {
            if b.field.panel(x, y).is_some_and(|p| p.alliance == side) {
                n += 1;
            }
        }
    }
    n
}

fn snapshot_panel_types(b: &Battle) -> [PanelType; 18] {
    let mut out = [PanelType(0); 18];
    let mut idx = 0;
    for y in 1..=3u8 {
        for x in 1..=6u8 {
            out[idx] = b.field.panel(x, y).map_or(PanelType(0), |p| p.kind);
            idx += 1;
        }
    }
    out
}

fn count_persistent_spawns(b: &Battle) -> u32 {
    let p0 = b.player(0);
    let p1 = b.player(1);
    let mut n = 0u32;
    for pool in [Pool::Actor, Pool::Attack] {
        for slot in 0..nettai_battle::object::SLOTS as u8 {
            let r = ObjectRef { pool, slot };
            if b.objects.is_allocated(r) && p0 != Some(r) && p1 != Some(r) {
                n += 1;
            }
        }
    }
    n
}

fn count_cracked_or_broken(b: &Battle) -> u32 {
    let mut n = 0u32;
    for y in 1..=3u8 {
        for x in 1..=6u8 {
            if let Some(p) = b.field.panel(x, y)
                && (p.flags.contains(PanelFlags::CRACKED) || p.hole_timer > 0 || !b.field.is_solid(x, y))
            {
                n += 1;
            }
        }
    }
    n
}

fn enemy_attacked_mask(b: &Battle) -> u16 {
    let mut mask = 0u16;
    for y in 1..=3u8 {
        for x in 4..=6u8 {
            if let Some(p) = b.field.panel(x, y) {
                let bit = 1u16 << ((y - 1) * 3 + (x - 4));
                let non_body = p.flags.bits() & PanelFlags::COLLISION_TYPES.bits() & !PanelFlags::BODY.bits();
                if p.highlight != 0 || non_body != 0 {
                    mask |= bit;
                }
            }
        }
    }
    mask
}

fn equip_chip(b: &mut Battle, chip: ChipHandle) {
    // Load single chip directly into Side 0's hand.
    let mut hand = ChipHand::empty(&b.content);
    let data = b.content.chip(chip);
    hand.ids[0] = Some(chip);
    hand.damage[0] = data.damage;
    b.hands[0] = hand;
    if let Some(r0) = sim::navi_ref(b, 0) {
        let o0 = b.objects.get_mut(r0);
        o0.chips_held = 1;
        o0.chip = Some(chip);
    }
}

fn run_single_probe(base: &Battle, chip: ChipHandle, p0: (u8, u8), p1: (u8, u8), enemy_guard: bool) -> ProbeOut {
    let mut out = ProbeOut::default();
    let mut b = base.clone();
    place_navi(&mut b, 0, p0.0, p0.1);
    place_navi(&mut b, 1, p1.0, p1.1);
    if enemy_guard
        && let Some(r1) = sim::navi_ref(&b, 1)
        && let Some(c1) = b.objects.get(r1).collision
        && b.collision.in_use(c1)
    {
        b.collision.get_mut(c1).f1.insert(StatusFlags::GUARD);
    }

    equip_chip(&mut b, chip);
    let own_hp0 = sim::navi_hp(&b, 0) as i32;
    let opp_hp0 = sim::navi_hp(&b, 1) as i32;
    let own_bar0 = sim::navi_barrier_hp(&b, 0) as i32;
    let own_pan0 = count_side_panels(&b, 0);
    let ptypes0 = snapshot_panel_types(&b);
    let cracked0 = count_cracked_or_broken(&b);
    let base_atk_mask = enemy_attacked_mask(&b);
    let rate0 = b.gauge.rate as i32;
    let gval0 = b.gauge.value as i32;
    let spawns0 = count_persistent_spawns(&b);
    let opp_abilities0 = sim::navi_status(&b, 1) & (StatusFlags::SUPERARMOR | StatusFlags::AIRSHOE | StatusFlags::FLOATSHOE);
    let opp_stat_ab0 = (b.stats[1].super_armor, b.stats[1].air_shoes, b.stats[1].float_shoes);
    let reads0 = b.dimmed_key_reads(0, DIMMED_INTERACTIVE_KEYS);

    let mut prev_opp_hp = opp_hp0;
    let mut prev_own_hp = own_hp0;
    let mut saw_busy = false;
    let mut rec_ticks = 0u32;
    let mut undimmed = 0u32;
    let mut t = 0u32;

    while undimmed < 75 && t < 260 {
        let mut press = [Keys::empty(); 2];
        if t < 2 {
            press[0] = Keys::A;
        }
        if !sim::step_battle(&mut b, press) {
            break;
        }
        t += 1;
        if !b.is_dimmed() {
            undimmed += 1;
        } else if b.dimmed_key_reads(0, DIMMED_INTERACTIVE_KEYS) != reads0 {
            out.interactive = true;
        }

        let opp_hp = sim::navi_hp(&b, 1) as i32;
        if opp_hp < prev_opp_hp {
            let d = (prev_opp_hp - opp_hp) as f32;
            out.dmg += d;
            out.hits += 1;
            if out.startup.is_none() {
                out.startup = Some(undimmed);
            }
            if enemy_guard {
                out.pierced_guard = true;
            }
        }
        prev_opp_hp = opp_hp;

        let own_hp = sim::navi_hp(&b, 0) as i32;
        if own_hp > prev_own_hp {
            out.healed_hp += (own_hp - prev_own_hp) as f32;
        } else if own_hp < prev_own_hp {
            out.own_dmg_taken += (prev_own_hp - own_hp) as f32;
        }
        prev_own_hp = own_hp;

        let own_bar = sim::navi_barrier_hp(&b, 0) as i32;
        if own_bar > own_bar0 {
            out.gained_barrier = out.gained_barrier.max((own_bar - own_bar0) as f32);
        }

        let s0 = sim::navi_status(&b, 0);
        if s0.intersects(StatusFlags::INVISIBLE | StatusFlags::INVULNERABLE | StatusFlags::SUBMERGED | StatusFlags::UNTOUCHABLE) {
            out.gained_invis = true;
        }
        let s1 = sim::navi_status(&b, 1);
        if s1.intersects(StatusFlags::PARALYZED | StatusFlags::FROZEN | StatusFlags::BUBBLED | StatusFlags::IMMOBILIZED) {
            out.inflicted_stun = true;
        }
        if s1.intersects(StatusFlags::BLIND | StatusFlags::CONFUSED | StatusFlags::DRAG) {
            out.inflicted_status = true;
        }
        if (s1 & opp_abilities0) != opp_abilities0
            || (b.stats[1].super_armor, b.stats[1].air_shoes, b.stats[1].float_shoes) != opp_stat_ab0
        {
            out.stripped_ability = true;
        }

        if let Some(cp0) = sim::navi_panel(&b, 0)
            && (cp0.x != p0.0 || cp0.y != p0.1)
        {
            out.self_moved = true;
        }
        if let Some(cp1) = sim::navi_panel(&b, 1)
            && (cp1.x != p1.0 || cp1.y != p1.1)
        {
            out.enemy_moved = true;
        }

        out.attacked_enemy_panels |= enemy_attacked_mask(&b) & !base_atk_mask;

        if !sim::navi_idle(&b, 0) {
            saw_busy = true;
            rec_ticks = undimmed;
        } else if saw_busy && undimmed >= 45 && out.recovery == 0 {
            out.recovery = rec_ticks;
        }
        if b.round_end().is_some() || !sim::fight_runs(&b) {
            break;
        }
    }
    if out.recovery == 0 && saw_busy {
        out.recovery = rec_ticks;
    }

    out.stole_panels = count_side_panels(&b, 0) - own_pan0;
    let ptypes1 = snapshot_panel_types(&b);
    let mut changed = 0u32;
    let mut idx = 0usize;
    for y in 1..=3u8 {
        for x in 1..=6u8 {
            if b.field.panel(x, y).is_some() && ptypes1[idx] != ptypes0[idx] {
                changed += 1;
            }
            idx += 1;
        }
    }
    out.cracked_or_broke = count_cracked_or_broken(&b).saturating_sub(cracked0);
    out.panel_type_changed = changed;
    out.spawned_obstacle = count_persistent_spawns(&b) > spawns0;

    let rate_delta = (b.gauge.rate as i32 - rate0) as f32 / 32.0;
    let expected_val = gval0 + (undimmed as i32) * rate0;
    let val_jump = ((b.gauge.value as i32 - expected_val) as f32 / CustomGauge::FULL as f32).clamp(-1.0, 1.0);
    out.gauge_delta = (rate_delta + val_jump).clamp(-1.0, 1.0);

    out
}

/// Probe whether `chip` dispels a high-threshold Aura (`barrier_threshold = 255`, `barrier_hp = 255`,
/// `barrier_timer = 0xFFFF`) via Wind / barrier-removal physics (without needing >=255 raw damage).
fn run_aura_probe(base: &Battle, chip: ChipHandle, p0: (u8, u8), p1: (u8, u8)) -> bool {
    let mut b = base.clone();
    place_navi(&mut b, 0, p0.0, p0.1);
    place_navi(&mut b, 1, p1.0, p1.1);
    let Some(r1) = sim::navi_ref(&b, 1) else { return false };
    let Some(c1) = b.objects.get(r1).collision else { return false };
    if !b.collision.in_use(c1) {
        return false;
    }
    {
        let cd = b.collision.get_mut(c1);
        cd.barrier = 3;
        cd.barrier_hp = 255;
        cd.barrier_threshold = 255;
        cd.barrier_timer = 0xFFFF;
        cd.barrier_weak = 0;
    }
    equip_chip(&mut b, chip);
    let mut undimmed = 0u32;
    let mut t = 0u32;
    while undimmed < 55 && t < 200 {
        let mut press = [Keys::empty(); 2];
        if t < 2 {
            press[0] = Keys::A;
        }
        if !sim::step_battle(&mut b, press) {
            break;
        }
        t += 1;
        if !b.is_dimmed() {
            undimmed += 1;
        }
        if let Some(r) = sim::navi_ref(&b, 1)
            && let Some(c) = b.objects.get(r).collision
            && b.collision.in_use(c)
        {
            let cd = b.collision.get(c);
            if cd.barrier == 0x10 {
                return true;
            }
            if !sim::barrier_active(cd.barrier, cd.barrier_hp) {
                // Intake absorbs even a hit that breaks the aura by damage. Only
                // removal clears the threshold byte as well as the HP byte.
                return cd.barrier_threshold == 0;
            }
        }
        if b.round_end().is_some() || !sim::fight_runs(&b) {
            break;
        }
    }
    false
}

fn probe_chip(base: &Battle, chip: ChipHandle) -> [f32; PROBE_WIDTH] {
    let data = base.content.chip(chip);
    if data.traits.contains(nettai_battle::content::ChipTraits::NO_ICON_WHEN_NEXT)
        || (data.codes.is_empty()
            && data.program_advances.is_empty()
            && base.content.chip_links(chip).own_chip_of.is_none()
            && !data.flags.contains(nettai_battle::content::ChipFlags::DARK))
    {
        return [0.0; PROBE_WIDTH];
    }
    let close = run_single_probe(base, chip, (3, 1), (4, 1), false);
    let far = run_single_probe(base, chip, (1, 1), (6, 1), false);
    let off = run_single_probe(base, chip, (2, 1), (5, 2), false);

    // Only run 4th guard-pierce probe if chip actually dealt damage in close or far probe.
    let pierced_guard = if close.dmg > 0.0 {
        run_single_probe(base, chip, (3, 1), (4, 1), true).pierced_guard
    } else if far.dmg > 0.0 {
        run_single_probe(base, chip, (1, 1), (6, 1), true).pierced_guard
    } else {
        false
    };
    // Cover both adjacent and two-panel attacks.
    let dispels_aura = run_aura_probe(base, chip, (3, 1), (4, 1))
        || run_aura_probe(base, chip, (2, 1), (4, 1));

    let hits_max = close.hits.max(far.hits).max(off.hits);
    let startup = [close.startup, far.startup, off.startup]
        .into_iter()
        .flatten()
        .min()
        .map_or(1.0, |s| (s as f32 / 60.0).clamp(0.0, 1.0));
    let recovery = (close.recovery.max(far.recovery) as f32 / 60.0).clamp(0.0, 2.0);
    let area = (close.attacked_enemy_panels | far.attacked_enemy_panels | off.attacked_enemy_panels).count_ones() as f32 / 9.0;
    let stole = close.stole_panels.max(far.stole_panels).max(off.stole_panels);
    let cracked = close.cracked_or_broke.max(far.cracked_or_broke).max(off.cracked_or_broke);
    let pchg = close.panel_type_changed.max(far.panel_type_changed).max(off.panel_type_changed);
    let invis = close.gained_invis || far.gained_invis || off.gained_invis;
    let barrier = close.gained_barrier.max(far.gained_barrier).max(off.gained_barrier);
    let heal = close.healed_hp.max(far.healed_hp).max(off.healed_hp);
    let stun = close.inflicted_stun || far.inflicted_stun || off.inflicted_stun;
    let status = close.inflicted_status || far.inflicted_status || off.inflicted_status;
    let obstacle = close.spawned_obstacle || far.spawned_obstacle || off.spawned_obstacle;
    let gauge = if close.gauge_delta.abs() >= far.gauge_delta.abs() { close.gauge_delta } else { far.gauge_delta };
    let self_mv = close.self_moved || far.self_moved || off.self_moved;
    let opp_mv = close.enemy_moved || far.enemy_moved || off.enemy_moved;
    let interactive = close.interactive || far.interactive || off.interactive;
    let own_dmg = close.own_dmg_taken.max(far.own_dmg_taken).max(off.own_dmg_taken);
    let stripped = close.stripped_ability || far.stripped_ability || off.stripped_ability;

    let any_effect = close.dmg > 0.0
        || far.dmg > 0.0
        || off.dmg > 0.0
        || stole != 0
        || cracked > 0
        || pchg > 0
        || invis
        || barrier > 0.0
        || heal > 0.0
        || stun
        || status
        || obstacle
        || gauge.abs() > 0.15
        || self_mv
        || opp_mv
        || stripped
        || dispels_aura;

    [
        (close.dmg / 400.0).clamp(0.0, 2.0),
        (far.dmg / 400.0).clamp(0.0, 2.0),
        (off.dmg / 400.0).clamp(0.0, 2.0),
        (hits_max as f32 / 8.0).clamp(0.0, 2.0),
        startup,
        recovery,
        area.clamp(0.0, 1.0),
        (stole as f32 / 3.0).clamp(-1.0, 2.0),
        (cracked as f32 / 6.0).clamp(0.0, 2.0),
        (pchg as f32 / 9.0).clamp(0.0, 2.0),
        if invis { 1.0 } else { 0.0 },
        (barrier / 200.0).clamp(0.0, 2.0),
        (heal / 300.0).clamp(0.0, 2.0),
        if stun { 1.0 } else { 0.0 },
        if status { 1.0 } else { 0.0 },
        if obstacle { 1.0 } else { 0.0 },
        gauge,
        if self_mv { 1.0 } else { 0.0 },
        if opp_mv { 1.0 } else { 0.0 },
        if pierced_guard { 1.0 } else { 0.0 },
        if interactive { 1.0 } else { 0.0 },
        if !any_effect { 1.0 } else { 0.0 },
        (own_dmg / 200.0).clamp(0.0, 2.0),
        if stripped { 1.0 } else { 0.0 },
        if dispels_aura { 1.0 } else { 0.0 },
    ]
}

fn compute_profiles(content: &Arc<Content>) -> Vec<[f32; PROBE_WIDTH]> {
    let n = content.defs.chips.len();
    let Some(base) = build_base_battle(content) else {
        return vec![[0.0; PROBE_WIDTH]; n];
    };
    #[cfg(target_arch = "wasm32")]
    let n_threads = 1usize;
    #[cfg(not(target_arch = "wasm32"))]
    let n_threads = std::thread::available_parallelism().map_or(1, |p| p.get()).min(16).min(n.max(1));
    let mut out = vec![[0.0; PROBE_WIDTH]; n];
    if n_threads <= 1 {
        for (i, slot) in out.iter_mut().enumerate() {
            *slot = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| probe_chip(&base, ChipHandle(i as u16))))
                .unwrap_or([0.0; PROBE_WIDTH]);
        }
        return out;
    }
    let chunk = n.div_ceil(n_threads);
    std::thread::scope(|s| {
        for (ci, slice) in out.chunks_mut(chunk).enumerate() {
            let start = ci * chunk;
            let base_ref = &base;
            s.spawn(move || {
                for (j, slot) in slice.iter_mut().enumerate() {
                    let h = ChipHandle((start + j) as u16);
                    *slot = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| probe_chip(base_ref, h)))
                        .unwrap_or([0.0; PROBE_WIDTH]);
                }
            });
        }
    });
    out
}
