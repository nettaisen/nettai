//! Fair, mirrored observation encoder for the AI.
//!
//! Reads strictly what the viewer's console shows (tested byte-for-byte against
//! scrambling enemy hand/folder/screen/setup/rules/RNG and hidden objects),
//! with automatic 25-dim sandbox behavioral chip fingerprinting (`probe.rs`)
//! and direct `CustomScreenChoice` screen state.

use crate::names;
use crate::probe::{self, PROBE_WIDTH};
use crate::spec::{self, chips, forms, general, objects, opp_used, own_folder, panels, rules};
use std::sync::Arc;

/// Rolling ring of the last `spec::LOG_TICKS` ticks' attacked-panel bitmasks (newest first).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AttackHistory {
    pub ticks: [[u64; 2]; spec::LOG_TICKS],
}

impl AttackHistory {
    /// Record the tick just stepped.
    pub fn push(&mut self, b: &Battle) {
        self.ticks.copy_within(0..spec::LOG_TICKS - 1, 1);
        self.ticks[0] = [b.attacked_panels(0), b.attacked_panels(1)];
    }
}

/// Whether `viewer` sees object `r` in `b` (visible this tick, or blinking while flashing/invisible
/// on a side `viewer` is not blind to).
pub fn sees_object(b: &Battle, viewer: u8, r: ObjectRef) -> bool {
    if b.visible_to(r, viewer) {
        return true;
    }
    let o = b.objects.get(r);
    let blinks = o.collision.is_some_and(|c| {
        let f = b.collision.get(c).f1;
        f.intersects(StatusFlags::FLASHING | StatusFlags::INVISIBLE) && !f.contains(StatusFlags::DEAD)
    });
    blinks && b.sees(viewer, o.alliance)
}
use crate::protocol::{self, ButtonEffect};
use crate::sim;
use nettai_battle::actor::ActorStatus;
use nettai_battle::battle::{BattleFlags, fight, mode};
use nettai_battle::collision::{ATTACK_OF, CollisionTypes, StatusFlags};
use nettai_battle::content::{
    ButtonView, ChipClass, ChipCode, ChipData, ChipFlags, ChipMatch, ChipModifier, ChipTraits, ChipUsage, Content,
    DamageFormula, Element, ExtraChipFlags, FormData, Recipe, SecondaryElements, Trap,
};
use nettai_battle::custom::ButtonCell;
use nettai_battle::custom::builder::{self, Marks, Pick};
use nettai_battle::custom::library::Library;
use nettai_battle::custom::screen::{FORM_LIST_ENTRIES, MAX_SELECTIONS, Phase, SLOTS, Screen, SlotKind, SlotState};
use nettai_battle::dimming::DimmingState;
use nettai_battle::field::PanelFlags;
use nettai_battle::hud::CustomGauge;
use nettai_battle::input::CustomScreenChoice;
use nettai_battle::kinds::player::{NaviAction, next_chip_doubles};
use nettai_battle::object::ObjectRef;
use nettai_battle::perspective::TelopName;
use nettai_battle::{Battle, PlayerTick};
use nettai_content_api::{ChipHandle, FieldType, FieldValue, PanelPos, Pool, Registry, Schema};

/// One token set's preallocated arrays.
#[derive(Clone, Debug, PartialEq)]
pub struct SetBuf {
    pub x: Vec<f32>,
    pub ids: Vec<i32>,
    pub mask: Vec<bool>,
}

/// Preallocated observation container for [`encode`].
#[derive(Clone, Debug, PartialEq)]
pub struct Observation {
    pub sets: Vec<SetBuf>,
}

impl Default for Observation {
    fn default() -> Observation {
        Observation::new()
    }
}

impl Observation {
    pub fn new() -> Observation {
        Observation {
            sets: spec::SETS
                .iter()
                .map(|s| SetBuf {
                    x: vec![0.0; s.count * s.width],
                    ids: vec![0; s.count * s.ids],
                    mask: vec![false; s.count],
                })
                .collect(),
        }
    }

    fn clear(&mut self) {
        for (set, buf) in spec::SETS.iter().zip(&mut self.sets) {
            for i in 0..set.count {
                if buf.mask[i] {
                    buf.x[i * set.width..(i + 1) * set.width].fill(0.0);
                    buf.ids[i * set.ids..(i + 1) * set.ids].fill(0);
                    buf.mask[i] = false;
                }
            }
        }
    }

    fn token(&mut self, set: usize, i: usize) -> (&mut [f32], &mut [i32]) {
        let s = spec::SETS[set];
        let buf = &mut self.sets[set];
        buf.mask[i] = true;
        (&mut buf.x[i * s.width..(i + 1) * s.width], &mut buf.ids[i * s.ids..(i + 1) * s.ids])
    }
}

/// Precomputed hashed name IDs, behavioral chip fingerprints, and rules-scalar schema for a game's `Content`.
#[derive(Clone, Debug)]
pub struct Names {
    chips: Vec<[i32; 2]>,
    chip_profiles: Arc<Vec<[f32; PROBE_WIDTH]>>,
    kinds: Vec<[i32; 2]>,
    forms: Vec<[i32; 2]>,
    navis: Vec<[i32; 2]>,
    identities: Vec<[i32; 2]>,
    actions: Vec<[i32; 2]>,
    buttons: Vec<[i32; 2]>,
    panel_types: Vec<[i32; 2]>,
    defs: Vec<(Registry, Vec<[i32; 2]>)>,
    scalars: Vec<Scalar>,
}

#[derive(Clone, Copy, Debug)]
struct Scalar {
    stats: bool,
    top: usize,
    field: Option<usize>,
    elem: Option<(usize, usize)>,
    name: [i32; 2],
}

impl Names {
    pub fn of(content: &Arc<Content>) -> Names {
        let d = &content.defs;
        let keys = |it: &mut dyn Iterator<Item = &str>| it.map(names::ids).collect::<Vec<_>>();
        let mut scalars = Vec::new();
        if let Some(r) = d.rules() {
            scalars_of(d.schema(r.stats), true, &mut scalars);
            scalars_of(d.schema(r.state), false, &mut scalars);
        }
        let defs = [Registry::Chip, Registry::Form, Registry::Navi, Registry::Kind, Registry::Weapon, Registry::Action]
            .into_iter()
            .map(|r| (r, (0..u16::MAX).map_while(|h| nettai_match::ids::key_of(content, r, h)).map(names::ids).collect()))
            .collect();
        Names {
            chips: keys(&mut d.chips.iter().map(|c| c.key.as_str())),
            chip_profiles: probe::chip_profiles(content),
            kinds: keys(&mut d.kinds.iter().map(|c| c.key.as_str())),
            forms: keys(&mut d.forms.iter().map(|c| c.key.as_str())),
            navis: keys(&mut d.navis.iter().map(|c| c.key.as_str())),
            identities: keys(&mut d.identities.iter().map(|c| c.key.as_str())),
            actions: keys(&mut d.actions.iter().map(|c| c.key.as_str())),
            buttons: keys(&mut d.buttons.iter().map(|c| c.name.as_str())),
            panel_types: content.rules.as_ref().map_or_else(Vec::new, |r| keys(&mut r.panels.names.iter().map(String::as_str))),
            defs,
            scalars,
        }
    }

    pub fn chip_profile(&self, h: ChipHandle) -> [f32; PROBE_WIDTH] {
        self.chip_profiles.get(h.0 as usize).copied().unwrap_or([0.0; PROBE_WIDTH])
    }

    pub fn chip_ids(&self) -> &[[i32; 2]] {
        &self.chips
    }

    pub fn all_chip_profiles(&self) -> &[[f32; PROBE_WIDTH]] {
        &self.chip_profiles
    }

    fn chip(&self, h: ChipHandle) -> [i32; 2] {
        self.chips.get(h.0 as usize).copied().unwrap_or_default()
    }

    fn def(&self, r: Registry, h: u16) -> [i32; 2] {
        self.defs.iter().find(|(x, _)| *x == r).and_then(|(_, v)| v.get(h as usize).copied()).unwrap_or_default()
    }
}

fn scalars_of(schema: &Schema, stats: bool, out: &mut Vec<Scalar>) {
    for (top, f) in schema.fields().iter().enumerate() {
        match &f.ty {
            FieldType::Record(inner) => {
                for (j, g) in inner.fields().iter().enumerate() {
                    if is_scalar(&g.ty) {
                        out.push(Scalar { stats, top, field: Some(j), elem: None, name: names::ids(&format!("{}.{}", f.name, g.name)) });
                    }
                }
            }
            FieldType::Array(elem, n) if is_scalar(elem) => {
                for k in 0..*n as usize {
                    out.push(Scalar { stats, top, field: None, elem: Some((k, *n as usize)), name: names::ids(&f.name) });
                }
            }
            ty if is_scalar(ty) => out.push(Scalar { stats, top, field: None, elem: None, name: names::ids(&f.name) }),
            _ => {}
        }
    }
}

fn is_scalar(ty: &FieldType) -> bool {
    matches!(
        ty,
        FieldType::Bool
            | FieldType::U8
            | FieldType::U16
            | FieldType::U32
            | FieldType::I8
            | FieldType::I16
            | FieldType::I32
            | FieldType::Enum(_)
            | FieldType::OptionalU8
            | FieldType::Ref(..)
            | FieldType::Code
            | FieldType::Object
    )
}

/// One publicly observed opponent chip remembered across the round (strictly via telop).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SeenOppChip {
    pub chip: ChipHandle,
    pub count: u8,
    pub last_seen_time: u32,
    pub present: bool,
}

/// Number of recent public fight frames stored in [`MatchMemory`] (`4` ticks apart: `t-0, t-4, t-8, t-12` relative to delayed snapshot).
pub const TEMPORAL_FRAMES: usize = 4;
/// Public features per temporal history frame.
pub const TEMPORAL_FEAT: usize = 24;
/// Flattened `[TEMPORAL_FRAMES, TEMPORAL_FEAT]` public temporal tensor length.
pub const TEMPORAL_FLOATS: usize = TEMPORAL_FRAMES * TEMPORAL_FEAT;

/// Strictly fair per-round public match memory and short temporal fight history.
///
/// Tracks only information visible on the viewer's console:
/// - Opponent chips revealed by `Battle::used_chip_for(viewer)` (card counting across turns).
/// - Recent own & visible opponent panel movement deltas and visible flashing duration.
/// - 60-tick (~1s) own & visible opponent HP-fraction deltas.
#[derive(Clone, Copy, Debug)]
pub struct MatchMemory {
    pub seen: [SeenOppChip; spec::OPP_USED_TOKENS],
    pub opp_chips_seen: u16,
    pub opp_mega_seen: u8,
    pub opp_giga_seen: u8,
    pub opp_dark_seen: u8,
    pub opp_dimming_seen: u8,
    pub opp_zero_dmg_seen: u8,
    last_telop_chip: Option<ChipHandle>,
    last_telop_ticks: u8,
    last_dim_telop_chip: Option<ChipHandle>,
    own_panel: Option<(u8, u8)>,
    pub own_last_delta: [i8; 2],
    pub own_move_age: u16,
    enemy_panel: Option<(u8, u8)>,
    pub enemy_delta1: [i8; 2],
    pub enemy_delta2: [i8; 2],
    pub enemy_move_age: u16,
    pub enemy_flashing_ticks: u16,
    /// Public visual memory: opponent recently showed visible full B-charge glow (buffered release mid-Move).
    pub opp_full_glow_mem: u8,
    hp_ring: [(f32, f32); 16],
    hp_ring_idx: u8,
    hp_ring_len: u8,
    hp_sample_counter: u8,
    last_own_hp: f32,
    last_opp_hp: f32,
    hist_ring: [[f32; TEMPORAL_FEAT]; TEMPORAL_FRAMES],
    hist_ring_idx: u8,
    hist_ring_len: u8,
}

impl Default for MatchMemory {
    fn default() -> MatchMemory {
        MatchMemory {
            seen: [SeenOppChip::default(); spec::OPP_USED_TOKENS],
            opp_chips_seen: 0,
            opp_mega_seen: 0,
            opp_giga_seen: 0,
            opp_dark_seen: 0,
            opp_dimming_seen: 0,
            opp_zero_dmg_seen: 0,
            last_telop_chip: None,
            last_telop_ticks: 0,
            last_dim_telop_chip: None,
            own_panel: None,
            own_last_delta: [0, 0],
            own_move_age: 0,
            enemy_panel: None,
            enemy_delta1: [0, 0],
            enemy_delta2: [0, 0],
            enemy_move_age: 0,
            enemy_flashing_ticks: 0,
            opp_full_glow_mem: 0,
            hp_ring: [(1.0, 1.0); 16],
            hp_ring_idx: 0,
            hp_ring_len: 0,
            hp_sample_counter: 0,
            last_own_hp: 1.0,
            last_opp_hp: 1.0,
            hist_ring: [[0.0; TEMPORAL_FEAT]; TEMPORAL_FRAMES],
            hist_ring_idx: 0,
            hist_ring_len: 0,
        }
    }
}

impl MatchMemory {
    /// Reset short-term per-turn fight movement & HP history when entering custom screen,
    /// while preserving full-round opponent chip card-counting memory.
    pub fn clear_turn_temporal(&mut self) {
        self.own_panel = None;
        self.own_last_delta = [0, 0];
        self.own_move_age = 0;
        self.enemy_panel = None;
        self.enemy_delta1 = [0, 0];
        self.enemy_delta2 = [0, 0];
        self.enemy_move_age = 0;
        self.enemy_flashing_ticks = 0;
        self.opp_full_glow_mem = 0;
        self.hp_ring_idx = 0;
        self.hp_ring_len = 0;
        self.hp_sample_counter = 0;
        self.hist_ring = [[0.0; TEMPORAL_FEAT]; TEMPORAL_FRAMES];
        self.hist_ring_idx = 0;
        self.hist_ring_len = 0;
    }

    /// Advance match memory by one tick using strictly public console state for `viewer`.
    pub fn push(&mut self, b: &Battle, viewer: u8) {
        let me = viewer & 1;
        let them = me ^ 1;
        let mirror_x = |x: u8| if me == 1 { 7u8.wrapping_sub(x) } else { x };

        // 1. Publicly shown dimming chip telops (Mega/Giga/Navi/TimeFreeze; hidden chips stay `TelopName::Hidden`).
        let mut active_dim_chip: Option<ChipHandle> = None;
        for slot in b.telops_for(me).into_iter().flatten() {
            let (t, _) = slot;
            if t.remote
                && let TelopName::Chip(chip) = t.name
            {
                active_dim_chip = Some(chip);
                break;
            }
        }
        if let Some(chip) = active_dim_chip {
            if self.last_dim_telop_chip != Some(chip) {
                self.last_dim_telop_chip = Some(chip);
                self.record_opp_chip(b, chip);
            }
        } else {
            self.last_dim_telop_chip = None;
        }

        // 2. Publicly shown non-dimming used chips (`used_chip_for` ticks count DOWN from `used_chip_ticks`).
        if let Some(u) = b.used_chip_for(me) {
            let is_new = self.last_telop_chip != Some(u.chip) || u.ticks > self.last_telop_ticks;
            self.last_telop_chip = Some(u.chip);
            self.last_telop_ticks = u.ticks;
            if is_new && self.last_dim_telop_chip != Some(u.chip) {
                self.record_opp_chip(b, u.chip);
            }
        } else {
            self.last_telop_chip = None;
            self.last_telop_ticks = 0;
        }

        if sim::fight_runs(b) && !b.is_dimmed() {
            if let Some(op) = sim::navi_panel(b, me) {
                let cur = (mirror_x(op.x), op.y);
                if let Some(prev) = self.own_panel
                    && prev != cur
                {
                    self.own_last_delta = [
                        (cur.0 as i16 - prev.0 as i16).clamp(-5, 5) as i8,
                        (cur.1 as i16 - prev.1 as i16).clamp(-2, 2) as i8,
                    ];
                    self.own_move_age = 0;
                } else {
                    self.own_move_age = self.own_move_age.saturating_add(1);
                }
                self.own_panel = Some(cur);
            }
            let other = b.player(them).filter(|&r| b.objects.is_allocated(r) && seen(b, me, r));
            if let Some(r) = other {
                let p = b.objects.get(r).panel;
                let cur = (mirror_x(p.x), p.y);
                if let Some(prev) = self.enemy_panel
                    && prev != cur
                {
                    self.enemy_delta2 = self.enemy_delta1;
                    self.enemy_delta1 = [
                        (cur.0 as i16 - prev.0 as i16).clamp(-5, 5) as i8,
                        (cur.1 as i16 - prev.1 as i16).clamp(-2, 2) as i8,
                    ];
                    self.enemy_move_age = 0;
                } else {
                    self.enemy_move_age = self.enemy_move_age.saturating_add(1);
                }
                self.enemy_panel = Some(cur);
                let flashing = b.objects.get(r).collision.is_some_and(|ci| {
                    b.collision.get(ci).f1.intersects(StatusFlags::FLASHING | StatusFlags::INVULNERABLE)
                });
                if flashing {
                    self.enemy_flashing_ticks = self.enemy_flashing_ticks.saturating_add(1);
                } else {
                    self.enemy_flashing_ticks = 0;
                }
                let opp_act = b.objects.get(r).actor.map(|aid| b.actors.get(aid));
                let full_glow = opp_act.is_some_and(|a| {
                    a.charge_source == 2
                        && a.charge_shot.is_some()
                        && a.charge_level >= 2
                        && sim::charge_glow_visible_to(b, r, me)
                });
                let in_move_or_idle = opp_act.is_some_and(|a| {
                    matches!(
                        a.navi_action,
                        NaviAction::Idle
                            | NaviAction::Engine(nettai_battle::kinds::player::EngineAction::Move)
                    )
                });
                if full_glow {
                    self.opp_full_glow_mem = 18;
                } else if !in_move_or_idle {
                    self.opp_full_glow_mem = 0;
                } else {
                    self.opp_full_glow_mem = self.opp_full_glow_mem.saturating_sub(1);
                }
            } else {
                self.enemy_move_age = self.enemy_move_age.saturating_add(1);
                self.enemy_flashing_ticks = 0;
                self.opp_full_glow_mem = self.opp_full_glow_mem.saturating_sub(1);
            }

            let own_frac = b.player(me).filter(|&r| b.objects.is_allocated(r)).map_or(self.last_own_hp, |r| {
                let o = b.objects.get(r);
                if o.max_hp > 0 { o.hp as f32 / o.max_hp as f32 } else { 0.0 }
            });
            let opp_frac = other.map_or(self.last_opp_hp, |r| {
                let o = b.objects.get(r);
                if o.max_hp > 0 { o.hp as f32 / o.max_hp as f32 } else { 0.0 }
            });
            self.last_own_hp = own_frac;
            self.last_opp_hp = opp_frac;
            if self.hp_sample_counter == 0 {
                let idx = (self.hp_ring_idx as usize) % 16;
                self.hp_ring[idx] = (own_frac, opp_frac);
                self.hp_ring_idx = ((idx + 1) % 16) as u8;
                if self.hp_ring_len < 16 {
                    self.hp_ring_len += 1;
                }
                // Record strictly public 4-tick-cadence temporal history frame for DAG temporal/delay encoders.
                let mut fr = [0.0f32; TEMPORAL_FEAT];
                if let Some((ox, oy)) = self.own_panel {
                    fr[0] = ox as f32 / 6.0;
                    fr[1] = oy as f32 / 3.0;
                }
                fr[2] = own_frac;
                if let Some(own_r) = b.player(me).filter(|&r| b.objects.is_allocated(r)) {
                    let o = b.objects.get(own_r);
                    if let Some(aid) = o.actor {
                        let a = b.actors.get(aid);
                        match a.navi_action {
                            NaviAction::Idle => fr[3] = 1.0,
                            NaviAction::Engine(nettai_battle::kinds::player::EngineAction::Move) => fr[4] = 1.0,
                            _ => fr[5] = 1.0,
                        }
                        fr[6] = (a.charge_level.min(2) as f32) * 0.5;
                        fr[7] = if a.charge_source == 2 { 1.0 } else { 0.0 };
                    }
                    let st = sim::navi_status(b, me);
                    fr[8] = if st.contains(StatusFlags::INVISIBLE) { 1.0 } else { 0.0 };
                    fr[9] = if st.intersects(StatusFlags::PARALYZED | StatusFlags::FROZEN | StatusFlags::BUBBLED) { 1.0 } else { 0.0 };
                    fr[10] = if st.intersects(StatusFlags::FLASHING | StatusFlags::INVULNERABLE) { 1.0 } else { 0.0 };
                }
                if let Some(r) = other {
                    let o = b.objects.get(r);
                    fr[11] = 1.0;
                    fr[12] = mirror_x(o.panel.x) as f32 / 6.0;
                    fr[13] = o.panel.y as f32 / 3.0;
                    fr[14] = opp_frac;
                    if let Some(aid) = o.actor {
                        let a = b.actors.get(aid);
                        match a.navi_action {
                            NaviAction::Idle => fr[15] = 1.0,
                            NaviAction::Engine(nettai_battle::kinds::player::EngineAction::Move) => fr[16] = 1.0,
                            _ => fr[17] = 1.0,
                        }
                        if a.charge_source == 2 && a.charge_shot.is_some() && sim::charge_glow_visible_to(b, r, me) {
                            fr[18] = (a.charge_level.min(2) as f32) * 0.5;
                        }
                    }
                    let mut opp_atks = 0u8;
                    for slot in 0..nettai_battle::object::SLOTS as u8 {
                        let ar = ObjectRef { pool: Pool::Attack, slot };
                        if b.objects.is_allocated(ar)
                            && b.objects.get(ar).alliance == them
                            && seen(b, me, ar)
                        {
                            opp_atks = opp_atks.saturating_add(1);
                        }
                    }
                    fr[19] = (opp_atks.min(4) as f32) * 0.25;
                    let ost = sim::navi_status(b, them);
                    fr[20] = if ost.contains(StatusFlags::INVISIBLE) { 1.0 } else { 0.0 };
                    fr[21] = if ost.intersects(StatusFlags::PARALYZED | StatusFlags::FROZEN | StatusFlags::BUBBLED) { 1.0 } else { 0.0 };
                    fr[22] = if ost.intersects(StatusFlags::FLASHING | StatusFlags::INVULNERABLE) { 1.0 } else { 0.0 };
                    let o_max = o.max_hp.max(1) as f32;
                    fr[23] = ((sim::navi_barrier_hp(b, them) as f32) / o_max).clamp(0.0, 1.0);
                }
                let hidx = (self.hist_ring_idx as usize) % TEMPORAL_FRAMES;
                self.hist_ring[hidx] = fr;
                self.hist_ring_idx = ((hidx + 1) % TEMPORAL_FRAMES) as u8;
                if self.hist_ring_len < TEMPORAL_FRAMES as u8 {
                    self.hist_ring_len += 1;
                }
            }
            self.hp_sample_counter = (self.hp_sample_counter + 1) & 3;
        }
    }

    fn record_opp_chip(&mut self, b: &Battle, chip: ChipHandle) {
        if (chip.0 as usize) >= b.content.defs.chips.len() {
            return;
        }
        if let Some(pos) = self.seen.iter().position(|e| e.present && e.chip == chip) {
            self.seen[pos].count = self.seen[pos].count.saturating_add(1);
            self.seen[pos].last_seen_time = b.round.battle_time;
            self.seen[..=pos].rotate_right(1);
        } else {
            self.seen.rotate_right(1);
            self.seen[0] = SeenOppChip { chip, count: 1, last_seen_time: b.round.battle_time, present: true };
        }
        let c = b.content.chip(chip);
        self.opp_chips_seen = self.opp_chips_seen.saturating_add(1);
        match c.class {
            ChipClass::Mega => self.opp_mega_seen = self.opp_mega_seen.saturating_add(1),
            ChipClass::Giga => self.opp_giga_seen = self.opp_giga_seen.saturating_add(1),
            _ => {}
        }
        if c.flags.contains(ChipFlags::DARK) {
            self.opp_dark_seen = self.opp_dark_seen.saturating_add(1);
        }
        if c.flags.contains(ChipFlags::DIMMING) {
            self.opp_dimming_seen = self.opp_dimming_seen.saturating_add(1);
        }
        if c.damage == 0 {
            self.opp_zero_dmg_seen = self.opp_zero_dmg_seen.saturating_add(1);
        }
    }

    /// `(own_hp_delta_60, opp_hp_delta_60)` over up to the last 64 undimmed fight ticks.
    pub fn hp_deltas_60(&self) -> (f32, f32) {
        if self.hp_ring_len < 2 {
            return (0.0, 0.0);
        }
        let oldest_idx = if self.hp_ring_len < 16 { 0 } else { (self.hp_ring_idx as usize) % 16 };
        let (old_own, old_opp) = self.hp_ring[oldest_idx];
        ((self.last_own_hp - old_own).clamp(-1.0, 1.0), (self.last_opp_hp - old_opp).clamp(-1.0, 1.0))
    }

    pub fn unique_seen_count(&self) -> usize {
        self.seen.iter().filter(|e| e.present).count()
    }

    /// Return the `[TEMPORAL_FRAMES, TEMPORAL_FEAT]` public temporal history newest-first
    /// (zero-padded for older frames before they have been observed).
    pub fn temporal_flat(&self) -> [f32; TEMPORAL_FLOATS] {
        let mut out = [0.0f32; TEMPORAL_FLOATS];
        let n = (self.hist_ring_len as usize).min(TEMPORAL_FRAMES);
        for k in 0..n {
            let idx = (self.hist_ring_idx as usize + TEMPORAL_FRAMES - 1 - k) % TEMPORAL_FRAMES;
            out[k * TEMPORAL_FEAT..(k + 1) * TEMPORAL_FEAT].copy_from_slice(&self.hist_ring[idx]);
        }
        out
    }
}

/// Viewer-side context outside the raw `Battle` struct.
#[derive(Clone, Copy, Debug)]
pub struct ObservationExtras {
    pub delay: u16,
    pub log: AttackHistory,
    pub refused_slots: u16,
    pub refused_forms: u8,
    pub screen_decisions: u16,
    pub only_ok: bool,
    /// Cached 1-tick probed button effects on the current custom screen (0..SLOTS).
    pub button_effects: [ButtonEffect; SLOTS],
    /// Ticks since the opponent was last observed changing panels (fair delayed tracking).
    pub enemy_stationary_ticks: u32,
    /// Ticks since our own navi last changed panels (breaks deterministic neutral-freeze loops).
    pub own_stationary_ticks: u32,
    /// Fair per-round public opponent chip memory and short temporal history.
    pub memory: MatchMemory,
    /// When true (live single-match `AiController`), parallelize independent `custom_screen_micro_rollout`
    /// hands across CPU cores (bit-for-bit identical to sequential; kept false in multi-game training pools).
    pub parallel_custom_screen_sim: bool,
    /// Set once a party switch has already been requested during this custom screen opening
    /// so the controller never oscillates between two party members on the same screen.
    pub switched_this_screen: bool,
}

impl Default for ObservationExtras {
    fn default() -> ObservationExtras {
        ObservationExtras {
            delay: 0,
            log: AttackHistory::default(),
            refused_slots: 0,
            refused_forms: 0,
            screen_decisions: 0,
            only_ok: false,
            button_effects: [ButtonEffect::None; SLOTS],
            enemy_stationary_ticks: 0,
            own_stationary_ticks: 0,
            memory: MatchMemory::default(),
            parallel_custom_screen_sim: false,
            switched_this_screen: false,
        }
    }
}

/// Legal direct custom-screen actions (`[17]` = 12 slots + 5 form-list entries).
pub fn legal_custom_screen_actions(b: &Battle, viewer: u8, refused_slots: u16, refused_forms: u8, only_ok: bool) -> [bool; spec::SCREEN_ACTIONS] {
    let mut out = [false; spec::SCREEN_ACTIONS];
    if b.round.mode != mode::CUSTOM {
        return out;
    }
    let Some(screen) = b.custom.sides[viewer as usize].screen.as_ref().filter(|s| s.phase == Phase::Choosing) else {
        return out;
    };
    if only_ok {
        for (i, s) in screen.slots.iter().enumerate() {
            if matches!(s.kind, SlotKind::Ok) {
                out[i] = true;
            }
        }
        return out;
    }
    let ls = protocol::legal_slots(screen, refused_slots);
    out[..SLOTS].copy_from_slice(&ls);
    let lf = protocol::legal_forms(b, viewer, refused_forms);
    out[SLOTS..SLOTS + FORM_LIST_ENTRIES].copy_from_slice(&lf);
    // Safety: always ensure OK is legal if nothing else is.
    if !out.iter().any(|&v| v) {
        for (i, s) in screen.slots.iter().enumerate() {
            if matches!(s.kind, SlotKind::Ok) {
                out[i] = true;
            }
        }
    }
    out
}

/// Probe button effects for all currently selectable button slots on `viewer`'s custom screen.
pub fn probe_custom_screen_buttons(b: &Battle, viewer: u8) -> [ButtonEffect; SLOTS] {
    let mut out = [ButtonEffect::None; SLOTS];
    if b.round.mode != mode::CUSTOM {
        return out;
    }
    let Some(screen) = b.custom.sides[viewer as usize].screen.as_ref().filter(|s| s.phase == Phase::Choosing) else {
        return out;
    };
    let ls = protocol::legal_slots(screen, 0);
    for (slot, &legal) in ls.iter().enumerate() {
        if legal && matches!(screen.slots[slot].kind, SlotKind::Button { .. }) {
            out[slot] = protocol::probe_button(b, viewer, slot as u8);
        }
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Rel {
    Own,
    Other,
    Neutral,
}

struct View<'a> {
    b: &'a Battle,
    names: &'a Names,
    me: u8,
    them: u8,
    sees: bool,
    own_pos: Option<(u8, u8)>,   // mirrored (mx, y)
    enemy_pos: Option<(u8, u8)>, // mirrored (mx, y), only when visible
    own_air_shoe: bool,
}

impl View<'_> {
    fn x(&self, x: u8) -> u8 {
        if self.me == 1 { 7u8.wrapping_sub(x) } else { x }
    }

    fn dx(&self, v: f32) -> f32 {
        if self.me == 1 { -v } else { v }
    }

    fn rel(&self, alliance: u8) -> Rel {
        match alliance {
            a if a == self.me => Rel::Own,
            a if a == self.them => Rel::Other,
            _ => Rel::Neutral,
        }
    }

    fn sides(&self, pair: [CollisionTypes; 2], word: CollisionTypes) -> [bool; 2] {
        [word.intersects(pair[self.me as usize]), word.intersects(pair[self.them as usize])]
    }

    fn panel_token(&self, x: u8, y: u8) -> Option<usize> {
        let mx = self.x(x);
        ((1..=6).contains(&mx) && (1..=3).contains(&y)).then(|| (y as usize - 1) * 6 + (mx as usize - 1))
    }
}

fn clip(v: f32, lo: f32, hi: f32) -> f32 {
    v.clamp(lo, hi)
}

fn one_hot(row: &mut [f32], at: usize, n: usize, i: usize) {
    if i < n {
        row[at + i] = 1.0;
    }
}

fn flag(b: bool) -> f32 {
    b as u8 as f32
}

fn put_ids(ids: &mut [i32], at: usize, pair: [i32; 2]) {
    ids[at..at + 2].copy_from_slice(&pair);
}

fn seen(b: &Battle, viewer: u8, r: ObjectRef) -> bool {
    sees_object(b, viewer, r)
}

fn navis(b: &Battle, me: u8, them: u8) -> (Option<ObjectRef>, Option<ObjectRef>) {
    let own = b.player(me).filter(|&r| b.objects.is_allocated(r));
    let other = b.player(them).filter(|&r| b.objects.is_allocated(r) && seen(b, me, r));
    (own, other)
}

/// Encode `viewer`'s fair observation of `b` into `out`.
pub fn encode(b: &Battle, viewer: u8, names: &Names, extra: &ObservationExtras, out: &mut Observation) {
    out.clear();
    let me = viewer & 1;
    let them = me ^ 1;
    let (own, other) = navis(b, me, them);
    let mirror_x = |x: u8| if me == 1 { 7u8.wrapping_sub(x) } else { x };
    let own_pos = own.map(|r| {
        let p: PanelPos = b.objects.get(r).panel;
        (mirror_x(p.x), p.y)
    });
    let enemy_pos = other.map(|r| {
        let p: PanelPos = b.objects.get(r).panel;
        (mirror_x(p.x), p.y)
    });
    let own_air_shoe = sim::navi_status(b, me).intersects(StatusFlags::AIRSHOE | StatusFlags::FLOATSHOE);
    let v = View { b, names, me, them, sees: b.sees(me, them), own_pos, enemy_pos, own_air_shoe };
    encode_general(&v, own, other, extra, out);
    encode_panels(&v, extra, out);
    encode_objects(&v, out);
    encode_chips(&v, extra, out);
    encode_rules(&v, out);
    encode_forms(&v, other, out);
    encode_opp_used(&v, extra, out);
    encode_own_folder(&v, out);
}

/// Fast leaf observation encoder for `FastLeafValue` (skips the 96-token `rules` set).
pub fn encode_fast_leaf(b: &Battle, viewer: u8, names: &Names, extra: &ObservationExtras, out: &mut Observation) {
    out.clear();
    let me = viewer & 1;
    let them = me ^ 1;
    let (own, other) = navis(b, me, them);
    let mirror_x = |x: u8| if me == 1 { 7u8.wrapping_sub(x) } else { x };
    let own_pos = own.map(|r| {
        let p: PanelPos = b.objects.get(r).panel;
        (mirror_x(p.x), p.y)
    });
    let enemy_pos = other.map(|r| {
        let p: PanelPos = b.objects.get(r).panel;
        (mirror_x(p.x), p.y)
    });
    let own_air_shoe = sim::navi_status(b, me).intersects(StatusFlags::AIRSHOE | StatusFlags::FLOATSHOE);
    let v = View { b, names, me, them, sees: b.sees(me, them), own_pos, enemy_pos, own_air_shoe };
    encode_general(&v, own, other, extra, out);
    encode_panels(&v, extra, out);
    encode_objects(&v, out);
    encode_chips(&v, extra, out);
    encode_forms(&v, other, out);
    encode_opp_used(&v, extra, out);
    encode_own_folder(&v, out);
}

fn phase(b: &Battle) -> usize {
    if b.round.mode == mode::CUSTOM {
        0
    } else if b.is_dimmed() {
        2
    } else if b.round.mode == mode::FIGHTING && b.fight.state == fight::FIGHTING {
        1
    } else {
        3
    }
}

fn encode_general(v: &View, own: Option<ObjectRef>, other: Option<ObjectRef>, extra: &ObservationExtras, out: &mut Observation) {
    let b = v.b;
    let (row, ids) = out.token(spec::GENERAL, 0);
    one_hot(row, general::phase, 4, phase(b));
    let side = &b.custom.sides[v.me as usize];
    let screen = side.screen.filter(|_| b.round.mode == mode::CUSTOM);
    if let Some(s) = &screen {
        let i = match s.phase {
            Phase::Choosing => 0,
            Phase::Window { .. } => 1,
            _ if side.sent.is_some() => 3,
            _ => 2,
        };
        one_hot(row, general::screen_phase, 4, i);
    }
    let gauge = b.gauge_for(v.me);
    row[general::gauge] = gauge as f32 / CustomGauge::FULL as f32;
    row[general::gauge + 1] = flag(gauge >= CustomGauge::FULL);
    let late = b.late_turns();
    row[general::turn] = clip(b.round.turn as f32 / 16.0, 0.0, 2.0);
    row[general::turn + 1] = flag(late);
    row[general::turn + 2] = if late { clip(b.fight.turn_timer as f32 / 3600.0, 0.0, 2.0) } else { 0.0 };
    row[general::battle_time] = clip(b.round.battle_time as f32 / 3600.0, 0.0, 5.0);

    let hp = |r: ObjectRef| {
        let o = b.objects.get(r);
        [o.hp as f32 / 1000.0, o.max_hp as f32 / 1000.0, if o.max_hp > 0 { o.hp as f32 / o.max_hp as f32 } else { 0.0 }]
    };
    let mut b_charge_full = false;
    let mut a_charge_full = false;
    let mut own_can_b_charge = false;
    let mut is_tired = false;
    let mut is_exhausted = false;
    if let Some(r) = own {
        row[general::own_hp..general::own_hp + 3].copy_from_slice(&hp(r));
        if let Some(a) = b.objects.get(r).actor.map(|a| b.actors.get(a)) {
            one_hot(row, general::own_charge, 3, a.charge_level as usize);
            one_hot(row, general::own_charge + 3, 3, a.charge_source as usize);
            row[general::own_charge + 6] = clip(a.charge_counter as f32 / 200.0, 0.0, 2.0);
            b_charge_full = a.charge_level >= 2 && a.charge_source == 2;
            a_charge_full = a.charge_level >= 2 && a.charge_source == 1;
            own_can_b_charge = !a.status.contains(ActorStatus::NO_CHARGE) && (a.charge_shot.is_some() || a.b_charge_time.is_some());
            is_tired = a.tired;
            is_exhausted = a.exhausted;
        }
    }
    if let Some(r) = other {
        row[general::other_hp] = 1.0;
        row[general::other_hp + 1..general::other_hp + 4].copy_from_slice(&hp(r));
        if let Some(a) = b.objects.get(r).actor.map(|a| b.actors.get(a))
            && crate::sim::charge_glow_visible_to(b, r, v.me)
        {
            row[general::other_charge] = 1.0;
            one_hot(row, general::other_charge + 1, 3, a.charge_level as usize);
        }
    }
    let s = &b.stats[v.me as usize];
    let stats = [
        s.attack as f32 / 5.0,
        s.rapid as f32 / 5.0,
        s.charge as f32 / 5.0,
        s.custom_level as f32 / 10.0,
        s.mega_level as f32 / 5.0,
        s.giga_level as f32 / 5.0,
        s.reg_up as f32 / 50.0,
        s.max_base_hp as f32 / 1000.0,
    ];
    row[general::own_stats..general::own_stats + 8].copy_from_slice(&stats);
    row[general::chips_left] = b.hands[v.me as usize].remaining() as f32 / 6.0;
    row[general::chips_left + 1] = side.folder.chips.iter().flatten().count() as f32 / 30.0;
    row[general::chips_left + 2] = flag(side.folder.regular_pending);
    for (k, t) in b.telops_for(v.me).iter().enumerate() {
        if let Some((t, _)) = t {
            let at = general::telops + 4 * k;
            row[at] = 1.0;
            row[at + 1] = flag(t.remote);
            row[at + 2] = flag(t.name == TelopName::Hidden);
            row[at + 3] = t.damage as f32 / 400.0;
        }
    }
    if let Some(u) = b.used_chip_for(v.me) {
        row[general::used_chip] = 1.0;
        row[general::used_chip + 1] = u.ticks as f32 / 60.0;
    }
    row[general::delay] = extra.delay as f32 / 30.0;
    if let Some(s) = &screen {
        row[general::screen] = s.selected as f32 / MAX_SELECTIONS as f32;
        row[general::screen + 1] = flag(s.form.is_some());
        row[general::screen + 2] = flag(side.in_custom);
        row[general::screen + 3] = extra.screen_decisions as f32 / 24.0;
        row[general::screen + 4] = flag(s.trade.is_some() || s.hold.is_some());
        row[general::screen + 5] = flag(extra.only_ok);
    }
    row[general::navis] = flag(own.is_some());
    row[general::navis + 1] = flag(other.is_some());
    row[general::navis + 2] = flag(!v.sees);

    // Explicit spatial & tactical summary (all strictly visible).
    let sp = general::spatial;
    if let (Some((ox, oy)), Some((ex, ey))) = (v.own_pos, v.enemy_pos) {
        row[sp] = (ex as i32 - ox as i32) as f32 / 5.0;
        row[sp + 1] = (ey as i32 - oy as i32) as f32 / 2.0;
        row[sp + 2] = flag(oy == ey);
    }
    row[sp + 3] = sim::owned_panel_count(b, v.me) as f32 / 9.0;
    row[sp + 4] = sim::owned_panel_count(b, v.them) as f32 / 9.0;
    row[sp + 5] = clip(extra.enemy_stationary_ticks as f32 / 60.0, 0.0, 3.0);
    row[sp + 6] = flag(b_charge_full);
    row[sp + 7] = flag(a_charge_full);
    row[sp + 8] = flag(sim::a_chargeable(b, v.me));
    row[sp + 9] = flag(b.hands[v.me as usize].next_chip().is_some() && own.is_some_and(|r| next_chip_doubles(b, r)));
    row[sp + 10] = flag(is_tired);
    row[sp + 11] = flag(is_exhausted);
    let can_cut_in = b.is_dimmed()
        && matches!(b.dimming[v.me as usize].state, DimmingState::Idle | DimmingState::Waiting)
        && !b.dimming[v.them as usize].no_cut_in
        && b.dimming[v.them as usize].state == DimmingState::ShowingName
        && b.hands[v.me as usize]
            .next_chip()
            .is_some_and(|c| b.content.chip(c).flags.contains(ChipFlags::DIMMING));
    row[sp + 12] = flag(can_cut_in);

    let se = general::spatial_ext;
    row[se] = flag(own_can_b_charge);
    row[se + 1] = flag(sim::navi_barrier_hp(b, v.me) > 0);
    row[se + 2] = flag(other.is_some() && sim::navi_barrier_hp(b, v.them) > 0);
    if let (Some((ox, oy)), Some((ex, ey))) = (v.own_pos, v.enemy_pos) {
        let md = (ex as i32 - ox as i32).abs() + (ey as i32 - oy as i32).abs();
        row[se + 3] = md as f32 / 8.0;
    }
    row[se + 4] = clip(extra.own_stationary_ticks as f32 / 60.0, 0.0, 3.0);

    // Short temporal fight history (strictly public).
    let tm = general::temporal;
    let mem = &extra.memory;
    row[tm] = mem.own_last_delta[0] as f32 / 5.0;
    row[tm + 1] = mem.own_last_delta[1] as f32 / 2.0;
    row[tm + 2] = clip(mem.own_move_age as f32 / 60.0, 0.0, 3.0);
    row[tm + 3] = mem.enemy_delta1[0] as f32 / 5.0;
    row[tm + 4] = mem.enemy_delta1[1] as f32 / 2.0;
    row[tm + 5] = mem.enemy_delta2[0] as f32 / 5.0;
    row[tm + 6] = mem.enemy_delta2[1] as f32 / 2.0;
    row[tm + 7] = clip(mem.enemy_move_age as f32 / 60.0, 0.0, 3.0);
    let (own_hd60, opp_hd60) = mem.hp_deltas_60();
    row[tm + 8] = own_hd60;
    row[tm + 9] = opp_hd60;
    row[tm + 10] = (own_hd60 - opp_hd60).clamp(-1.0, 1.0);
    row[tm + 11] = clip(mem.enemy_flashing_ticks as f32 / 120.0, 0.0, 2.0);

    // Public opponent chip card-counting summary.
    let om = general::opp_memory;
    row[om] = clip(mem.opp_chips_seen as f32 / 15.0, 0.0, 2.0);
    row[om + 1] = clip(mem.opp_mega_seen as f32 / 5.0, 0.0, 2.0);
    row[om + 2] = clip(mem.opp_giga_seen as f32 / 2.0, 0.0, 2.0);
    row[om + 3] = clip(mem.opp_dark_seen as f32 / 3.0, 0.0, 2.0);
    row[om + 4] = clip(mem.opp_dimming_seen as f32 / 8.0, 0.0, 2.0);
    row[om + 5] = clip(mem.opp_zero_dmg_seen as f32 / 8.0, 0.0, 2.0);
    row[om + 6] = mem.unique_seen_count() as f32 / spec::OPP_USED_TOKENS as f32;
    row[om + 7] = ((30.0 - mem.opp_chips_seen as f32).max(0.0)) / 30.0;

    // Own public NaviCust / Patch Card / battle-inflicted bugs + emotion-window glitch (zero hidden enemy info).
    let ob = general::own_bugs;
    let bg = &s.bugs;
    let glitch = b.consoles[v.me as usize].emotion_window.glitch || b.consoles[v.me as usize].emotion_window_glitch;
    let bug_kinds = [
        bg.processing != 0,
        bg.panel_trail_level != 0,
        bg.buster_blanks != 0,
        bg.hit_status != 0,
        bg.custom_damage != 0,
        bg.emotion != 0,
        bg.hp_drain != 0,
        bg.custom_drain != 0,
        bg.battle_start != 0,
        bg.hand_shrink_turn != 0,
        bg.auto_step != 0,
        glitch,
    ];
    let n_bugs = bug_kinds.iter().filter(|&&k| k).count();
    row[ob] = flag(n_bugs > 0);
    row[ob + 1] = clip(n_bugs as f32 / 6.0, 0.0, 2.0);
    row[ob + 2] = clip(bg.hp_drain as f32 / 7.0, 0.0, 2.0);
    row[ob + 3] = clip(bg.custom_drain as f32 / 7.0, 0.0, 2.0);
    row[ob + 4] = clip(bg.custom_damage as f32 / 200.0, 0.0, 2.0);
    row[ob + 5] = clip(bg.buster_blanks as f32 / 16.0, 0.0, 1.0);
    row[ob + 6] = clip(bg.buster_charged as f32 / 16.0, 0.0, 1.0);
    row[ob + 7] = flag(bg.processing != 0);
    row[ob + 8] = clip(bg.auto_step as f32 / 4.0, 0.0, 2.0);
    row[ob + 9] = clip(bg.panel_trail_level as f32 / 7.0, 0.0, 2.0);
    row[ob + 10] = clip(bg.hit_status as f32 / 3.0, 0.0, 2.0);
    row[ob + 11] = clip(bg.emotion as f32 / 4.0, 0.0, 2.0);
    row[ob + 12] = flag(bg.battle_start != 0);
    row[ob + 13] = flag(bg.hand_shrink_turn != 0);
    row[ob + 14] = flag(bg.status_immunity);
    row[ob + 15] = flag(glitch);

    put_ids(ids, 0, v.names.navis.get(b.stats[v.me as usize].navi.0 as usize).copied().unwrap_or_default());
    if other.is_some() {
        put_ids(ids, 2, v.names.navis.get(b.stats[v.them as usize].navi.0 as usize).copied().unwrap_or_default());
    }
}

const BODY_OF: [CollisionTypes; 2] = [CollisionTypes::BODY_SIDE0, CollisionTypes::BODY_SIDE1];

fn encode_panels(v: &View, extra: &ObservationExtras, out: &mut Observation) {
    let b = v.b;
    let rules = &b.game_rules().panels;
    for y in 1..=3u8 {
        for x in 1..=6u8 {
            let Some(t) = v.panel_token(x, y) else { continue };
            let mx = v.x(x);
            let p = &b.field.panels[y as usize][x as usize];
            let (row, ids) = out.token(spec::PANELS, t);
            row[panels::place] = (mx - 1) as f32 / 5.0;
            row[panels::place + 1] = (y - 1) as f32 / 2.0;
            if let Some(r) = rules.types.get(p.kind.0 as usize) {
                let rule = [
                    flag(r.doubles.is_some()),
                    r.doubles.map_or(0.0, |e| e as f32 / 5.0),
                    r.damage_shift as f32 / 2.0,
                    flag(r.expires.is_some()),
                    flag(r.submerges),
                    flag(r.unbreakable),
                    flag(r.traps),
                    flag(r.cleared_by.is_some()),
                    flag(r.carries.is_some()),
                    flag(r.carries_by_move.is_some()),
                    flag(p.flags.contains(PanelFlags::SOLID)),
                    flag(!r.flags.is_empty()),
                ];
                row[panels::rule..panels::rule + 12].copy_from_slice(&rule);
            }
            put_ids(ids, 0, v.names.panel_types.get(p.kind.0 as usize).copied().unwrap_or_default());
            row[panels::owner] = flag(p.alliance == v.me);
            row[panels::owner + 1] = flag(p.home == v.me);
            row[panels::owner + 2] = flag(p.alliance != p.home);
            row[panels::state] = flag(p.flags.contains(PanelFlags::CRACKED));
            row[panels::state + 1] = flag(p.visible);
            row[panels::state + 2] = clip(p.hole_timer as f32 / 600.0, 0.0, 2.0);
            row[panels::state + 3] = clip(p.timer as f32 / 1800.0, 0.0, 2.0);
            row[panels::state + 4] = flag(p.blink.is_some());
            row[panels::state + 5] = flag(p.return_blink & 0xFF != 0);
            row[panels::highlight] = flag(p.highlight != 0);
            let registered = b.collision.panel_self_flags(x, y);
            let bodies = v.sides(BODY_OF, p.flags.types());
            let attacks = v.sides(ATTACK_OF, registered);
            let on = [
                bodies[0],
                bodies[1] && v.sees,
                p.flags.contains(PanelFlags::FLOATING),
                registered.contains(CollisionTypes::BLOCKER),
                registered.contains(CollisionTypes::NEUTRAL),
                attacks[0],
                attacks[1] && v.sees,
            ];
            for (k, on) in on.into_iter().enumerate() {
                row[panels::on_it + k] = flag(on);
            }
            let bit = 1u64 << (y * 8 + x);
            for (k, tick) in extra.log.ticks.iter().enumerate() {
                row[panels::attacked + 2 * k] = flag(tick[v.me as usize] & bit != 0);
                row[panels::attacked + 2 * k + 1] = flag(tick[v.them as usize] & bit != 0 && v.sees);
            }
            // Explicit relative geometry.
            let rel = panels::rel;
            if let Some((ox, oy)) = v.own_pos {
                row[rel] = (mx as i32 - ox as i32) as f32 / 5.0;
                row[rel + 1] = (y as i32 - oy as i32) as f32 / 2.0;
                row[rel + 4] = flag(y == oy);
            }
            if let Some((ex, ey)) = v.enemy_pos {
                row[rel + 2] = (mx as i32 - ex as i32) as f32 / 5.0;
                row[rel + 3] = (y as i32 - ey as i32) as f32 / 2.0;
                row[rel + 5] = flag(y == ey);
            }
            row[rel + 6] = flag(sim::walkable_panel(b, v.me, x, y, v.own_air_shoe));
        }
    }
}

const STATUS_BITS: [StatusFlags; 21] = [
    StatusFlags::GUARD,
    StatusFlags::INVISIBLE,
    StatusFlags::SUBMERGED,
    StatusFlags::INVULNERABLE,
    StatusFlags::AIRSHOE,
    StatusFlags::FLOATSHOE,
    StatusFlags::MOVING,
    StatusFlags::DEAD,
    StatusFlags::FLASHING,
    StatusFlags::FLINCHING,
    StatusFlags::PARALYZED,
    StatusFlags::SLIDING,
    StatusFlags::BLIND,
    StatusFlags::IMMOBILIZED,
    StatusFlags::CONFUSED,
    StatusFlags::FROZEN,
    StatusFlags::SUPERARMOR,
    StatusFlags::UNDERSHIRT,
    StatusFlags::USING_ACTION,
    StatusFlags::UNTOUCHABLE,
    StatusFlags::BUBBLED,
];

fn encode_objects(v: &View, out: &mut Observation) {
    let b = v.b;
    let mut n = 0;
    for pool in [Pool::Actor, Pool::Attack, Pool::Effect] {
        for r in b.objects.in_order().filter(|r| r.pool == pool) {
            if n == spec::SETS[spec::OBJECTS].count {
                return;
            }
            if !seen(b, v.me, r) {
                continue;
            }
            encode_object(v, r, n, out);
            n += 1;
        }
    }
}

fn encode_object(v: &View, r: ObjectRef, i: usize, out: &mut Observation) {
    let b = v.b;
    let o = b.objects.get(r);
    let (row, ids) = out.token(spec::OBJECTS, i);
    one_hot(row, objects::pool, 3, r.pool as usize);
    let class = if o.actor.is_some() || o.identity.is_some() { b.content.identity(o.identity).class as usize } else { 4 };
    one_hot(row, objects::class, 5, class);
    let rel = v.rel(o.alliance);
    one_hot(row, objects::side, 3, rel as usize);
    let (own_player, other_player) = (b.player(v.me) == Some(r), b.player(v.them) == Some(r));
    row[objects::player] = flag(own_player);
    row[objects::player + 1] = flag(other_player);
    let mx = v.x(o.panel.x);
    row[objects::panel] = mx as f32 / 7.0;
    row[objects::panel + 1] = o.panel.y as f32 / 4.0;
    row[objects::panel + 2] = v.x(o.future_panel.x) as f32 / 7.0;
    row[objects::panel + 3] = o.future_panel.y as f32 / 4.0;
    let (cx, cy) = nettai_battle::kinds::player::panel_coordinates(o.panel.x, o.panel.y);
    let px = |w: i32| w as f32 / 65536.0;
    row[objects::offset] = clip(v.dx(px(o.pos.x - cx)) / 40.0, -4.0, 4.0);
    row[objects::offset + 1] = clip(px(o.pos.y - cy) / 24.0, -4.0, 4.0);
    row[objects::offset + 2] = clip(px(o.pos.z) / 32.0, -4.0, 4.0);
    row[objects::velocity] = clip(v.dx(px(o.vel.x)) / 4.0, -4.0, 4.0);
    row[objects::velocity + 1] = clip(px(o.vel.y) / 4.0, -4.0, 4.0);
    row[objects::velocity + 2] = clip(px(o.vel.z) / 4.0, -4.0, 4.0);
    row[objects::facing] = flag((o.alliance ^ o.flip) & 1 == v.me);
    if o.max_hp > 0 {
        row[objects::hp] = 1.0;
        row[objects::hp + 1] = o.hp as f32 / 1000.0;
        row[objects::hp + 2] = o.max_hp as f32 / 1000.0;
        row[objects::hp + 3] = o.hp as f32 / o.max_hp as f32;
    }
    let collision = o.collision.map(|c| b.collision.get(c));
    let damage = collision.map_or(o.damage & b.game_rules().effects.damage_word.damage, |c| c.self_damage);
    row[objects::damage] = clip(damage as f32 / 400.0, 0.0, 5.0);
    one_hot(row, objects::element, 6, (o.element & 0xF).min(5) as usize);
    for k in 0..4 {
        row[objects::element + 6 + k] = flag(o.element & (0x10 << k) != 0);
    }
    if let Some(c) = collision {
        let t = c.self_flags;
        let attacks = v.sides(ATTACK_OF, t);
        let bodies = v.sides([CollisionTypes::BODY_SIDE0, CollisionTypes::BODY_SIDE1], t);
        let others = v.sides([CollisionTypes::OTHER_BODY_SIDE0, CollisionTypes::OTHER_BODY_SIDE1], t);
        let kinds = [
            true,
            attacks[0],
            attacks[1],
            bodies[0],
            bodies[1],
            others[0] || others[1],
            t.contains(CollisionTypes::NEUTRAL),
            t.contains(CollisionTypes::FLOATING),
            t.contains(CollisionTypes::BLOCKER),
            t & (CollisionTypes::NO_GUARD_SPARK | CollisionTypes::BREAKS_GUARD) == CollisionTypes::NO_GUARD_SPARK | CollisionTypes::BREAKS_GUARD || t.contains(CollisionTypes::BREAK),
            t.contains(CollisionTypes::PIERCING),
            t.contains(CollisionTypes::GROUND_ONLY),
        ];
        for (k, on) in kinds.into_iter().enumerate() {
            row[objects::collision + k] = flag(on);
        }
        for y in 1..=3u8 {
            for x in 1..=6u8 {
                if b.collision.masks[(y * 8 + x) as usize] & c.bit != 0
                    && let Some(t) = v.panel_token(x, y)
                {
                    row[objects::region + t] = 1.0;
                }
            }
        }
        for (k, bit) in STATUS_BITS.iter().enumerate() {
            row[objects::status + k] = flag(c.f1.contains(*bit));
        }
        let b_up = sim::barrier_active(c.barrier, c.barrier_hp);
        let b_amt = if b_up { (c.barrier_hp as u16).max(c.barrier_threshold as u16).max(1) } else { 0 };
        let b_thresh = if b_up { c.barrier_threshold } else { 0 };
        if rel == Rel::Own {
            for (k, t) in c.status_timers.iter().enumerate() {
                row[objects::timers + k] = clip(*t as f32 / 120.0, 0.0, 4.0);
            }
        }
        // The public aura visual distinguishes a damage threshold from barrier HP.
        row[objects::barrier] = flag(b_up);
        row[objects::barrier + 1] = clip(b_amt as f32 / 200.0, 0.0, 2.0);
        row[objects::barrier + 2] = clip(b_thresh as f32 / 200.0, 0.0, 2.0);
    }
    if let Some(a) = o.actor.map(|a| b.actors.get(a)) {
        row[objects::actor] = 1.0;
        let glow = crate::sim::charge_glow_visible_to(b, r, v.me);
        if rel == Rel::Own || glow {
            row[objects::actor + 1] = a.charge_level as f32 / 2.0;
            row[objects::actor + 2] = flag(a.charge_source == 2);
        }
        if rel == Rel::Own {
            row[objects::actor + 3] = a.lockout as f32 / 60.0;
        }
        if rel == Rel::Own || b.chip_hud_for(v.me).opponent {
            row[objects::actor + 4] = o.chips_held as f32 / 6.0;
            row[objects::actor + 5] = 1.0;
        }
        let action = match a.navi_action {
            NaviAction::Entry => 0,
            NaviAction::TakeControl => 1,
            NaviAction::Deletion => 2,
            NaviAction::Flinch => 3,
            NaviAction::Paralysis => 4,
            NaviAction::Drag => 5,
            NaviAction::Freeze => 6,
            NaviAction::Bubble => 7,
            NaviAction::Idle => 8,
            NaviAction::Engine(e) => {
                put_ids(ids, 4, names::debug_ids(&e));
                9
            }
            NaviAction::Content(h) => {
                put_ids(ids, 4, v.names.actions.get(h.0 as usize).copied().unwrap_or_default());
                10
            }
        };
        one_hot(row, objects::action, 11, action);
    }
    row[objects::anim] = o.anim as f32 / 64.0;
    // Relative coords to own navi and visible enemy navi.
    if let Some((ox, oy)) = v.own_pos {
        row[objects::rel] = clip((mx as i32 - ox as i32) as f32 / 5.0, -2.0, 2.0);
        row[objects::rel + 1] = clip((o.panel.y as i32 - oy as i32) as f32 / 2.0, -2.0, 2.0);
    }
    if let Some((ex, ey)) = v.enemy_pos {
        row[objects::rel + 2] = clip((mx as i32 - ex as i32) as f32 / 5.0, -2.0, 2.0);
        row[objects::rel + 3] = clip((o.panel.y as i32 - ey as i32) as f32 / 2.0, -2.0, 2.0);
    }
    put_ids(ids, 0, v.names.kinds.get(o.kind.0 as usize).copied().unwrap_or_default());
    if let Some(h) = o.identity {
        put_ids(ids, 2, v.names.identities.get(h.0 as usize).copied().unwrap_or_default());
    }
}

fn chip_facts(content: &Content, h: ChipHandle, code: Option<u8>, row: &mut [f32]) {
    let def = &content.defs.chips[h.0 as usize];
    let c = &def.record;
    let mut at = chips::facts;
    one_hot(row, at, 6, (c.element as usize).min(5));
    at += 6;
    let class = match c.class {
        ChipClass::Standard => 0,
        ChipClass::Mega => 1,
        ChipClass::Giga => 2,
        ChipClass::Special => 3,
        ChipClass::ProgramAdvance => 4,
    };
    one_hot(row, at, 5, class);
    at += 5;
    if let Some(code) = code {
        one_hot(row, at, 27, code as usize);
    }
    at += 27;
    let usage = match def.usage {
        ChipUsage::Action(_) => 0,
        ChipUsage::Dimming(_) => 1,
        ChipUsage::HandOff(_) => 2,
        ChipUsage::Instant(_) => 3,
    };
    one_hot(row, at, 4, usage);
    at += 4;
    let flags = [
        ChipFlags::DIMMING,
        ChipFlags::HAS_DAMAGE,
        ChipFlags::NAVI,
        ChipFlags::STANDARD_LIBRARY,
        ChipFlags::DAMAGE_SHOWN_VARIABLE,
        ChipFlags::DARK,
        ChipFlags::LIBRARY,
        ChipFlags::VARIABLE_DAMAGE,
    ];
    for (k, bit) in flags.into_iter().enumerate() {
        row[at + k] = flag(c.flags.contains(bit));
    }
    at += 8;
    for (k, bit) in [ExtraChipFlags::RUSH_CANCELS, ExtraChipFlags::MODIFIER, ExtraChipFlags::FREE_SLOT_IN].iter().enumerate() {
        row[at + k] = flag(c.extra_flags.contains(*bit));
    }
    at += 3;
    let traits = [
        ChipTraits::NO_CHAIN,
        ChipTraits::AURA_BONUS,
        ChipTraits::NO_CUT_IN,
        ChipTraits::ELEMENT_SWORD,
        ChipTraits::GOES_WITH_ANY,
        ChipTraits::HIDES_DAMAGE_AS_A,
        ChipTraits::NO_ICON_WHEN_NEXT,
        ChipTraits::NOT_NAMED_ON_USE,
    ];
    for (k, bit) in traits.into_iter().enumerate() {
        row[at + k] = flag(c.traits.contains(bit));
    }
    at += 8;
    let trap = match c.trap {
        None => 0,
        Some(Trap::AntiDamage) => 1,
        Some(Trap::AntiSword) => 2,
        Some(Trap::BodyGuard) => 3,
        Some(Trap::AntiNavi) => 4,
        Some(Trap::AntiRecovery) => 5,
    };
    one_hot(row, at, 6, trap);
    at += 6;
    let modifier = match c.modifier {
        None => 0,
        Some(ChipModifier::AttackPlus) => 1,
        Some(ChipModifier::NaviPlus) => 2,
        Some(ChipModifier::Paralyze) => 3,
        Some(ChipModifier::Uninstall) => 4,
    };
    one_hot(row, at, 5, modifier);
    at += 5;
    let formula = match &c.formula {
        None => 0,
        Some(DamageFormula::OpponentHp) => 1,
        Some(DamageFormula::Gauge { .. }) => 2,
        Some(DamageFormula::HpLost { .. }) => 3,
        Some(DamageFormula::HpLastDigits) => 4,
        Some(DamageFormula::HalfOpponentMaxHp) => 5,
        Some(DamageFormula::NaviLevel { .. }) => 6,
        Some(DamageFormula::Given(_)) => 7,
        Some(DamageFormula::GaugeLevel { .. } | DamageFormula::Count { .. }) => 8,
    };
    one_hot(row, at, 9, formula);
    at += 9;
    row[at] = c.damage as f32 / 400.0;
    row[at + 1] = c.mb as f32 / 100.0;
    row[at + 2] = c.hit_param as f32 / 255.0;
    row[at + 3] = c.lockout as f32 / 60.0;
    at += 4;
    row[at] = flag(!c.program_advances.is_empty());
    row[at + 1] = flag(def.links.own_chip_of.is_some());
    row[at + 2] = c.codes.len() as f32 / 4.0;
    debug_assert_eq!(at + 3, chips::in_hand);
}

fn picks(b: &Battle, side: u8, screen: &Screen, extra: Option<u8>) -> Vec<Pick> {
    let folder = &b.custom.sides[side as usize].folder;
    screen
        .selection()
        .iter()
        .copied()
        .chain(extra)
        .filter_map(|slot| {
            let kind = screen.slots[slot as usize].kind;
            let chip = screen.chip_in(slot, folder)?;
            let offer = screen.offers[slot as usize].filter(|_| matches!(kind, SlotKind::Offered(_)));
            let marks = screen.slots[slot as usize].marks | offer.map_or(Marks::empty(), |o| o.marks);
            Some(Pick {
                chip,
                regular: matches!(kind, SlotKind::Chip { regular: true, .. }),
                marks,
                listed: offer.is_none_or(|o| o.listed),
                coded: true,
            })
        })
        .collect()
}

fn would_build(b: &Battle, side: u8, picks: &[Pick]) -> builder::Built {
    let mut used = b.custom.sides[side as usize].program_advances;
    let own_gauges = b.round.flags.contains(nettai_battle::battle::BattleFlags::OWN_GAUGES);
    builder::build(picks, b.round.turn, &mut used, &*b.content, own_gauges, |id| b.content.chip(id).damage)
}

fn hand_damage(built: &builder::Built) -> f32 {
    (0..6).map_while(|i| built.hand.ids[i].map(|_| (built.hand.damage[i] + built.hand.attack_bonus[i]) as f32)).sum()
}

fn beats_element(attacker: Element, defender: Element) -> bool {
    matches!(
        (attacker, defender),
        (Element::Fire, Element::Wood)
            | (Element::Wood, Element::Elec)
            | (Element::Elec, Element::Aqua)
            | (Element::Aqua, Element::Fire)
    )
}

fn chip_matches_form(c: &ChipData, form: &FormData) -> bool {
    let matches_m = |m: ChipMatch| match m {
        ChipMatch::Element(e) => c.element == e,
        ChipMatch::Family(f) => c.family == f,
    };
    if let Some(cb) = form.chip_bonus
        && c.family == cb.family
        && c.flags.contains(ChipFlags::HAS_DAMAGE)
        && (cb.dimming_chips || !c.flags.contains(ChipFlags::DIMMING))
    {
        return true;
    }
    if form.null_bonus > 0 && c.element == Element::Null && c.flags.contains(ChipFlags::HAS_DAMAGE) {
        return true;
    }
    if form.charged_chips.iter().any(|rule| {
        (c.family == rule.family || (rule.element_swords && c.traits.contains(ChipTraits::ELEMENT_SWORD)))
            && ((c.flags.contains(ChipFlags::HAS_DAMAGE) && !c.flags.contains(ChipFlags::DIMMING)) || !rule.damaging)
            && ((!c.flags.contains(ChipFlags::DIMMING) && !c.flags.contains(ChipFlags::DARK)) || !rule.plain)
    }) {
        return true;
    }
    if form.chip_heals.is_some_and(matches_m) {
        return true;
    }
    if form.paralyzing_chips.contains(&c.family) && c.flags.contains(ChipFlags::HAS_DAMAGE) {
        return true;
    }
    false
}

fn slots_compat(content: &Content, a: nettai_battle::custom::FolderChip, b: nettai_battle::custom::FolderChip) -> bool {
    let ca = content.chip(a.id);
    let cb = content.chip(b.id);
    if ca.traits.contains(ChipTraits::NO_CHAIN) || cb.traits.contains(ChipTraits::NO_CHAIN) {
        return false;
    }
    a.id == b.id
        || a.code == b.code
        || a.code == ChipCode::ASTERISK
        || b.code == ChipCode::ASTERISK
        || ca.traits.contains(ChipTraits::GOES_WITH_ANY)
        || cb.traits.contains(ChipTraits::GOES_WITH_ANY)
}

/// Enumerate legal Program Advance pick sequences (slot indices in exact recipe order) currently
/// buildable on `viewer`'s custom screen, using strictly public dealt/selected slots and engine
/// `content.program_advances()` recipes (zero heuristics, zero game-specific rules).
pub fn find_legal_pa_sequences(b: &Battle, viewer: u8) -> Vec<Vec<usize>> {
    let mut out = Vec::new();
    if b.round.mode != mode::CUSTOM {
        return out;
    }
    let side = &b.custom.sides[viewer as usize];
    let Some(screen) = side.screen.as_ref().filter(|s| s.phase == Phase::Choosing) else {
        return out;
    };
    let content = &*b.content;
    let mut dealt_pool: Vec<(usize, nettai_battle::custom::FolderChip)> = Vec::with_capacity(10);
    for sl in 0..SLOTS {
        let st = &screen.slots[sl];
        if matches!(st.kind, SlotKind::Chip { .. } | SlotKind::Offered(_))
            && matches!(st.state, SlotState::Selectable | SlotState::Selected)
            && let Some(fc) = screen.chip_in(sl as u8, &side.folder)
        {
            dealt_pool.push((sl, fc));
        }
    }
    if dealt_pool.len() < 3 {
        return out;
    }
    let own_gauges = b.round.flags.contains(BattleFlags::OWN_GAUGES);
    let once_pa = content.layout().program_advances.once_a_round;
    let selected_prefix: Vec<usize> = screen.selection().iter().map(|&p| p as usize).collect();
    for pa in content.program_advances() {
        if pa.operation_battle_only && !own_gauges {
            continue;
        }
        if pa.recipe.len() > MAX_SELECTIONS || pa.recipe.len() > dealt_pool.len() {
            continue;
        }
        let pa_idx = content.advance_index(pa.result);
        if once_pa && pa_idx < 64 && (side.program_advances.0 & (1u64 << pa_idx)) != 0 {
            continue;
        }
        if let Some(seq) = find_pa_slot_indices(&dealt_pool, &pa.recipe) {
            // If some chips are already selected, only keep PAs whose prefix matches the current selection
            // (or can start after the current selection within MAX_SELECTIONS).
            let matches_prefix = selected_prefix.is_empty()
                || (seq.len() > selected_prefix.len() && seq[..selected_prefix.len()] == selected_prefix[..])
                || (selected_prefix.len() + seq.len() <= MAX_SELECTIONS
                    && seq.iter().all(|s| screen.slots[*s].state == SlotState::Selectable));
            if matches_prefix && !out.contains(&seq) {
                out.push(seq);
                if out.len() >= 4 {
                    break;
                }
            }
        }
    }
    out
}

fn find_pa_slot_indices(dealt: &[(usize, nettai_battle::custom::FolderChip)], recipe: &Recipe) -> Option<Vec<usize>> {
    match recipe {
        Recipe::Sequence(ids) => {
            let mut used = [false; SLOTS];
            let mut out = Vec::with_capacity(ids.len());
            for &want in ids {
                let idx = (0..dealt.len()).find(|&i| !used[i] && dealt[i].1.id == want)?;
                used[idx] = true;
                out.push(dealt[idx].0);
            }
            Some(out)
        }
        Recipe::CodeRun { chip, count } => {
            let len = *count as usize;
            let matches: Vec<(usize, u8)> = dealt.iter().filter(|(_, c)| c.id == *chip).map(|&(sl, c)| (sl, c.code.0)).collect();
            if matches.len() < len {
                return None;
            }
            let star = ChipCode::ASTERISK.0;
            for start_code in 0..=26u8.saturating_sub(len as u8) {
                let mut used = vec![false; matches.len()];
                let mut out = Vec::with_capacity(len);
                let mut stars = 0;
                let mut ok = true;
                for offset in 0..len {
                    let want = start_code + offset as u8;
                    if let Some(i) = (0..matches.len()).find(|&i| !used[i] && matches[i].1 == want) {
                        used[i] = true;
                        out.push(matches[i].0);
                    } else if stars == 0
                        && let Some(i) = (0..matches.len()).find(|&i| !used[i] && matches[i].1 == star)
                    {
                        used[i] = true;
                        stars += 1;
                        out.push(matches[i].0);
                    } else {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    return Some(out);
                }
            }
            None
        }
    }
}

fn encode_chips(v: &View, extra: &ObservationExtras, out: &mut Observation) {
    let b = v.b;
    let content = &*b.content;
    // Own hand in fight (next chip first).
    let hand = &b.hands[v.me as usize];
    for (k, i) in (hand.cursor as usize..6).enumerate() {
        let Some(id) = hand.ids[i] else { break };
        let (row, ids) = out.token(spec::CHIPS, k);
        row[chips::role] = 1.0;
        row[chips::hand_place] = k as f32 / 6.0;
        let code = hand.selection[i].filter(|s| s.id == id).map(|s| s.code.0);
        chip_facts(content, id, code, row);
        row[chips::in_hand] = (hand.damage[i] + hand.attack_bonus[i]) as f32 / 400.0;
        row[chips::in_hand + 1] = hand.attack_bonus[i] as f32 / 100.0;
        for (bit, mark) in [Marks::REGULAR, Marks::PARALYZE, Marks::UNINSTALL].into_iter().enumerate() {
            row[chips::in_hand + 2 + bit] = flag(hand.modifiers[i].contains(mark));
        }
        row[chips::probe..chips::probe + PROBE_WIDTH].copy_from_slice(&v.names.chip_profile(id));
        put_ids(ids, 0, v.names.chip(id));
    }

    // Custom screen slots (direct CustomScreenChoice).
    let side = &b.custom.sides[v.me as usize];
    if let Some(screen) = side.screen.filter(|_| b.round.mode == mode::CUSTOM) {
        let legal = legal_custom_screen_actions(b, v.me, extra.refused_slots, extra.refused_forms, extra.only_ok);
        let base = picks(b, v.me, &screen, None);
        let base_built = would_build(b, v.me, &base);
        let base_damage = hand_damage(&base_built);

        // Precompute purely public combinatorial facts over the visible dealt screen slots:
        // compatible code/name groups, dealable Program Advances, FormOffer unlocks, and active-form match.
        let mut dealt_sel: Vec<(usize, nettai_battle::custom::FolderChip)> = Vec::with_capacity(10);
        let mut dealt_pool: Vec<(usize, nettai_battle::custom::FolderChip)> = Vec::with_capacity(10);
        for sl in 0..SLOTS {
            let st = &screen.slots[sl];
            if matches!(st.kind, SlotKind::Chip { .. } | SlotKind::Offered(_))
                && let Some(fc) = screen.chip_in(sl as u8, &side.folder)
            {
                if st.state == SlotState::Selectable {
                    dealt_sel.push((sl, fc));
                    dealt_pool.push((sl, fc));
                } else if st.state == SlotState::Selected {
                    dealt_pool.push((sl, fc));
                }
            }
        }
        let mut in_pa = [false; SLOTS];
        let mut pa_dmg = [0.0f32; SLOTS];
        let own_gauges = b.round.flags.contains(BattleFlags::OWN_GAUGES);
        let once_pa = content.layout().program_advances.once_a_round;
        let max_total = MAX_SELECTIONS;
        if dealt_pool.len() >= 3 {
            for pa in content.program_advances() {
                if pa.operation_battle_only && !own_gauges {
                    continue;
                }
                if pa.recipe.len() > max_total || pa.recipe.len() > dealt_pool.len() {
                    continue;
                }
                let pa_idx = content.advance_index(pa.result);
                if once_pa && (pa_idx < 64 && (side.program_advances.0 & (1u64 << pa_idx)) != 0) {
                    continue;
                }
                if let Some(pa_slots) = find_pa_slot_indices(&dealt_pool, &pa.recipe) {
                    let dmg = content.chip(pa.result).damage as f32;
                    for &sl in &pa_slots {
                        in_pa[sl] = true;
                        pa_dmg[sl] = pa_dmg[sl].max(dmg);
                    }
                }
            }
        }

        // Purely public FormOffer unlock probe (only when base form, selected==0, and FormOffer button exists).
        let mut unlocks_offer = [false; SLOTS];
        let mut unlocks_alt = [false; SLOTS];
        let offer_btn = (0..SLOTS).find(|&sl| {
            matches!(
                screen.slots[sl].kind,
                SlotKind::Button { button, cell }
                    if cell != ButtonCell::Right && content.defs.button(button).view == Some(ButtonView::FormOffer)
            )
        });
        if let Some(btn_sl) = offer_btn
            && screen.selected == 0
            && screen.form.is_none()
            && screen.trade.is_none()
            && b.form(v.me as usize).base
        {
            let clean = sim::sanitize_battle(b, v.me, 0);
            for &(sl, fc) in &dealt_sel {
                if !legal[sl] || matches!(content.chip(fc.id).class, ChipClass::Giga | ChipClass::ProgramAdvance) {
                    continue;
                }
                let mut copy = clean.clone();
                let mut both = [PlayerTick::default(); 2];
                both[v.me as usize] = PlayerTick::default().with_choice(Some(CustomScreenChoice::Pick(sl as u8)));
                if sim::step_ticks(&mut copy, both)
                    && copy.custom.sides[v.me as usize].screen.is_some_and(|after| after.slots[btn_sl].state == SlotState::Selectable)
                    && let Some(offer) = copy.offer(v.me)
                    && offer.form.is_some()
                {
                    unlocks_offer[sl] = true;
                    unlocks_alt[sl] = offer.alternate;
                }
            }
        }

        let active_form = screen
            .form
            .or_else(|| b.offer(v.me).and_then(|o| o.form).filter(|_| screen.trade.is_some()))
            .map(|h| content.form(h))
            .unwrap_or_else(|| b.form(v.me as usize));
        let rem_picks = MAX_SELECTIONS.saturating_sub(screen.selected as usize).max(1);

        for slot in 0..SLOTS {
            let s = &screen.slots[slot];
            let (row, ids) = out.token(spec::SLOTS, slot);
            row[chips::role + 1] = 1.0;
            one_hot(row, chips::slot, 12, slot);
            let kind = match s.kind {
                SlotKind::Chip { .. } => 0,
                SlotKind::Offered(_) => 1,
                SlotKind::Ok => 2,
                SlotKind::Button { button, .. } => {
                    put_ids(ids, 0, v.names.buttons.get(button.0 as usize).copied().unwrap_or_default());
                    3
                }
                SlotKind::Empty => 4,
                SlotKind::Hidden => 5,
            };
            let at = chips::on_screen;
            one_hot(row, at, 6, kind);
            let state = match s.state {
                SlotState::Selectable => 0,
                SlotState::Unavailable => 1,
                SlotState::Selected => 2,
            };
            one_hot(row, at + 6, 3, state);
            row[at + 9] = screen.selection().iter().position(|&p| p as usize == slot).map_or(0.0, |p| (p + 1) as f32 / 5.0);
            row[at + 10] = s.uses_left as f32 / 3.0;
            row[at + 11] = flag(!s.marks.is_empty());
            row[at + 12] = flag(s.attached.is_some());
            row[at + 13] = flag(matches!(s.kind, SlotKind::Chip { regular: true, .. }));
            row[at + 14] = flag(screen.offers[slot].is_some_and(|o| o.shades));

            row[chips::pointer] = flag(legal[slot]);
            row[chips::pointer + 1] = flag(extra.refused_slots & (1 << slot) != 0);

            let eff_idx = match extra.button_effects[slot] {
                ButtonEffect::None => 0,
                ButtonEffect::Form(_) => 1,
                ButtonEffect::Redeal => 2,
                ButtonEffect::AttachedMark => 3,
                ButtonEffect::Other => 4,
            };
            one_hot(row, chips::button_effect, 5, eff_idx);

            let chip = screen
                .chip_in(slot as u8, &side.folder)
                .or_else(|| s.face.map(|f| nettai_battle::custom::FolderChip::new(f, nettai_battle::content::ChipCode(0))));
            if let Some(c) = chip {
                chip_facts(content, c.id, matches!(s.kind, SlotKind::Chip { .. } | SlotKind::Offered(_)).then_some(c.code.0), row);
                row[chips::probe..chips::probe + PROBE_WIDTH].copy_from_slice(&v.names.chip_profile(c.id));
                put_ids(ids, 0, v.names.chip(c.id));
            }
            if s.state == SlotState::Selectable
                && matches!(s.kind, SlotKind::Chip { .. } | SlotKind::Offered(_))
                && let Some(c) = chip
            {
                let with = picks(b, v.me, &screen, Some(slot as u8));
                let built = would_build(b, v.me, &with);
                if let Some(pa) = built.program_advance.filter(|pa| base_built.program_advance.is_none_or(|old| old.chip != pa.chip)) {
                    row[chips::would_be] = 1.0;
                    row[chips::would_be + 1] = content.chip(pa.chip).damage as f32 / 400.0;
                }
                row[chips::would_be + 2] = clip((hand_damage(&built) - base_damage) / 400.0, -5.0, 5.0);
                let last = base.last().map(|p| p.chip.id);
                row[chips::would_be + 3] = flag(builder::stays_unfolded(content, last, c.id));

                // Purely public screen_synergy facts (zero heuristics).
                let mut compat_dmgs: [f32; 10] = [0.0; 10];
                let mut compat_n = 0usize;
                let mut same_id_n = 0usize;
                for &(osl, ofc) in &dealt_sel {
                    if osl == slot {
                        continue;
                    }
                    if ofc.id == c.id {
                        same_id_n += 1;
                    }
                    if slots_compat(content, c, ofc) {
                        compat_dmgs[compat_n] = content.chip(ofc.id).damage as f32;
                        compat_n += 1;
                    }
                }
                compat_dmgs[..compat_n].sort_by(|a, b| b.total_cmp(a));
                let group_dmg = content.chip(c.id).damage as f32
                    + compat_dmgs[..compat_n.min(rem_picks.saturating_sub(1))].iter().sum::<f32>();
                let syn = chips::screen_synergy;
                row[syn] = clip(compat_n as f32 / 5.0, 0.0, 2.0);
                row[syn + 1] = clip(group_dmg / 600.0, 0.0, 3.0);
                row[syn + 2] = clip(same_id_n as f32 / 4.0, 0.0, 2.0);
                row[syn + 3] = flag(in_pa[slot]);
                row[syn + 4] = clip(pa_dmg[slot] / 600.0, 0.0, 2.0);
                row[syn + 5] = flag(unlocks_offer[slot]);
                row[syn + 6] = flag(unlocks_alt[slot]);
                row[syn + 7] = flag(chip_matches_form(content.chip(c.id), active_form));
            }
        }
    }

    // Other side's last used chip as shown by telop.
    if let Some(u) = b.used_chip_for(v.me) {
        let (row, ids) = out.token(spec::CHIPS, spec::USED_TOKEN);
        row[chips::role + 2] = 1.0;
        chip_facts(content, u.chip, None, row);
        row[chips::used] = 1.0;
        row[chips::used + 1] = u.damage as f32 / 400.0;
        row[chips::used + 2] = u.bonus as f32 / 100.0;
        row[chips::used + 3] = flag(u.doubled);
        row[chips::probe..chips::probe + PROBE_WIDTH].copy_from_slice(&v.names.chip_profile(u.chip));
        put_ids(ids, 0, v.names.chip(u.chip));
    }
}

fn encode_rules(v: &View, out: &mut Observation) {
    let b = v.b;
    let defs = &b.content.defs;
    let Some(r) = defs.rules() else { return };
    let stats_schema = defs.schema(r.stats);
    let stats = &b.stats[v.me as usize].game;
    let state = b.rules_state(v.me);
    let mut n = 0;
    for s in &v.names.scalars {
        if n == spec::SETS[spec::RULES].count {
            return;
        }
        let value = if s.stats {
            if stats.id() != r.stats {
                continue;
            }
            place(stats_schema, s).map(|p| (stats.get_at(p), p.ty().zero()))
        } else {
            let Some((schema, block)) = state else { continue };
            place(schema, s).map(|p| (block.get_at(p), p.ty().zero()))
        };
        let Some((value, zero)) = value else { continue };
        if value == zero {
            continue;
        }
        let (row, ids) = out.token(spec::RULES, n);
        n += 1;
        row[rules::source + (!s.stats) as usize] = 1.0;
        put_ids(ids, 0, s.name);
        let (ty, number, enumed): (usize, Option<i64>, Option<u8>) = match value {
            FieldValue::Bool(x) => (0, Some(x as i64), None),
            FieldValue::U8(x) => (1, Some(x as i64), None),
            FieldValue::U16(x) => (1, Some(x as i64), None),
            FieldValue::U32(x) => (1, Some(x as i64), None),
            FieldValue::I8(x) => (1, Some(x as i64), None),
            FieldValue::I16(x) => (1, Some(x as i64), None),
            FieldValue::I32(x) => (1, Some(x as i64), None),
            FieldValue::OptionalU8(x) => (1, x.map(|x| x as i64), None),
            FieldValue::Enum(x) => (2, None, Some(x)),
            FieldValue::Ref(d) => {
                if let Some((reg, h)) = d {
                    put_ids(ids, 2, v.names.def(reg, h));
                }
                (3, d.map(|_| 1), None)
            }
            FieldValue::Code(c) => (4, c.map(|c| (c as i64 - b'A' as i64).clamp(0, 26)), None),
            FieldValue::Object(o) => (5, o.map(|_| 1), None),
            _ => (5, None, None),
        };
        row[rules::ty + ty] = 1.0;
        if let Some(x) = number {
            let x = x as f32;
            row[rules::value] = flag(x != 0.0);
            row[rules::value + 1] = clip(x / 100.0, -10.0, 10.0);
            row[rules::value + 2] = x.signum() * x.abs().ln_1p() / 8.0;
        }
        if let Some(e) = enumed {
            row[rules::value] = 1.0;
            row[rules::value + 3] = e as f32 / 8.0;
        }
        if let Some((k, len)) = s.elem {
            row[rules::place] = 1.0;
            row[rules::place + 1] = k as f32 / len as f32;
        }
    }
}

fn place<'s>(schema: &'s Schema, s: &Scalar) -> Option<nettai_content_api::Place<'s>> {
    let mut p = schema.place(s.top);
    if let Some(j) = s.field {
        p = p.field_at(j);
    }
    match s.elem {
        Some((k, _)) => p.elem(k),
        None => Some(p),
    }
}

fn encode_forms(v: &View, other: Option<ObjectRef>, out: &mut Observation) {
    let b = v.b;
    let content = &*b.content;
    let side = &b.custom.sides[v.me as usize];
    let enemy_elem = other.map(|_| content.form(b.stats[v.them as usize].form).element);
    let mut dealt_chips: Vec<&ChipData> = Vec::new();
    let mut folder_chips: Vec<&ChipData> = Vec::new();
    if b.round.mode == mode::CUSTOM
        && let Some(screen) = side.screen
    {
        for sl in 0..SLOTS {
            if screen.slots[sl].state == SlotState::Selectable
                && matches!(screen.slots[sl].kind, SlotKind::Chip { .. } | SlotKind::Offered(_))
                && let Some(fc) = screen.chip_in(sl as u8, &side.folder)
            {
                dealt_chips.push(content.chip(fc.id));
            }
        }
    }
    // Always compute remaining own-folder chip synergy for active & reserve forms (100% own deck info).
    for fc in side.folder.chips.iter().flatten() {
        folder_chips.push(content.chip(fc.id));
    }
    let mut n = 0;
    let mut put = |out: &mut Observation, form: nettai_content_api::FormHandle, role: usize, window: Option<[f32; 3]>| {
        if n == spec::SETS[spec::FORMS].count {
            return;
        }
        let (row, ids) = out.token(spec::FORMS, n);
        n += 1;
        row[forms::role + role] = 1.0;
        if let Some(w) = window {
            row[forms::window..forms::window + 3].copy_from_slice(&w);
        }
        let f = content.form(form);
        let mut at = forms::facts;
        one_hot(row, at, 6, (f.element as usize).min(5));
        at += 6;
        let weak = [SecondaryElements::BREAK, SecondaryElements::WIND, SecondaryElements::CURSOR, SecondaryElements::SWORD];
        for (k, bit) in weak.into_iter().enumerate() {
            row[at + k] = flag(f.weakness.contains(bit));
        }
        at += 4;
        row[at] = flag(f.base);
        row[at + 1] = f.buster_bonus as f32 / 5.0;
        row[at + 2] = flag(f.chip_bonus.is_some());
        row[at + 3] = f.null_bonus as f32 / 50.0;
        row[at + 4] = f.charged_chips.len() as f32 / 4.0;
        if role != 1 {
            let fs = forms::form_synergy;
            if !dealt_chips.is_empty() {
                let dm = dealt_chips.iter().filter(|&&c| chip_matches_form(c, f)).count();
                row[fs] = clip(dm as f32 / 5.0, 0.0, 2.0);
            }
            if !folder_chips.is_empty() {
                let fm = folder_chips.iter().filter(|&&c| chip_matches_form(c, f)).count();
                row[fs + 1] = clip(fm as f32 / 15.0, 0.0, 2.0);
            }
            if let Some(ee) = enemy_elem {
                row[fs + 2] = flag(beats_element(f.element, ee));
                row[fs + 3] = flag(beats_element(ee, f.element));
            }
        }
        put_ids(ids, 0, v.names.forms.get(form.0 as usize).copied().unwrap_or_default());
    };
    put(out, b.stats[v.me as usize].form, 0, None);
    if other.is_some() {
        put(out, b.stats[v.them as usize].form, 1, None);
    }
    // Always expose own persistent form list (e.g. remaining vs spent EXE6 Crosses) in both CUSTOM
    // and FIGHTING so StateEval & Transformer can plan Cross conservation across turns.
    if let Some(list) = b.form_list(v.me) {
        for k in 0..(list.count as usize).min(list.forms.len()) {
            if let Some(f) = list.forms[k] {
                let w = [k as f32 / 5.0, flag(list.marked[k]), flag(list.chosen == Some(k as u8))];
                put(out, f, 2, Some(w));
            }
        }
    }
    if b.round.mode == mode::CUSTOM
        && b.custom.sides[v.me as usize].screen.is_some()
        && let Some(f) = b.offer(v.me).and_then(|o| o.form)
    {
        put(out, f, 2, None);
    }
}

fn encode_opp_used(v: &View, extra: &ObservationExtras, out: &mut Observation) {
    let content = &*v.b.content;
    let now = v.b.round.battle_time;
    let mut n = 0usize;
    for (idx, entry) in extra.memory.seen.iter().enumerate() {
        if !entry.present || (entry.chip.0 as usize) >= content.defs.chips.len() {
            continue;
        }
        if n >= spec::OPP_USED_TOKENS {
            break;
        }
        let c = content.chip(entry.chip);
        let (row, ids) = out.token(spec::OPP_USED, n);
        let class = match c.class {
            ChipClass::Standard => 0,
            ChipClass::Mega => 1,
            ChipClass::Giga => 2,
            ChipClass::Special => 3,
            ChipClass::ProgramAdvance => 4,
        };
        one_hot(row, opp_used::class, 5, class);
        one_hot(row, opp_used::element, 6, (c.element as usize).min(5));
        let st = opp_used::stats;
        row[st] = clip(c.damage as f32 / 400.0, 0.0, 5.0);
        row[st + 1] = flag(c.flags.contains(ChipFlags::DIMMING));
        row[st + 2] = flag(c.flags.contains(ChipFlags::DARK));
        row[st + 3] = flag(c.damage == 0);
        row[st + 4] = clip(entry.count as f32 / 4.0, 0.0, 2.0);
        row[st + 5] = clip(now.saturating_sub(entry.last_seen_time) as f32 / 1800.0, 0.0, 2.0);
        row[st + 6] = flag(idx == 0);
        row[opp_used::probe..opp_used::probe + PROBE_WIDTH].copy_from_slice(&v.names.chip_profile(entry.chip));
        put_ids(ids, 0, v.names.chip(entry.chip));
        n += 1;
    }
}

fn encode_own_folder(v: &View, out: &mut Observation) {
    let b = v.b;
    let content = &*b.content;
    let side = &b.custom.sides[v.me as usize];
    // Exclude slots currently dealt on the Custom Screen so `own_folder` represents strictly
    // undrawn chips still remaining deeper in the viewer's own folder (zero hidden enemy info).
    let mut dealt_mask = 0u32;
    if b.round.mode == mode::CUSTOM
        && let Some(screen) = side.screen
    {
        for sl in &screen.slots {
            if let SlotKind::Chip { index, .. } = sl.kind
                && (index as u32) < 32
            {
                dealt_mask |= 1u32 << index;
            }
        }
    }
    let mut grouped: Vec<(ChipHandle, u8)> = Vec::with_capacity(24);
    for (idx, fc_opt) in side.folder.chips.iter().enumerate() {
        if idx < 32 && (dealt_mask & (1u32 << idx)) != 0 {
            continue;
        }
        let Some(fc) = fc_opt else { continue };
        if (fc.id.0 as usize) >= content.defs.chips.len() {
            continue;
        }
        if let Some((_, cnt)) = grouped.iter_mut().find(|(cid, _)| *cid == fc.id) {
            *cnt = cnt.saturating_add(1);
        } else {
            grouped.push((fc.id, 1));
        }
    }
    if grouped.len() > spec::OWN_FOLDER_TOKENS {
        grouped.sort_by(|&(a, ca), &(b_id, cb)| {
            let da = content.chip(a);
            let db = content.chip(b_id);
            let pa = matches!(da.class, ChipClass::Mega | ChipClass::Giga) || da.flags.contains(ChipFlags::DARK);
            let pb = matches!(db.class, ChipClass::Mega | ChipClass::Giga) || db.flags.contains(ChipFlags::DARK);
            pb.cmp(&pa)
                .then(cb.cmp(&ca))
                .then(db.damage.cmp(&da.damage))
                .then(a.0.cmp(&b_id.0))
        });
    }
    let active_form = content.form(b.stats[v.me as usize].form);
    for (n, &(cid, count)) in grouped.iter().take(spec::OWN_FOLDER_TOKENS).enumerate() {
        let c = content.chip(cid);
        let (row, ids) = out.token(spec::OWN_FOLDER, n);
        let class = match c.class {
            ChipClass::Standard => 0,
            ChipClass::Mega => 1,
            ChipClass::Giga => 2,
            ChipClass::Special => 3,
            ChipClass::ProgramAdvance => 4,
        };
        one_hot(row, own_folder::class, 5, class);
        one_hot(row, own_folder::element, 6, (c.element as usize).min(5));
        let st = own_folder::stats;
        row[st] = clip(c.damage as f32 / 400.0, 0.0, 5.0);
        row[st + 1] = flag(c.flags.contains(ChipFlags::DIMMING));
        row[st + 2] = flag(c.flags.contains(ChipFlags::DARK));
        row[st + 3] = flag(c.damage == 0);
        row[st + 4] = clip(count as f32 / 4.0, 0.0, 2.0);
        row[st + 5] = flag(chip_matches_form(c, active_form));
        row[own_folder::probe..own_folder::probe + PROBE_WIDTH].copy_from_slice(&v.names.chip_profile(cid));
        put_ids(ids, 0, v.names.chip(cid));
    }
}
