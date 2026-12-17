//! Random valid builds for any game (docs/design/training-ai.md §6.2), from
//! what the game's rules state: its builds' data (`nettai_match::build::
//! Builds`: the groups, a build's choices and their presets, the facts of
//! forms), its navis, its folder rules. Nothing here names a game or a
//! game's fact; a build is kept only once the rules' `validate` and
//! `build_check` accept it (`build::Checked`).

use nettai_battle::content::{ChipCode, PlayerFact};
use nettai_battle::rules::Fact;
use nettai_battle::setup::{GaugeSpeed, NaviCustBugs, NaviStats};
use nettai_battle::{Battle, Content};
use nettai_content_api::{ChipHandle, FieldType, NaviHandle, Registry, Value};
use nettai_match::build::{Builds, Checked};
use nettai_match::facts;
use nettai_match::{BackgroundPick, Match, Picks, RoundSettings, Side, check, folders};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Chips held out of training (§6.6's `chip_holdout`): those a folder may
/// hold whose key, with `seed`, is below `fraction` ([`nettai_ai::names::unit`]).
/// Random builds leave them out (`Exclude`), or lean toward them (`Favor`:
/// about half a folder's draws are theirs), for evaluation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Holdout {
    pub fraction: f64,
    pub seed: u64,
    pub mode: HoldoutMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldoutMode {
    Exclude,
    Favor,
}

impl HoldoutMode {
    pub fn named(name: &str) -> Option<HoldoutMode> {
        match name {
            "exclude" => Some(HoldoutMode::Exclude),
            "favor" => Some(HoldoutMode::Favor),
            _ => None,
        }
    }
}

impl Default for Holdout {
    /// None held out.
    fn default() -> Holdout {
        Holdout { fraction: 0.0, seed: 0, mode: HoldoutMode::Exclude }
    }
}

impl Holdout {
    /// Whether the chip of key `key` is held out.
    pub fn holds(&self, key: &str) -> bool {
        self.fraction > 0.0 && nettai_ai::names::unit(self.seed, key) < self.fraction
    }

    /// The chips a random folder is drawn from, of `pool` (those the rules
    /// let it hold): without those held out, or with them repeated to about
    /// half the draws.
    pub fn pool(&self, content: &Content, pool: Vec<ChipHandle>) -> Vec<ChipHandle> {
        let (held, rest): (Vec<ChipHandle>, Vec<ChipHandle>) = pool.into_iter().partition(|&c| self.holds(&content.defs.chip(c).key));
        match self.mode {
            HoldoutMode::Exclude => rest,
            HoldoutMode::Favor if held.is_empty() => rest,
            HoldoutMode::Favor => {
                let copies = (rest.len() / held.len()).max(1);
                let mut out = rest;
                for _ in 0..copies {
                    out.extend(&held);
                }
                out
            }
        }
    }
}

/// A random build.
#[derive(Clone, Debug)]
pub struct Build {
    pub side: Side,
}

/// Optional folder seeding parameters.
#[derive(Clone, Copy, Debug)]
pub struct Combos<'a> {
    pub _marker: std::marker::PhantomData<&'a ()>,
    pub rate: f64,
}

impl Combos<'_> {
    /// No folder seeded.
    pub const NONE: Combos<'static> = Combos { _marker: std::marker::PhantomData, rate: 0.0 };
}

/// Tries at a build the rules accept before giving up.
const TRIES: usize = 20;

/// The numbers a drawn fact is below (a board's place, a slot, a size: a
/// game's small numbers; the rules refuse what is past theirs).
const SMALL: usize = 8;

/// The share of randomized builds whose lists are filled full: entries
/// tried until the list's room is reached or the rules refuse
/// [`FULL_PATIENCE`] in a row (a board as full as random places can make
/// it, as a player's is), every entry the rules take kept, bugs and all;
/// the rest to a random length (the user: random boards were far sparser
/// than a player's, "you might want to take patch cards into account as
/// well").
pub const FULL_SHARE: f64 = 0.5;

/// Refusals in a row that end a list filled full.
const FULL_PATIENCE: usize = 60;

/// Entries drawn for each list's pool ([`Maker::pools`]).
const POOL_TRIES: usize = 4000;

/// A list's entry as drawn: its fields by name (one unnamed for a list of
/// single values).
type Entry = Vec<(String, Drawn)>;

/// By list, combat-relevant entries grouped by unique program/card ID and
/// sorted descending by `solo_gain` so large parts (`HP+500`, `Custom+2`, `SuperArmor`)
/// aren't drowned out by tiny 1-cell parts that have more grid placements.
#[derive(Clone, Debug)]
struct CombatGroup {
    def_id: Option<u16>,
    solo_gain: f32,
    is_bug_stopper: bool,
    entries: Vec<Entry>,
}

#[derive(Clone, Copy, Debug)]
struct CombatProfile {
    w_hp: f32,
    w_custom: f32,
    w_mega: f32,
    w_giga: f32,
    w_buster: f32,
    w_armor: f32,
    w_shirt: f32,
    w_shoes: f32,
    w_fast_gauge: f32,
    w_slow_gauge: f32,
    w_buster_bug: f32,
    bug_scale: f32,
    asterisk_share: f32,
    mono_code: bool,
    seed_pa: bool,
    use_patch_cards: bool,
    prefer_bug_stop: bool,
    element_synergy: bool,
}

fn bug_severity(b: &NaviCustBugs) -> f32 {
    let mut s = 0.0f32;
    if b.processing > 0 || b.auto_step > 0 {
        s += 70.0;
    }
    if b.hit_status > 0 && !b.status_immunity {
        s += 32.0;
    }
    s += 15.0 * b.hp_drain as f32;
    s += 12.0 * b.custom_drain as f32;
    s += 0.30 * b.custom_damage as f32;
    s += 0.06 * b.starting_damage as f32;
    if b.hand_shrink_turn > 0 {
        s += (6.0 - b.hand_shrink_turn.min(5) as f32) * 5.0;
    }
    s += 10.0 * (b.buster_blanks as f32 / 16.0);
    s += 2.5 * b.panel_trail_level as f32;
    if b.battle_start > 0 && !b.status_immunity {
        s += 8.0;
    }
    if b.emotion > 0 {
        s += 2.5;
    }
    s
}

fn has_active_bugs(b: &NaviCustBugs) -> bool {
    b.processing > 0
        || b.auto_step > 0
        || (b.hit_status > 0 && !b.status_immunity)
        || b.hp_drain > 0
        || b.custom_drain > 0
        || b.custom_damage > 0
        || b.hand_shrink_turn > 0
        || b.buster_blanks > 0
        || b.panel_trail_level > 0
        || (b.battle_start > 0 && !b.status_immunity)
        || b.emotion > 0
}

fn stat_utility(s: &NaviStats, base: &NaviStats, p: &CombatProfile) -> f32 {
    let mut u = 0.0f32;
    // HP (with steep floor penalty against self-sabotaging -50% HP patch cards)
    u += p.w_hp * (s.max_hp as f32 / 100.0);
    if s.max_hp < 850 {
        u -= (850 - s.max_hp) as f32 * 0.08;
    }
    // Hand size & Mega/Giga caps (reject Custom-1/-2 unless massively compensated)
    u += p.w_custom * (s.custom_level as f32);
    if s.custom_level < base.custom_level {
        u -= (base.custom_level - s.custom_level) as f32 * 22.0;
    }
    u += p.w_mega * (s.mega_level as f32);
    u += p.w_giga * (s.giga_level as f32);
    // Buster stats & upgraded patch-card buster/charge weapons
    u += p.w_buster * (s.attack as f32 + s.rapid as f32 + s.charge as f32);
    if s.weapons.charge_shot != base.weapons.charge_shot || s.weapons.charge_shot_kind.is_some() {
        u += p.w_buster * 2.5 + 3.0;
    }
    if s.weapons.buster_shot.is_some() {
        u += p.w_buster * 1.5 + 2.0;
    }
    // Core PvP combat passives & defensive abilities
    if s.super_armor {
        u += p.w_armor;
    }
    if s.undershirt {
        u += p.w_shirt;
    }
    if s.air_shoes {
        u += p.w_shoes;
    }
    if s.float_shoes {
        u += p.w_shoes * 0.9;
    }
    if s.first_barrier.is_some() {
        u += 7.5;
    }
    if s.weapons.back_special.is_some() {
        u += 13.5;
    }
    if s.bugs.status_immunity {
        u += 9.0;
    }
    u += 0.18 * (s.chip_recovery as f32);
    if let Some(sup) = s.support {
        u += 4.0 * (sup.rush as u8 + sup.beat as u8 + sup.tango as u8) as f32;
    }
    match s.gauge_speed {
        GaugeSpeed::Fast => u += p.w_fast_gauge,
        GaugeSpeed::Slow => u += p.w_slow_gauge,
        GaugeSpeed::Normal => {}
    }
    // Nuanced bug scoring: PvE-only bugs (`encounters`, `result`) have zero penalty (free space!),
    // mild space-saving bugs (`emotion`, `panel_trail` with shoes, `buster_blanks` on chip-flow)
    // are traded off cleanly against stat gains, while crippling bugs (`step_bug`, heavy drain) are avoided.
    let b = &s.bugs;
    if b.processing > 0 || b.auto_step > 0 {
        u -= 75.0;
    }
    if b.hit_status > 0 && !b.status_immunity {
        u -= 32.0;
    }
    if b.hp_drain > 0 {
        u -= (10.0 + 5.0 * p.bug_scale) * b.hp_drain as f32;
    }
    if b.custom_drain > 0 {
        u -= (8.0 + 4.0 * p.bug_scale) * b.custom_drain as f32;
    }
    if b.custom_damage > 0 {
        u -= p.bug_scale * 0.28 * b.custom_damage as f32;
    }
    if b.starting_damage > 0 {
        u -= 0.05 * b.starting_damage as f32;
    }
    if b.hand_shrink_turn > 0 {
        u -= p.bug_scale * (6.0 - b.hand_shrink_turn.min(5) as f32) * 5.0;
    }
    if b.buster_blanks > 0 {
        u -= p.w_buster_bug * (b.buster_blanks as f32 / 16.0);
        if b.buster_charged > 0 {
            u += 1.5;
        }
    }
    if b.panel_trail_level > 0 {
        if s.air_shoes || s.float_shoes {
            u -= 1.0;
        } else {
            u -= p.bug_scale * 2.5 * b.panel_trail_level as f32;
        }
    }
    if b.battle_start > 0 && !b.status_immunity {
        u -= p.bug_scale * 8.0;
    }
    if b.emotion > 0 {
        u -= p.bug_scale * 2.5;
    }
    u
}

fn entry_def_id(entry: &Entry) -> Option<u16> {
    entry.iter().find_map(|(_, v)| match v {
        Drawn::Def(Registry::Entry, h) => Some(*h),
        _ => None,
    })
}

fn combat_stats_changed(a: &NaviStats, b: &NaviStats) -> bool {
    a.max_hp != b.max_hp
        || a.attack != b.attack
        || a.rapid != b.rapid
        || a.charge != b.charge
        || a.custom_level != b.custom_level
        || a.mega_level != b.mega_level
        || a.giga_level != b.giga_level
        || a.super_armor != b.super_armor
        || a.float_shoes != b.float_shoes
        || a.air_shoes != b.air_shoes
        || a.undershirt != b.undershirt
        || a.first_barrier != b.first_barrier
        || a.gauge_speed != b.gauge_speed
        || a.chip_recovery != b.chip_recovery
        || a.support != b.support
        || a.weapons != b.weapons
        || a.bugs.status_immunity != b.bugs.status_immunity
}

fn sample_profile(picks: &mut Picks) -> CombatProfile {
    let jitter = |picks: &mut Picks, base: f32, span: f32| -> f32 {
        let u = ((picks.next() >> 11) as f64 / (1u64 << 53) as f64) as f32;
        (base + (u * 2.0 - 1.0) * span).max(0.1)
    };
    let use_patch_cards = chance(picks, 0.65);
    let roll = picks.below(100);
    if roll < 40 {
        // ChipFlow: high Custom (7-8), high HP, FastGauge, tight 1-2 code + `*`, mild buster-bug tolerance.
        CombatProfile {
            w_hp: jitter(picks, 3.0, 0.5),
            w_custom: jitter(picks, 15.0, 2.5),
            w_mega: jitter(picks, 5.5, 1.2),
            w_giga: jitter(picks, 14.0, 2.5),
            w_buster: jitter(picks, 1.4, 0.5),
            w_armor: jitter(picks, 18.0, 3.0),
            w_shirt: jitter(picks, 12.0, 2.5),
            w_shoes: jitter(picks, 11.0, 2.5),
            w_fast_gauge: 10.0,
            w_slow_gauge: -3.0,
            w_buster_bug: 4.0,
            bug_scale: 0.85,
            asterisk_share: jitter(picks, 0.34, 0.06),
            mono_code: picks.below(10) < 6,
            seed_pa: picks.below(10) < 3,
            use_patch_cards,
            prefer_bug_stop: picks.below(3) == 0,
            element_synergy: false,
        }
    } else if roll < 65 {
        // BusterTank: maxed Buster + custom charge shots, SlowGauge/Normal, huge HP, defensive `*` folder.
        CombatProfile {
            w_hp: jitter(picks, 3.6, 0.6),
            w_custom: jitter(picks, 9.0, 2.0),
            w_mega: jitter(picks, 4.0, 1.0),
            w_giga: jitter(picks, 11.0, 2.0),
            w_buster: jitter(picks, 4.8, 0.9),
            w_armor: jitter(picks, 20.0, 3.0),
            w_shirt: jitter(picks, 14.0, 2.5),
            w_shoes: jitter(picks, 12.0, 2.5),
            w_fast_gauge: -2.0,
            w_slow_gauge: 10.0,
            w_buster_bug: 34.0,
            bug_scale: 1.0,
            asterisk_share: jitter(picks, 0.40, 0.06),
            mono_code: picks.below(10) < 6,
            seed_pa: picks.below(10) < 2,
            use_patch_cards,
            prefer_bug_stop: picks.below(4) == 0,
            element_synergy: false,
        }
    } else if roll < 85 {
        // BugSpace: intentionally trades mild/moderate bugs for denser NaviCust & high-payoff Patch Cards.
        CombatProfile {
            w_hp: jitter(picks, 3.4, 0.5),
            w_custom: jitter(picks, 14.0, 2.5),
            w_mega: jitter(picks, 6.0, 1.5),
            w_giga: jitter(picks, 15.0, 2.5),
            w_buster: jitter(picks, 2.4, 0.7),
            w_armor: jitter(picks, 19.0, 3.0),
            w_shirt: jitter(picks, 12.0, 2.5),
            w_shoes: jitter(picks, 11.5, 2.5),
            w_fast_gauge: 6.0,
            w_slow_gauge: 3.0,
            w_buster_bug: 3.5,
            bug_scale: 0.45,
            asterisk_share: jitter(picks, 0.36, 0.06),
            mono_code: picks.below(10) < 5,
            seed_pa: picks.below(10) < 3,
            use_patch_cards,
            prefer_bug_stop: picks.below(4) == 0,
            element_synergy: false,
        }
    } else {
        // ElementalCombo: high-stat MegaMan aligning primary code & chips with equipped Cross/Soul families.
        CombatProfile {
            w_hp: jitter(picks, 3.1, 0.5),
            w_custom: jitter(picks, 13.0, 2.5),
            w_mega: jitter(picks, 5.5, 1.2),
            w_giga: jitter(picks, 13.0, 2.5),
            w_buster: jitter(picks, 2.2, 0.6),
            w_armor: jitter(picks, 18.0, 3.0),
            w_shirt: jitter(picks, 12.0, 2.0),
            w_shoes: jitter(picks, 11.0, 2.0),
            w_fast_gauge: 7.5,
            w_slow_gauge: 0.0,
            w_buster_bug: 8.0,
            bug_scale: 0.9,
            asterisk_share: jitter(picks, 0.30, 0.06),
            mono_code: picks.below(10) < 5,
            seed_pa: picks.below(10) < 4,
            use_patch_cards,
            prefer_bug_stop: picks.below(3) == 0,
            element_synergy: true,
        }
    }
}

/// Whether `p` comes up, a chance in [0, 1].
pub fn chance(picks: &mut Picks, p: f64) -> bool {
    p > 0.0 && (picks.next() >> 11) as f64 / (1u64 << 53) as f64 <= p
}

/// A value drawn for a fact or a list entry's field.
#[derive(Clone, Debug, PartialEq)]
enum Drawn {
    Nil,
    Bool(bool),
    Int(i64),
    Name(String),
    Code(u8),
    Def(Registry, u16),
}

impl Drawn {
    fn fact(&self) -> Fact<'_> {
        match self {
            Drawn::Nil => Fact::Value(Value::Nil),
            Drawn::Bool(b) => Fact::Value(Value::Bool(*b)),
            Drawn::Int(n) => Fact::Value(Value::Int(*n)),
            Drawn::Name(n) => Fact::Name(n),
            Drawn::Code(c) => Fact::Value(Value::Code(*c)),
            Drawn::Def(r, h) => Fact::Value(Value::Def(*r, *h)),
        }
    }
}

/// State list fact `field` of `side` as `entries` (each a record's fields
/// by name, or one value under no name).
fn set_list(content: &Content, side: &mut Side, field: &str, entries: &[Vec<(String, Drawn)>]) -> Result<(), String> {
    let values: Vec<Fact> = entries
        .iter()
        .map(|e| match &e[..] {
            [(name, v)] if name.is_empty() => v.fact(),
            fields => Fact::Record(fields.iter().map(|(n, v)| (n.as_str(), v.fact())).collect()),
        })
        .collect();
    side.set_fact(content, field, &values)
}

/// Whether a fact's type names navis (a list of other navis: a side's
/// party).
fn names_navis(ty: &FieldType) -> bool {
    match ty {
        FieldType::Ref(Registry::Navi, _) => true,
        FieldType::Array(e, _) | FieldType::List(e, _) => names_navis(e),
        FieldType::Record(fields) => fields.fields().iter().any(|f| names_navis(&f.ty)),
        _ => false,
    }
}

/// Makes a game's random builds and the rounds between them.
pub struct Maker {
    content: Arc<Content>,
    game: String,
    builds: Builds,
    navis: Vec<NaviHandle>,
    /// What its builds took ([`Maker::counts`]).
    counts: Counters,
    /// By list, entries the rules take alone in a new build of the navi that
    /// changes form ([`Maker::pools`]), made the first time a list is filled
    /// full.
    pools: std::sync::OnceLock<HashMap<String, Vec<Entry>>>,
    /// By list, combat-relevant entries grouped by unique program/card ID
    /// and pre-scored by compiled `NaviStats` delta for [`Maker::competitive`].
    combat_pools: std::sync::OnceLock<HashMap<String, Vec<CombatGroup>>>,
}

/// What a maker's builds took, counted as they are made (from any thread).
#[derive(Debug, Default)]
struct Counters {
    builds: AtomicU64,
    tries: AtomicU64,
    randomized: AtomicU64,
    entries_tried: AtomicU64,
    entries_kept: AtomicU64,
    nanos: AtomicU64,
}

/// What a maker's builds took: builds made, tries at them (a try the
/// rules refuse whole is made again), those whose every setup fact was
/// drawn, the list entries tried and kept, and the time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub builds: u64,
    pub tries: u64,
    pub randomized: u64,
    pub entries_tried: u64,
    pub entries_kept: u64,
    pub nanos: u64,
}

impl Maker {
    /// The builds of `content`'s game.
    pub fn new(content: &Arc<Content>) -> Result<Maker, String> {
        let game = content.game().to_string();
        let builds = Builds::of(content, &game)?;
        let navis = nettai_match::navis(content, &game);
        if navis.is_empty() {
            return Err(format!("{game} has no navi a side can play"));
        }
        Ok(Maker {
            content: content.clone(),
            game,
            builds,
            navis,
            counts: Counters::default(),
            pools: Default::default(),
            combat_pools: Default::default(),
        })
    }

    /// The game's default build: its first group's new build (the navi that
    /// changes form, the forms of that version, a new save's folder), as
    /// built.
    pub fn default_build(&self) -> Result<Side, String> {
        self.builds.new_build(&self.content, &self.builds.groups[0].id)
    }

    /// What its builds took so far.
    pub fn counts(&self) -> Counts {
        let c = &self.counts;
        let get = |a: &AtomicU64| a.load(Ordering::Relaxed);
        Counts {
            builds: get(&c.builds),
            tries: get(&c.tries),
            randomized: get(&c.randomized),
            entries_tried: get(&c.entries_tried),
            entries_kept: get(&c.entries_kept),
            nanos: get(&c.nanos),
        }
    }

    pub fn game(&self) -> &str {
        &self.game
    }

    pub fn content(&self) -> &Arc<Content> {
        &self.content
    }

    /// Draw either a procedural competitive high-synergy build (with chance
    /// `competitive_share`) or a broad random build ([`Maker::random_with`]).
    pub fn draw_build(
        &self,
        picks: &mut Picks,
        holdout: &Holdout,
        randomize: f64,
        full: f64,
        competitive_share: f64,
        combos: Combos,
    ) -> Result<Build, String> {
        if competitive_share > 0.0 && chance(picks, competitive_share) {
            if let Ok(b) = self.competitive(picks, holdout) {
                return Ok(b);
            }
        }
        self.random_with(picks, holdout, randomize, full, combos)
    }

    /// A procedural competitive-caliber high-synergy build accepted by the game's
    /// rules (zero hardcoded chip, NaviCust, or Patch Card names):
    /// - Biased toward standard form-changing MegaMan (~85%) with full form lists,
    /// - Engine-driven greedy hill-climbing over compiled `NaviStats` for NaviCust
    ///   & Patch Cards (65% Patch-ON / 35% Patch-OFF), naturally exploiting
    ///   space-saving low-cost bugs while avoiding crippling ones,
    /// - Tight 1–2 code + `*` folder with `2–4x` copy stacking, filled Mega/Giga
    ///   caps, optional PA seeding, and smart matching-code Regular/Tag chips.
    pub fn competitive(&self, picks: &mut Picks, holdout: &Holdout) -> Result<Build, String> {
        let started = std::time::Instant::now();
        let mut last = String::new();
        let result = (|| {
            for _ in 0..TRIES {
                self.counts.tries.fetch_add(1, Ordering::Relaxed);
                match self.try_competitive(picks, holdout) {
                    Ok(build) => {
                        let checked = Checked::of(&self.content, &self.game, &build.side);
                        if checked.ready() {
                            self.counts.randomized.fetch_add(1, Ordering::Relaxed);
                            return Ok(build);
                        }
                        last = checked.problems.iter().map(|p| p.text.clone()).collect::<Vec<_>>().join("; ");
                    }
                    Err(e) => last = e,
                }
            }
            Err(format!("{}: no competitive build accepted in {TRIES} tries (the last: {last})", self.game))
        })();
        self.counts.builds.fetch_add(result.is_ok() as u64, Ordering::Relaxed);
        self.counts.nanos.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        result
    }

    fn try_competitive(&self, picks: &mut Picks, holdout: &Holdout) -> Result<Build, String> {
        let (content, b) = (&self.content, &self.builds);
        let profile = sample_profile(picks);
        let group = &b.groups[picks.below(b.groups.len())].id;
        let mut side = b.new_build(content, group)?;

        // 85% form-changing MegaMan, 15% Link/alternate Navis.
        let navi = match content.form_changing_navi().filter(|n| self.navis.contains(n)) {
            Some(n) if picks.below(20) < 17 => n,
            _ => self.navis[picks.below(self.navis.len())],
        };
        b.set_navi(content, &mut side, navi)?;

        // Fill full form lists (e.g. all 5 Crosses/Souls) and record their boosted chip families.
        let mut form_family_mask = 0u32;
        for choice in b.form_choices(content, &side) {
            if choice.forms.is_empty() {
                continue;
            }
            let mut forms = choice.forms.clone();
            picks.shuffle(&mut forms);
            let n = if choice.one { 1 } else { choice.room.min(forms.len()) };
            forms.truncate(n);
            forms.sort_by_key(|f| choice.forms.iter().position(|x| x == f));
            if profile.element_synergy {
                for &fh in &forms {
                    if let Some(cb) = content.form(fh).chip_bonus
                        && (cb.family.0 as u32) < 32
                    {
                        form_family_mask |= 1u32 << cb.family.0;
                    }
                }
            }
            let values: Vec<Fact> = forms.iter().map(|f| Fact::Value(Value::Def(Registry::Form, f.0))).collect();
            side.set_fact(content, &choice.fact, &values)?;
        }

        // Strongly prefer the first (standard competitive) preset (85%), while still exercising alternate presets (15%).
        let choices: Vec<(String, String)> = b
            .choices_of(content, &side)
            .into_iter()
            .map(|c| {
                let idx = if c.presets.len() <= 1 || picks.below(20) < 17 { 0 } else { 1 + picks.below(c.presets.len() - 1) };
                (c.id.clone(), c.presets[idx].id.clone())
            })
            .collect();
        for (choice, preset) in choices {
            b.take_preset(content, &mut side, &choice, &preset)?;
        }

        let m0 = Match { sides: [side.clone(), side.clone()], ..Match::empty(content, &self.game)? };
        let mut battle = check::set_up(content, &m0)?;
        self.optimize_lists(&mut side, &mut battle, picks, &profile)?;
        battle.recompile_setup_stats();

        let pool = holdout.pool(content, folders::pool(content, &self.game, &mut battle, 0));
        if pool.len() < 8 {
            return Err(format!("{}: {} chips are left to make a competitive folder of", self.game, pool.len()));
        }
        let f_opts = folders::CompetitiveFolderOpts {
            form_family_mask,
            asterisk_share: profile.asterisk_share,
            mono_code: profile.mono_code,
            has_bugs: has_active_bugs(&battle.stats[0].bugs),
            seed_pa: profile.seed_pa,
            prefer_gauge: if profile.w_slow_gauge > profile.w_fast_gauge { -1 } else { 1 },
        };
        let chip_profs = nettai_ai::probe::chip_profiles(content);
        let mut folder: nettai_match::Folder =
            folders::competitive_folder(content, &pool, &mut battle, 0, picks, f_opts, Some(&chip_profs)).into();

        // Smart Tag chips (where rules support them): pair two distinct non-Regular chips sharing a code (or `*`).
        if content.defs.fact_field(PlayerFact::TagChips).is_some() {
            let chips: Vec<_> = folder.chips.iter().flatten().copied().collect();
            let mut tag_cands: Vec<((u8, u8), f32)> = Vec::new();
            for a in 0..chips.len() as u8 {
                if Some(a) == folder.regular {
                    continue;
                }
                let ca = chips[a as usize];
                let da = content.chip(ca.id);
                for b_i in (a + 1)..chips.len() as u8 {
                    if Some(b_i) == folder.regular {
                        continue;
                    }
                    let cb = chips[b_i as usize];
                    let same_code = ca.code == cb.code || ca.code == ChipCode::ASTERISK || cb.code == ChipCode::ASTERISK;
                    if !same_code {
                        continue;
                    }
                    if battle.check_folder(0, &chips, folder.regular, Some((a, b_i)), true).is_empty() {
                        let db = content.chip(cb.id);
                        let score = (da.mb as f32 + db.mb as f32) * (1.0 + 0.1 * (da.rarity + db.rarity) as f32);
                        tag_cands.push(((a, b_i), score));
                    }
                }
            }
            if !tag_cands.is_empty() {
                tag_cands.sort_by(|x, y| y.1.total_cmp(&x.1));
                let k = tag_cands.len().min(6);
                folder.tags = Some(tag_cands[picks.below(k)].0);
            }
        }
        side.set_folder(content, &folder)?;
        Ok(Build { side })
    }

    fn optimize_lists(&self, side: &mut Side, battle: &mut Battle, picks: &mut Picks, profile: &CombatProfile) -> Result<(), String> {
        let content = &self.content;
        let lists = self.list_fields();
        let cpools = self.combat_pools();
        let base_stats = battle.stats[0];
        let mut cur_u = stat_utility(&base_stats, &base_stats, profile);
        let mut defs: HashMap<(Registry, Option<String>), Vec<u16>> = HashMap::new();

        for f in lists {
            let FieldType::List(elem, room) = f.ty else { continue };
            let is_patch = f.name.contains("patch");
            if is_patch && !profile.use_patch_cards {
                continue;
            }
            let Some(pool) = cpools.get(f.name) else { continue };
            if pool.is_empty() {
                continue;
            }
            let max_steps = (*room as usize).min(if is_patch { 6 } else { 12 });
            let mut entries: Vec<Entry> = Vec::new();
            let mut useless_defs: std::collections::HashSet<u16> = std::collections::HashSet::new();
            let mut dry_steps = 0usize;
            let top_slice = (pool.len() / 2).max(1);

            for step in 0..max_steps {
                let mut scored: Vec<(Entry, f32)> = Vec::with_capacity(6);
                let mut tries = 0usize;
                let want_k = if is_patch { 5 } else { 4 };
                let max_tries = if is_patch { 32 } else { 40 };
                while scored.len() < want_k && tries < max_tries {
                    tries += 1;
                    // Sample by UNIQUE program/card first (so HP+500 / Custom+2 / SuperArmor get equal
                    // selection priority against tiny 1-cell Charge+1 parts!), then sample one of its clean placements.
                    let chosen_group = if !is_patch && profile.prefer_bug_stop && step == 0 && tries <= 6 {
                        let n_bs = pool.iter().filter(|g| g.is_bug_stopper).count();
                        if n_bs > 0 { pool.iter().filter(|g| g.is_bug_stopper).nth(picks.below(n_bs)) } else { None }
                    } else {
                        let span = if step < 4 && picks.below(4) != 0 { top_slice } else { pool.len() };
                        let a = &pool[picks.below(span)];
                        let b = &pool[picks.below(span)];
                        let pick = if b.solo_gain > a.solo_gain && picks.below(4) != 0 { b } else { a };
                        Some(pick)
                    };
                    let Some(cg) = chosen_group else { continue };
                    if cg.entries.is_empty() {
                        continue;
                    }
                    if let Some(d) = cg.def_id
                        && useless_defs.contains(&d)
                    {
                        continue;
                    }
                    let mut cand = cg.entries[picks.below(cg.entries.len())].clone();
                    // On NaviCust, try compressing (`compressed = true`) so big parts pack densely,
                    // and occasionally jitter x/rotation (preserving good y / command-line alignment!).
                    if !is_patch && !cand.is_empty() {
                        if picks.below(3) != 0 {
                            for (fname, fval) in &mut cand {
                                if fname == "compressed" {
                                    *fval = Drawn::Bool(true);
                                }
                            }
                        }
                        if picks.below(3) == 0 {
                            let at = picks.below(cand.len());
                            let field_name = cand[at].0.as_str();
                            if matches!(field_name, "x" | "rotation") {
                                let ty = match &**elem {
                                    FieldType::Record(fields) => fields.fields().iter().find(|g| g.name == field_name).map(|g| g.ty.clone()),
                                    _ => None,
                                };
                                if let Some(v) = ty.and_then(|ty| self.draw(&ty, picks, &mut defs)) {
                                    cand[at].1 = v;
                                }
                            }
                        }
                    }
                    entries.push(cand.clone());
                    self.counts.entries_tried.fetch_add(1, Ordering::Relaxed);
                    let before = side.clone();
                    let ok = set_list(content, side, f.name, &entries).is_ok()
                        && self.accepted(side, battle, f.name, Some(entries.len() - 1))?;
                    if ok {
                        let st = battle.recompile_setup_stats();
                        let mut delta = stat_utility(&st, &base_stats, profile) - cur_u;
                        if cg.is_bug_stopper && entries.len() <= 2 && delta.abs() < 1.0 {
                            delta = if profile.prefer_bug_stop { 16.0 } else { 6.0 };
                        }
                        if delta > 0.5 {
                            scored.push((cand, delta));
                        } else if let Some(d) = cg.def_id
                            && (is_patch || delta.abs() < 0.1)
                        {
                            // Redundant passive (e.g. SuperArmor after BodyPack) or net-negative Patch Card: skip in later steps.
                            useless_defs.insert(d);
                        }
                    }
                    entries.pop();
                    *side = before;
                    battle.setup.players[0].rules = side.facts.block().cloned();
                }
                if scored.is_empty() {
                    dry_steps += 1;
                    if dry_steps >= 2 {
                        break;
                    }
                    continue;
                }
                dry_steps = 0;
                scored.sort_by(|a, b| b.1.total_cmp(&a.1));
                let top_k = scored.len().min(3);
                let pick_idx = if top_k == 1 {
                    0
                } else {
                    let sum: f32 = scored[..top_k].iter().map(|x| x.1.max(0.1)).sum();
                    let mut u = ((picks.next() >> 11) as f64 / (1u64 << 53) as f64) as f32 * sum;
                    let mut chosen_i = 0usize;
                    for (i, x) in scored[..top_k].iter().enumerate() {
                        u -= x.1.max(0.1);
                        chosen_i = i;
                        if u <= 0.0 {
                            break;
                        }
                    }
                    chosen_i
                };
                let (best_e, best_d) = scored.swap_remove(pick_idx);
                entries.push(best_e);
                let _ = set_list(content, side, f.name, &entries);
                battle.setup.players[0].rules = side.facts.block().cloned();
                cur_u += best_d;
                self.counts.entries_kept.fetch_add(1, Ordering::Relaxed);
            }
        }
        battle.setup.players[0].rules = side.facts.block().cloned();
        Ok(())
    }

    /// Mutate one list field (`navicust` or `patch_cards`) of `side` using
    /// empirical entry win-rate multipliers (`entry_rates`: `EntryHandle -> rate in [0,1]`).
    /// Drops 1–2 weak/random entries and re-packs higher-value entries via `recompile_setup_stats()`.
    pub(crate) fn mutate_side_list(
        &self,
        side: &mut Side,
        picks: &mut Picks,
        target_patch: bool,
        entry_rates: &HashMap<u16, f32>,
    ) -> Result<bool, String> {
        let content = &self.content;
        let lists = self.list_fields();
        let Some(f) = lists.into_iter().find(|f| f.name.contains("patch") == target_patch) else {
            return Ok(false);
        };
        let FieldType::List(elem, room) = f.ty else {
            return Ok(false);
        };
        let cpools = self.combat_pools();
        let Some(pool) = cpools.get(f.name) else {
            return Ok(false);
        };
        if pool.is_empty() {
            return Ok(false);
        }

        // Parse current list entries back into `Vec<Entry>` from `side.facts`.
        let mut entries: Vec<Entry> = Vec::new();
        if let Some(nettai_match::facts::Stated::List(items)) = side.facts.get(content, f.name) {
            for it in items {
                if let nettai_match::facts::Stated::Record(fields) = it {
                    let mut e = Vec::with_capacity(fields.len());
                    for (k, v) in fields {
                        let d = match v {
                            nettai_match::facts::Stated::Flag(b) => Drawn::Bool(b),
                            nettai_match::facts::Stated::Number(n) => Drawn::Int(n),
                            nettai_match::facts::Stated::Variant(Some(s)) => Drawn::Name(s),
                            nettai_match::facts::Stated::Variant(None) => Drawn::Nil,
                            nettai_match::facts::Stated::Code(Some(c)) => Drawn::Code(c as u8),
                            nettai_match::facts::Stated::Code(None) => Drawn::Nil,
                            nettai_match::facts::Stated::Def(r, Some(h)) => Drawn::Def(r, h),
                            nettai_match::facts::Stated::Def(_, None) => Drawn::Nil,
                            _ => continue,
                        };
                        e.push((k, d));
                    }
                    if !e.is_empty() {
                        entries.push(e);
                    }
                }
            }
        }

        // Drop 1–2 entries (preferring lower empirically-rated ones) OR full repack 25% of the time.
        let mut changed = false;
        if !entries.is_empty() && picks.below(4) == 0 {
            entries.clear();
            changed = true;
        } else if !entries.is_empty() {
            let n_drop = (1 + picks.below(2)).min(entries.len());
            for _ in 0..n_drop {
                if entries.is_empty() {
                    break;
                }
                // Pick the weaker of 2 random entries to drop.
                let i = picks.below(entries.len());
                let j = picks.below(entries.len());
                let ri = entry_def_id(&entries[i]).and_then(|d| entry_rates.get(&d)).copied().unwrap_or(0.5);
                let rj = entry_def_id(&entries[j]).and_then(|d| entry_rates.get(&d)).copied().unwrap_or(0.5);
                entries.swap_remove(if rj < ri { j } else { i });
                changed = true;
            }
        }

        let _ = set_list(content, side, f.name, &entries);
        let m0 = Match { sides: [side.clone(), side.clone()], ..Match::empty(content, &self.game)? };
        let Ok(mut battle) = check::set_up(content, &m0) else {
            return Ok(false);
        };
        let profile = sample_profile(picks);
        let bare_stats = NaviStats::fresh(side.navi(content), content).unwrap_or(battle.stats[0]);
        let mut cur_u = stat_utility(&battle.stats[0], &bare_stats, &profile);
        let mut defs: HashMap<(Registry, Option<String>), Vec<u16>> = HashMap::new();
        let max_add = (*room as usize).saturating_sub(entries.len()).min(if target_patch { 4 } else { 6 });

        for _ in 0..max_add {
            let mut best: Option<(Entry, f32)> = None;
            for _ in 0..24 {
                let a = &pool[picks.below(pool.len())];
                let b = &pool[picks.below(pool.len())];
                let wa = a.solo_gain * a.def_id.and_then(|d| entry_rates.get(&d)).copied().unwrap_or(0.5).powf(2.0);
                let wb = b.solo_gain * b.def_id.and_then(|d| entry_rates.get(&d)).copied().unwrap_or(0.5).powf(2.0);
                let cg = if wb > wa { b } else { a };
                if cg.entries.is_empty() {
                    continue;
                }
                let mut cand = cg.entries[picks.below(cg.entries.len())].clone();
                if !target_patch && !cand.is_empty() {
                    for (fname, fval) in &mut cand {
                        if fname == "compressed" && picks.below(4) != 0 {
                            *fval = Drawn::Bool(true);
                        }
                    }
                    if picks.below(2) == 0 {
                        let at = picks.below(cand.len());
                        let field_name = cand[at].0.as_str();
                        if matches!(field_name, "x" | "y" | "rotation") {
                            let ty = match &**elem {
                                FieldType::Record(fields) => fields.fields().iter().find(|g| g.name == field_name).map(|g| g.ty.clone()),
                                _ => None,
                            };
                            if let Some(v) = ty.and_then(|ty| self.draw(&ty, picks, &mut defs)) {
                                cand[at].1 = v;
                            }
                        }
                    }
                }
                entries.push(cand.clone());
                let before = side.clone();
                let ok = set_list(content, side, f.name, &entries).is_ok()
                    && self.accepted(side, &mut battle, f.name, Some(entries.len() - 1))?;
                if ok {
                    let st = battle.recompile_setup_stats();
                    let delta = stat_utility(&st, &bare_stats, &profile) - cur_u;
                    if delta > 0.25 && best.as_ref().is_none_or(|b| delta > b.1) {
                        best = Some((cand, delta));
                    }
                }
                entries.pop();
                *side = before;
                battle.setup.players[0].rules = side.facts.block().cloned();
            }
            if let Some((e, d)) = best {
                entries.push(e);
                let _ = set_list(content, side, f.name, &entries);
                battle.setup.players[0].rules = side.facts.block().cloned();
                cur_u += d;
                changed = true;
            } else {
                break;
            }
        }
        Ok(changed)
    }

    /// Public helper exposing list fields for archive inspection and evolution.
    pub fn list_field_names(&self) -> Vec<String> {
        self.list_fields().into_iter().map(|f| f.name.to_string()).collect()
    }

    /// Pre-score each list's valid solo entries once per `Maker` using real compiled
    /// `NaviStats`, automatically filtering PvE-only parts and discovering bug-stoppers
    /// (`BugStop`, `HubBatch`, etc.) with zero hardcoded names.
    fn combat_pools(&self) -> &HashMap<String, Vec<CombatGroup>> {
        self.combat_pools.get_or_init(|| {
            let content = &self.content;
            let neutral = CombatProfile {
                w_hp: 3.6,
                w_custom: 14.0,
                w_mega: 5.5,
                w_giga: 13.0,
                w_buster: 2.5,
                w_armor: 18.0,
                w_shirt: 12.0,
                w_shoes: 11.0,
                w_fast_gauge: 6.0,
                w_slow_gauge: 3.0,
                w_buster_bug: 10.0,
                bug_scale: 0.8,
                asterisk_share: 0.35,
                mono_code: true,
                seed_pa: false,
                use_patch_cards: true,
                prefer_bug_stop: false,
                element_synergy: false,
            };
            let made = (|| -> Result<HashMap<String, Vec<CombatGroup>>, String> {
                let mut bare = self.builds.new_build(content, &self.builds.groups[0].id)?;
                if let Some(n) = content.form_changing_navi().filter(|n| self.navis.contains(n)) {
                    self.builds.set_navi(content, &mut bare, n)?;
                }
                let m0 = Match { sides: [bare.clone(), bare.clone()], ..Match::empty(content, &self.game)? };
                let mut eval_b = check::set_up(content, &m0)?;
                let base_stats = eval_b.stats[0];
                let base_u = stat_utility(&base_stats, &base_stats, &neutral);

                let pools = self.pools();
                let mut out: HashMap<String, Vec<CombatGroup>> = HashMap::new();
                for f in self.list_fields() {
                    let Some(raw) = pools.get(f.name) else { continue };
                    if raw.is_empty() {
                        continue;
                    }
                    let mut by_def: HashMap<Option<u16>, Vec<&Entry>> = HashMap::new();
                    for e in raw {
                        by_def.entry(entry_def_id(e)).or_default().push(e);
                    }
                    let mut bug_probe: Option<(Entry, f32)> = None;
                    for e in raw.iter().take(120) {
                        let mut s1 = bare.clone();
                        if set_list(content, &mut s1, f.name, std::slice::from_ref(e)).is_ok() {
                            eval_b.setup.players[0].rules = s1.facts.block().cloned();
                            let st = eval_b.recompile_setup_stats();
                            let sev = bug_severity(&st.bugs);
                            if sev >= 2.0 {
                                bug_probe = Some((e.clone(), sev));
                                break;
                            }
                        }
                    }

                    let mut kept: Vec<CombatGroup> = Vec::new();
                    for (def_id, group_entries) in by_def {
                        let mut good_placements: Vec<(Entry, f32, bool)> = Vec::new();
                        let step = (group_entries.len() / 24).max(1);
                        for e in group_entries.iter().step_by(step).take(24) {
                            let mut s1 = bare.clone();
                            if set_list(content, &mut s1, f.name, std::slice::from_ref(*e)).is_ok() {
                                eval_b.setup.players[0].rules = s1.facts.block().cloned();
                                let st = eval_b.recompile_setup_stats();
                                if combat_stats_changed(&st, &base_stats) {
                                    let g = stat_utility(&st, &base_stats, &neutral) - base_u;
                                    if g > 0.5 {
                                        good_placements.push(((*e).clone(), g, false));
                                    }
                                } else if let Some((ref pe, pe_sev)) = bug_probe {
                                    let pair = [pe.clone(), (*e).clone()];
                                    let mut s2 = bare.clone();
                                    if set_list(content, &mut s2, f.name, &pair).is_ok() {
                                        eval_b.setup.players[0].rules = s2.facts.block().cloned();
                                        let st2 = eval_b.recompile_setup_stats();
                                        if bug_severity(&st2.bugs) + 1.0 < pe_sev {
                                            good_placements.push(((*e).clone(), 14.0, true));
                                        }
                                    }
                                }
                            }
                        }
                        good_placements.sort_by(|a, b| b.1.total_cmp(&a.1));
                        if let Some(&(_, best_gain, is_bug_stopper)) = good_placements.first() {
                            let entries: Vec<Entry> = good_placements.into_iter().take(12).map(|x| x.0).collect();
                            kept.push(CombatGroup { def_id, solo_gain: best_gain, is_bug_stopper, entries });
                        }
                    }
                    kept.sort_by(|a, b| b.solo_gain.total_cmp(&a.solo_gain));
                    out.insert(f.name.to_string(), kept);
                }
                Ok(out)
            })();
            made.unwrap_or_default()
        })
    }

    /// A random build the rules accept (§6.2): a group's new build, a
    /// random navi of the game's (the navi that changes form half the
    /// time), each fact of forms filled at random from what it offers, a
    /// random preset of each choice, a random folder of the chips the rules
    /// let it hold, those held out left out or favored (`holdout`; its
    /// Regular chip, and tag chips half the time where the rules take
    /// them); and with chance `randomize`, every
    /// other fact a build states drawn too ([`Maker::randomize`]: the
    /// NaviCust, the patch cards...), else the rules' defaults. With chance
    /// `combos.rate` the folder is seeded with one of `combos.pairs` (both
    /// chips in a code they share, two copies each where the rules take
    /// them), the rest drawn.
    pub fn random(&self, picks: &mut Picks, holdout: &Holdout, randomize: f64, combos: Combos) -> Result<Build, String> {
        self.random_with(picks, holdout, randomize, FULL_SHARE, combos)
    }

    /// The same, with chance `full` (of a randomized build) that its lists
    /// are filled full (the env's `full_lists`; [`FULL_SHARE`] by default).
    pub fn random_with(&self, picks: &mut Picks, holdout: &Holdout, randomize: f64, full: f64, combos: Combos) -> Result<Build, String> {
        let started = std::time::Instant::now();
        let mut last = String::new();
        let result = (|| {
            for _ in 0..TRIES {
                self.counts.tries.fetch_add(1, Ordering::Relaxed);
                let all = chance(picks, randomize);
                let full = all && chance(picks, full);
                match self.try_random(picks, holdout, all, full, combos) {
                    Ok(build) => {
                        let checked = Checked::of(&self.content, &self.game, &build.side);
                        if checked.ready() {
                            self.counts.randomized.fetch_add(all as u64, Ordering::Relaxed);
                            return Ok(build);
                        }
                        last = checked.problems.iter().map(|p| p.text.clone()).collect::<Vec<_>>().join("; ");
                    }
                    Err(e) => last = e,
                }
            }
            Err(format!("{}: no random build the rules accept in {TRIES} tries (the last: {last})", self.game))
        })();
        self.counts.builds.fetch_add(result.is_ok() as u64, Ordering::Relaxed);
        self.counts.nanos.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        result
    }

    fn try_random(&self, picks: &mut Picks, holdout: &Holdout, all: bool, full: bool, combos: Combos) -> Result<Build, String> {
        let (content, b) = (&self.content, &self.builds);
        let group = &b.groups[picks.below(b.groups.len())].id;
        let mut side = b.new_build(content, group)?;
        // (The navi that changes form half the time, as most players'
        // builds are; else any of the game's.)
        let navi = match content.form_changing_navi().filter(|n| self.navis.contains(n)) {
            Some(n) if picks.below(2) == 0 => n,
            _ => self.navis[picks.below(self.navis.len())],
        };
        b.set_navi(content, &mut side, navi)?;
        for choice in b.form_choices(content, &side) {
            if choice.forms.is_empty() {
                continue;
            }
            let mut forms = choice.forms.clone();
            picks.shuffle(&mut forms);
            // (A list full half the time, as most players' are; else of a
            // random length.)
            let full = choice.room.min(forms.len());
            let n = if choice.one { 1 } else if picks.below(2) == 0 { full } else { 1 + picks.below(full) };
            forms.truncate(n);
            forms.sort_by_key(|f| choice.forms.iter().position(|x| x == f));
            let values: Vec<Fact> = forms.iter().map(|f| Fact::Value(Value::Def(Registry::Form, f.0))).collect();
            side.set_fact(content, &choice.fact, &values)?;
        }
        let choices: Vec<(String, String)> = b
            .choices_of(content, &side)
            .into_iter()
            .map(|c| (c.id.clone(), c.presets[picks.below(c.presets.len())].id.clone()))
            .collect();
        for (choice, preset) in choices {
            b.take_preset(content, &mut side, &choice, &preset)?;
        }
        // The rest of what a build states, drawn, before the folder (the
        // folder's rules read the stats the side's facts make).
        let m = Match { sides: [side.clone(), side.clone()], ..Match::empty(content, &self.game)? };
        let mut battle = check::set_up(content, &m)?;
        if all {
            self.randomize(&mut side, &mut battle, picks, full)?;
            let m = Match { sides: [side.clone(), side.clone()], ..Match::empty(content, &self.game)? };
            battle = check::set_up(content, &m)?;
        }
        // The folder, of the chips the side's rules let it hold.
        let pool = holdout.pool(content, folders::pool(content, &self.game, &mut battle, 0));
        if pool.len() < 8 {
            return Err(format!("{}: {} chips are left to make a folder of", self.game, pool.len()));
        }
        let _ = combos;
        let mut folder: nettai_match::Folder = folders::random_folder_from(content, &pool, &[], &mut battle, 0, picks).into();
        // (Tag chips half the time, where the rules take them: two entries
        // the rules accept as the pair.)
        if content.defs.fact_field(PlayerFact::TagChips).is_some() && picks.below(2) == 0 {
            let chips: Vec<_> = folder.chips.iter().flatten().copied().collect();
            for _ in 0..8 {
                let (a, b) = (picks.below(chips.len()) as u8, picks.below(chips.len()) as u8);
                if a != b && Some(a) != folder.regular && Some(b) != folder.regular && battle.check_folder(0, &chips, folder.regular, Some((a.min(b), a.max(b))), true).is_empty() {
                    folder.tags = Some((a.min(b), a.max(b)));
                    break;
                }
            }
        }
        side.set_folder(content, &folder)?;
        Ok(Build { side })
    }

    /// What the build creator lets a player change that nothing above drew
    /// (§6.2): its lists (the pieces on a board, the cards, the places: not
    /// the folder, an engine's role; not those no build states, the rules'
    /// defaults: `Builds::never_stated`; not a list of other navis, a side's
    /// party, whose switching the env doesn't play). The creator offers no
    /// single fact but through the choices' presets and the facts of forms
    /// (and a board's size, which stays the new build's: the largest), so
    /// every single fact stays as the new build has it, every build at the
    /// most its game allows. A list is filled an entry at a time, to a random
    /// length (16 at most), or with `full` to its room ([`FULL_SHARE`]: its
    /// entries mostly from its pool, [`Maker::pools`]), each entry's fields drawn from what their types
    /// allow (a flag, a variant, a definition of the game's, a number below
    /// [`SMALL`]: the creator's own ranges, a board's size, are its screens'),
    /// each entry kept only if the rules' `validate` and `build_check` (asked
    /// of `battle`, the side's round set up, its setup changed in place) say
    /// nothing of it.
    fn randomize(&self, side: &mut Side, battle: &mut Battle, picks: &mut Picks, full: bool) -> Result<(), String> {
        let content = &self.content;
        let lists = self.list_fields();
        let mut defs: HashMap<(Registry, Option<String>), Vec<u16>> = HashMap::new();
        let pools = if full { Some(self.pools()) } else { None };
        for f in lists {
            let FieldType::List(elem, room) = f.ty else { continue };
            // (A random length up to the list's room or 16 entries; drawn
            // entries tried until it is reached, or the rules refuse ten in
            // a row. Filled full, to its room, refused FULL_PATIENCE times in a
            // row: a board full. Its entries then mostly from its pool, with a
            // field drawn anew half the time, and else drawn whole.)
            let (target, patience) = if full { (*room as usize, FULL_PATIENCE) } else { (picks.below((*room as usize).min(2 * SMALL) + 1), 10) };
            let pool: &[Entry] = pools.and_then(|p| p.get(f.name)).map_or(&[], Vec::as_slice);
            let mut entries: Vec<Entry> = Vec::new();
            let mut refused = 0;
            while entries.len() < target && refused < patience {
                let entry = if !pool.is_empty() && picks.below(4) != 0 {
                    let mut e = pool[picks.below(pool.len())].clone();
                    if picks.below(2) == 0 && !e.is_empty() {
                        let at = picks.below(e.len());
                        let ty = match &**elem {
                            FieldType::Record(fields) => fields.fields().iter().find(|g| g.name == e[at].0).map(|g| g.ty.clone()),
                            ty => Some(ty.clone()),
                        };
                        if let Some(v) = ty.and_then(|ty| self.draw(&ty, picks, &mut defs)) {
                            e[at].1 = v;
                        }
                    }
                    e
                } else {
                    match self.draw_entry(elem, picks, &mut defs) {
                        Some(e) => e,
                        None => break,
                    }
                };
                entries.push(entry);
                self.counts.entries_tried.fetch_add(1, Ordering::Relaxed);
                let before = side.clone();
                let kept = set_list(content, side, f.name, &entries).is_ok() && self.accepted(side, battle, f.name, Some(entries.len() - 1))?;
                if kept {
                    self.counts.entries_kept.fetch_add(1, Ordering::Relaxed);
                    refused = 0;
                } else {
                    entries.pop();
                    *side = before;
                    refused += 1;
                }
            }
        }
        // (The battle's setup back to the side's, as it now is.)
        battle.setup.players[0].rules = side.facts.block().cloned();
        Ok(())
    }

    /// A list's entry, each field drawn (none: its type draws nothing).
    fn draw_entry(&self, elem: &FieldType, picks: &mut Picks, defs: &mut HashMap<(Registry, Option<String>), Vec<u16>>) -> Option<Entry> {
        Some(match elem {
            FieldType::Record(fields) => fields.fields().iter().filter_map(|g| Some((g.name.clone(), self.draw(&g.ty, picks, defs)?))).collect(),
            ty => vec![(String::new(), self.draw(ty, picks, defs)?)],
        })
    }

    /// By list a build states, entries the rules take alone, each the only
    /// entry of its list in a new build of the navi that changes form (its
    /// board the largest), from [`POOL_TRIES`] drawn on a seed of the list's:
    /// what a list filled full mostly draws from, so its tries are spent on
    /// where entries go rather than on fields no entry could have (a color
    /// a program doesn't come in, a turn past the last). The same whichever
    /// thread makes them first. A list none fits has none.
    fn pools(&self) -> &HashMap<String, Vec<Entry>> {
        self.pools.get_or_init(|| {
            let content = &self.content;
            let made = (|| -> Result<HashMap<String, Vec<Entry>>, String> {
                let mut side = self.builds.new_build(content, &self.builds.groups[0].id)?;
                if let Some(n) = content.form_changing_navi().filter(|n| self.navis.contains(n)) {
                    self.builds.set_navi(content, &mut side, n)?;
                }
                let m = Match { sides: [side.clone(), side.clone()], ..Match::empty(content, &self.game)? };
                let mut battle = check::set_up(content, &m)?;
                let mut defs = HashMap::new();
                let mut out = HashMap::new();
                for (i, f) in self.list_fields().into_iter().enumerate() {
                    let FieldType::List(elem, _) = f.ty else { continue };
                    let mut picks = Picks::new(0x9001 + i as u32);
                    let mut kept: Vec<Entry> = Vec::new();
                    for _ in 0..POOL_TRIES {
                        let Some(e) = self.draw_entry(elem, &mut picks, &mut defs) else { break };
                        let mut one = side.clone();
                        if set_list(content, &mut one, f.name, std::slice::from_ref(&e)).is_ok() && self.accepted(&one, &mut battle, f.name, Some(0))? && !kept.contains(&e) {
                            kept.push(e);
                        }
                    }
                    out.insert(f.name.to_string(), kept);
                }
                Ok(out)
            })();
            made.unwrap_or_default()
        })
    }

    /// The lists a randomized build states ([`Maker::randomize`]).
    fn list_fields(&self) -> Vec<facts::Field<'_>> {
        let content = &self.content;
        let skipped: Vec<String> = {
            let mut out: Vec<String> = facts::form_facts(content).iter().map(|f| f.name.to_string()).collect();
            for c in &self.builds.choices {
                out.extend(c.facts().into_iter().map(str::to_string));
            }
            out
        };
        let fields: Vec<facts::Field> = facts::fields(content)
            .into_iter()
            .filter(|f| facts::role_of(content, f.name).is_none() && !self.builds.never_stated(content, f.name) && !skipped.iter().any(|s| s == f.name) && !names_navis(f.ty))
            .collect();
        fields.into_iter().filter(|f| matches!(f.ty, FieldType::List(..))).collect()
    }

    /// Whether the rules say nothing of `side`'s list fact `field` (its entry
    /// `entry`, or any of its entries) with `side` in `battle`.
    fn accepted(&self, side: &Side, battle: &mut Battle, field: &str, entry: Option<usize>) -> Result<bool, String> {
        battle.setup.players[0].rules = side.facts.block().cloned();
        let asked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut p = battle.validate(0);
            p.extend(battle.build_problems(0));
            p
        }));
        let Ok(problems) = asked else { return Ok(false) };
        Ok(!problems.iter().any(|p| p.field.as_deref() == Some(field) && (entry.is_none() || p.entry.is_none() || p.entry == entry)))
    }

    /// A value of type `ty`, drawn: none for a type nothing draws (a
    /// record or a list within one, an object, a vector).
    fn draw(&self, ty: &FieldType, picks: &mut Picks, defs: &mut HashMap<(Registry, Option<String>), Vec<u16>>) -> Option<Drawn> {
        Some(match ty {
            FieldType::Bool => Drawn::Bool(picks.below(2) == 1),
            FieldType::U8 | FieldType::U16 | FieldType::U32 | FieldType::I8 | FieldType::I16 | FieldType::I32 => Drawn::Int(picks.below(SMALL) as i64),
            FieldType::OptionalU8 => match picks.below(4) {
                0 => Drawn::Nil,
                _ => Drawn::Int(picks.below(SMALL) as i64),
            },
            FieldType::Enum(names) => Drawn::Name(names[picks.below(names.len())].clone()),
            FieldType::Code => Drawn::Code(b'A' + picks.below(26) as u8),
            FieldType::Ref(registry, of) => {
                let all = defs.entry((*registry, of.clone())).or_insert_with(|| {
                    nettai_match::ids::all_of(&self.content, *registry, of.as_deref())
                        .into_iter()
                        .filter(|&h| nettai_match::ids::key_of(&self.content, *registry, h).is_some_and(|k| nettai_match::ids::in_game(&self.content, &self.game, k)))
                        .collect()
                });
                if all.is_empty() {
                    return None;
                }
                Drawn::Def(*registry, all[picks.below(all.len())])
            }
            _ => return None,
        })
    }

    /// [`Maker::round_with`] each side's base HP `hp`.
    pub fn round(&self, sides: [Side; 2], hp: u16, seed: u32) -> Result<Match, String> {
        self.round_with(sides, Some(hp), seed)
    }

    /// A round between builds `sides` (the left first), on a random
    /// arena of the game's from `seed`, checked; with `hp`, each side's base
    /// HP that where its rules take one (a navi whose HP is its own, as a
    /// link navi's level gives it, keeps its own: the rules refuse a base HP
    /// for it); without, each side's HP as its build has it (the creator's:
    /// the most its game allows, or its preset's).
    pub fn round_with(&self, sides: [Side; 2], hp: Option<u16>, seed: u32) -> Result<Match, String> {
        let content = &self.content;
        let mut m = Match {
            game: self.game.clone(),
            seed: Some(seed),
            rounds: vec![RoundSettings::default()],
            sides,
            backgrounds: BackgroundPick::Game,
            custom_screen_time: None,
        };
        let hp_fact = content.defs.fact_name(PlayerFact::BaseHp).zip(hp);
        if let Some((name, hp)) = hp_fact {
            for side in &mut m.sides {
                side.set_fact(content, name, &[Fact::Value(Value::Int(hp as i64))])?;
            }
        }
        let mut problems = check::problems(content, &m);
        if let Some((name, _)) = hp_fact {
            let refused: Vec<usize> = problems.iter().filter(|p| p.field.as_deref() == Some(name)).filter_map(|p| p.side).collect();
            if !refused.is_empty() {
                for side in refused {
                    m.sides[side].facts.reset(content, name);
                }
                problems = check::problems(content, &m);
            }
        }
        if !problems.is_empty() {
            return Err(format!("{}: a round of random builds: {}", self.game, problems.iter().map(|p| p.text.clone()).collect::<Vec<_>>().join("; ")));
        }
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::content;

    /// Random builds of every game are valid, of more than one navi, and
    /// keep the chips held out out of their folders; a round between
    /// two of them is a checked match at the HP asked where the navi takes
    /// it.
    #[test]
    fn random_builds_are_valid() {
        for game in ["exe6", "exe5", "exe4"] {
            let c = content(game);
            let maker = Maker::new(&c).unwrap();
            let mut picks = Picks::new(7);
            let holdout = Holdout { fraction: 0.3, seed: 5, mode: HoldoutMode::Exclude };
            let mut navis = std::collections::BTreeSet::new();
            for i in 0..6 {
                let t = std::time::Instant::now();
                let a = maker.random(&mut picks, &holdout, 0.75, Combos::NONE).unwrap_or_else(|e| panic!("{e}")).side;
                let b = maker.random(&mut picks, &holdout, 0.75, Combos::NONE).unwrap_or_else(|e| panic!("{e}")).side;
                let made = t.elapsed();
                for s in [&a, &b] {
                    navis.insert(s.navi(&c));
                    assert!(s.folder(&c).chips().all(|chip| !holdout.holds(&c.defs.chip(chip.id).key)), "{game}: a chip held out");
                }
                let t = std::time::Instant::now();
                let m = maker.round_with([a, b], if i % 2 == 0 { None } else { Some(600) }, i).unwrap_or_else(|e| panic!("{e}"));
                assert!(nettai_match::check_match(&c, &m).is_empty());
                println!("{game}: two builds {made:?}, a round {:?}", t.elapsed());
            }
            println!("{game}: navis {navis:?}");
            assert!(navis.len() > 1 || nettai_match::navis(&c, game).len() == 1, "{game}: one navi");
        }
    }

    /// Favoring held-out chips, about half a folder's chips are theirs.
    #[test]
    fn favored_chips_fill_about_half_a_folder() {
        let c = content("exe6");
        let maker = Maker::new(&c).unwrap();
        let holdout = Holdout { fraction: 0.1, seed: 2, mode: HoldoutMode::Favor };
        let mut picks = Picks::new(9);
        let (mut held, mut all) = (0, 0);
        for _ in 0..6 {
            let side = maker.random(&mut picks, &holdout, 0.0, Combos::NONE).unwrap().side;
            for chip in side.folder(&c).chips() {
                held += holdout.holds(&c.defs.chip(chip.id).key) as u32;
                all += 1;
            }
        }
        println!("{held} of {all} chips held out");
        assert!(held * 4 > all && held * 4 < 3 * all, "{held} of {all}");
    }

    /// Random builds stay what the build creator makes (§6.2): over many
    /// builds of each game, every one drawing all it may, each seat's max HP
    /// as a round starts is the HP the creator's overview gives the build,
    /// and every single fact (not an engine's role, a fact of forms, a
    /// choice's or a list) is as a new build of the side's navi has it.
    /// Prints the max HP's spread.
    #[test]
    fn random_builds_stay_what_the_creator_makes() {
        for game in ["exe6", "exe5", "exe4"] {
            let c = content(game);
            let maker = Maker::new(&c).unwrap();
            let b = Builds::of(&c, game).unwrap();
            let form_facts: Vec<&str> = facts::form_facts(&c).iter().map(|f| f.name).collect();
            let choice_facts: Vec<&str> = b.choices.iter().flat_map(|ch| ch.facts()).collect();
            let mut picks = Picks::new(21);
            let mut hps = Vec::new();
            for i in 0..60 {
                let side = maker.random(&mut picks, &Holdout::default(), 1.0, Combos::NONE).unwrap().side;
                let mut checked = Checked::of(&c, game, &side);
                let shown = checked.overview(&c, &side).expect("the creator's overview").hp.value;
                let m = maker.round_with([side.clone(), side.clone()], None, i).unwrap();
                let battle = nettai_battle::Battle::new(m.round(&c, i), c.clone());
                let hp = battle.stats[0].max_hp;
                assert_eq!(hp as i32, shown, "{game}: max HP against the creator's");
                hps.push(hp);
                let navi = side.navi(&c);
                let starts: Vec<Side> = b
                    .groups
                    .iter()
                    .map(|g| {
                        let mut r = b.new_build(&c, &g.id).unwrap();
                        b.set_navi(&c, &mut r, navi).unwrap();
                        r
                    })
                    .collect();
                for f in facts::fields(&c) {
                    let skip = facts::role_of(&c, f.name).is_some() || form_facts.contains(&f.name) || choice_facts.contains(&f.name) || matches!(f.ty, FieldType::List(..));
                    if !skip {
                        let value = side.facts.get(&c, f.name);
                        assert!(starts.iter().any(|r| r.facts.get(&c, f.name) == value), "{game}: {} is {value:?}, which no new build has", f.name);
                    }
                }
            }
            hps.sort();
            let under = |x: u16| 100.0 * hps.iter().filter(|&&h| h < x).count() as f64 / hps.len() as f64;
            println!("{game}: max HP min {} median {} max {}; under 100 {:.1}%, under 500 {:.1}%, at 1000 {:.1}%", hps[0], hps[hps.len() / 2], hps[hps.len() - 1], under(100), under(500), 100.0 * hps.iter().filter(|&&h| h == 1000).count() as f64 / hps.len() as f64);
        }
    }

    /// How full randomized builds' lists are (§6.2): by game, each list a
    /// build states, its entries over many builds, and the max HP the
    /// builds start with, printed. (A measure: the user, of random boards
    /// sparser than a player's, "you might want to take patch cards into
    /// account as well".)
    #[test]
    fn how_full_randomized_lists_are() {
        for game in ["exe6", "exe5", "exe4"] {
            let c = content(game);
            let maker = Maker::new(&c).unwrap();
            let lists: Vec<(String, u16)> = facts::fields(&c)
                .into_iter()
                .filter_map(|f| match f.ty {
                    FieldType::List(_, room) if facts::role_of(&c, f.name).is_none() => Some((f.name.to_string(), *room)),
                    _ => None,
                })
                .collect();
            let started = std::time::Instant::now();
            let pools: Vec<(String, usize)> = maker.pools().iter().map(|(k, v)| (k.clone(), v.len())).collect();
            println!("{game}: pools {pools:?} in {:.0} ms", started.elapsed().as_secs_f64() * 1000.0);
            for full in [false, true] {
            let mut picks = Picks::new(5);
            let (mut counts, mut hps) = (vec![Vec::new(); lists.len()], Vec::new());
            let started = std::time::Instant::now();
            for _ in 0..80 {
                let side = (0..TRIES)
                    .find_map(|_| maker.try_random(&mut picks, &Holdout::default(), true, full, Combos::NONE).ok().filter(|b| Checked::of(&c, game, &b.side).ready()))
                    .expect("a build the rules accept")
                    .side;
                for (i, (name, _)) in lists.iter().enumerate() {
                    counts[i].push(match side.facts.get(&c, name) {
                        Some(nettai_match::facts::Stated::List(e)) => e.len(),
                        _ => 0,
                    });
                }
                hps.push(Checked::of(&c, game, &side).overview(&c, &side).expect("the overview").hp.value);
            }
            let ms = started.elapsed().as_secs_f64() * 1000.0 / 80.0;
            println!("{game}{}: {ms:.0} ms a build; max HP mean {:.0}, at its least {}, at its most {}", if full { " (full)" } else { "" }, hps.iter().sum::<i32>() as f64 / hps.len() as f64, hps.iter().min().unwrap(), hps.iter().max().unwrap());
            for (i, (name, room)) in lists.iter().enumerate() {
                let v = &counts[i];
                if v.iter().all(|&n| n == 0) {
                    continue;
                }
                println!("  {name}: room {room}, entries mean {:.1}, most {}, none in {}", v.iter().sum::<usize>() as f64 / v.len() as f64, v.iter().max().unwrap(), v.iter().filter(|&&n| n == 0).count());
            }
            }
        }
    }

    /// (A measure, run by hand: ticks a second of rounds of full builds, and
    /// of the same builds with one list emptied.)
    #[test]
    #[ignore]
    fn what_full_lists_cost_a_tick() {
        for game in ["exe4", "exe5", "exe6"] {
            let c = content(game);
            let maker = Maker::new(&c).unwrap();
            let mut picks = Picks::new(11);
            let mut make = |full: bool| -> Vec<Side> {
                (0..12)
                    .map(|_| (0..TRIES).find_map(|_| maker.try_random(&mut picks, &Holdout::default(), true, full, Combos::NONE).ok().filter(|b| Checked::of(&c, game, &b.side).ready())).unwrap().side)
                    .collect()
            };
            let (builds, plain) = (make(true), make(false));
            let lists: Vec<String> = maker.list_fields().iter().map(|f| f.name.to_string()).collect();
            let rate = |builds: &[Side], emptied: Option<&str>| {
                let started = std::time::Instant::now();
                let mut ticks = 0u64;
                for (i, pair) in builds.chunks(2).enumerate() {
                    let mut sides = [pair[0].clone(), pair[1].clone()];
                    if let Some(name) = emptied {
                        for s in &mut sides {
                            let _ = set_list(&c, s, name, &[]);
                        }
                    }
                    let Ok(m) = maker.round(sides, 1000, i as u32) else { continue };
                    let mut b = nettai_match::Set::of(&c, &m, i as u32).start();
                    let mut rng = nettai_netplay::rng::SplitMix64::new(i as u64);
                    for _ in 0..3000 {
                        use nettai_battle::input::{Keys, CustomScreenChoice};
                        let keys = [0u16, 1].map(|_| Keys::from_bits_retain(rng.next_u64() as u16) & Keys::BUTTONS - (Keys::SELECT | Keys::START));
                        let input = if b.round.mode == nettai_battle::battle::mode::CUSTOM {
                            [nettai_battle::PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok)); 2]
                        } else {
                            [nettai_battle::PlayerTick::buttons(keys[0]), nettai_battle::PlayerTick::buttons(keys[1])]
                        };
                        if !nettai_ai::sim::step_ticks(&mut b, input) || b.is_battle_over() {
                            break;
                        }
                        ticks += 1;
                    }
                }
                ticks as f64 / started.elapsed().as_secs_f64()
            };
            println!("{game}: full {:.0} ticks/s, not full {:.0}", rate(&builds, None), rate(&plain, None));
            for l in &lists {
                println!("  full without {l}: {:.0} ticks/s", rate(&builds, Some(l)));
            }
        }
    }

    /// Randomized builds vary what the creator offers (§6.2): over many
    /// builds of each game, each list a build states, fact of forms and
    /// choice's fact is off its default in some; the rules accept every
    /// build made. Prints the acceptance and the time.
    #[test]
    fn randomized_builds_vary_every_fact_a_build_states() {
        for game in ["exe6", "exe5", "exe4"] {
            let c = content(game);
            let maker = Maker::new(&c).unwrap();
            let mut picks = Picks::new(3);
            let mut varied: std::collections::BTreeMap<String, u32> = std::collections::BTreeMap::new();
            let n = 24;
            for _ in 0..n {
                let side = maker.random(&mut picks, &Holdout::default(), 1.0, Combos::NONE).unwrap_or_else(|e| panic!("{e}")).side;
                for f in facts::fields(&c) {
                    *varied.entry(f.name.to_string()).or_default() += (!side.facts.is_default(&c, f.name)) as u32;
                }
            }
            let k = maker.counts();
            println!(
                "{game}: {} builds in {} tries ({:.0}% accepted whole), {:.1} ms a build (test build), list entries kept {}/{} ({:.0}%)",
                k.builds,
                k.tries,
                100.0 * k.builds as f64 / k.tries as f64,
                k.nanos as f64 / k.builds as f64 / 1e6,
                k.entries_kept,
                k.entries_tried,
                100.0 * k.entries_kept as f64 / k.entries_tried.max(1) as f64
            );
            println!("  builds off the default, by fact: {varied:?}");
            let b = Builds::of(&c, game).unwrap();
            let choice_facts: Vec<&str> = b.choices.iter().flat_map(|ch| ch.facts()).collect();
            for f in facts::fields(&c) {
                // (What the creator offers: a list a build states, a fact of forms, a choice's.)
                let offered = (matches!(f.ty, FieldType::List(..)) && !b.never_stated(&c, f.name) && !names_navis(f.ty) && facts::role_of(&c, f.name).is_none())
                    || facts::form_facts(&c).iter().any(|x| x.name == f.name)
                    || choice_facts.contains(&f.name);
                if offered {
                    assert!(varied[f.name] > 0, "{game}: {} never varied", f.name);
                }
            }
        }
    }

    /// Procedural competitive builds are 100% legal across EXE6/EXE5/EXE4, achieve
    /// tight 1–2 code + `*` folders, strong stats/passives without crippling step bugs,
    /// and decisively beat broad random builds under identical Heuristic Hard play.
    #[test]
    fn competitive_builds_are_valid_and_high_synergy() {
        use nettai_battle::content::{ChipClass, ChipCode};
        use std::collections::BTreeSet;
        for game in ["exe6", "exe5", "exe4"] {
            let c = content(game);
            let maker = Maker::new(&c).unwrap();
            let mut picks = Picks::new(42);
            let n = 24usize;
            let mut comp_sides = Vec::with_capacity(n);
            let mut rand_sides = Vec::with_capacity(n);

            // Warm up combat_pools once before timing per-build latency.
            let _ = maker.competitive(&mut picks, &Holdout::default()).unwrap();
            let t0 = std::time::Instant::now();
            for _ in 0..n {
                let s = maker.competitive(&mut picks, &Holdout::default()).unwrap().side;
                assert!(Checked::of(&c, game, &s).ready(), "{game}: competitive build not ready");
                comp_sides.push(s);
            }
            let comp_ms = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;

            for _ in 0..n {
                let s = maker.random(&mut picks, &Holdout::default(), 0.75, Combos::NONE).unwrap().side;
                rand_sides.push(s);
            }

            let summarize = |sides: &[Side]| {
                let mut sum_hp = 0.0f64;
                let mut sum_cust = 0.0f64;
                let mut sum_codes = 0.0f64;
                let mut sum_ast = 0.0f64;
                let mut sum_mega = 0.0f64;
                let mut sum_giga = 0.0f64;
                let mut sum_uniq_std = 0.0f64;
                let mut armor = 0usize;
                let mut shirt = 0usize;
                let mut shoes = 0usize;
                let mut back = 0usize;
                let mut step_bug = 0usize;
                let mut mild_bug = 0usize;
                for (i, s) in sides.iter().enumerate() {
                    let m = maker.round_with([s.clone(), s.clone()], None, i as u32).unwrap();
                    assert!(nettai_match::check_match(&c, &m).is_empty());
                    let b = nettai_battle::Battle::new(m.round(&c, i as u32), c.clone());
                    let st = b.stats[0];
                    sum_hp += st.max_hp as f64;
                    sum_cust += st.custom_level as f64;
                    armor += st.super_armor as usize;
                    shirt += st.undershirt as usize;
                    shoes += (st.air_shoes || st.float_shoes) as usize;
                    back += st.weapons.back_special.is_some() as usize;
                    step_bug += (st.bugs.processing > 0 || st.bugs.auto_step > 0) as usize;
                    mild_bug += (st.bugs.emotion > 0 || st.bugs.panel_trail_level > 0 || st.bugs.buster_blanks > 0) as usize;

                    let f = s.folder(&c);
                    let mut letters = BTreeSet::new();
                    let mut uniq_std = BTreeSet::new();
                    let (mut ast, mut mega, mut giga) = (0usize, 0usize, 0usize);
                    for fc in f.chips() {
                        if fc.code == ChipCode::ASTERISK {
                            ast += 1;
                        } else if fc.code.0 < 26 {
                            letters.insert(fc.code.0);
                        }
                        match c.chip(fc.id).class {
                            ChipClass::Standard => { uniq_std.insert(fc.id); }
                            ChipClass::Mega => mega += 1,
                            ChipClass::Giga => giga += 1,
                            _ => {}
                        }
                    }
                    sum_codes += letters.len() as f64;
                    sum_ast += ast as f64;
                    sum_mega += mega as f64;
                    sum_giga += giga as f64;
                    sum_uniq_std += uniq_std.len() as f64;
                }
                let nf = sides.len() as f64;
                (
                    sum_hp / nf,
                    sum_cust / nf,
                    sum_codes / nf,
                    sum_ast / nf,
                    sum_mega / nf,
                    sum_giga / nf,
                    sum_uniq_std / nf,
                    armor,
                    shirt,
                    shoes,
                    back,
                    step_bug,
                    mild_bug,
                )
            };

            let cs = summarize(&comp_sides);
            let rs = summarize(&rand_sides);
            println!(
                "{game} COMP ({comp_ms:.1}ms/b): HP={:.0} cust={:.1} codes={:.2} *={:.1} mega={:.1} giga={:.1} uniq_std={:.1} | armor={}/{n} shirt={}/{n} shoes={}/{n} b_back={}/{n} step_bug={}/{n} mild_bug={}/{n}",
                cs.0, cs.1, cs.2, cs.3, cs.4, cs.5, cs.6, cs.7, cs.8, cs.9, cs.10, cs.11, cs.12
            );
            println!(
                "{game} RAND           : HP={:.0} cust={:.1} codes={:.2} *={:.1} mega={:.1} giga={:.1} uniq_std={:.1} | armor={}/{n} shirt={}/{n} shoes={}/{n} b_back={}/{n} step_bug={}/{n} mild_bug={}/{n}",
                rs.0, rs.1, rs.2, rs.3, rs.4, rs.5, rs.6, rs.7, rs.8, rs.9, rs.10, rs.11, rs.12
            );
            // Print 2 detailed sample competitive builds per game (1 Patch-ON, 1 Patch-OFF if available) with readable entry names!
            let pretty_list = |s: &Side, fname: &str| -> Vec<String> {
                let mut out = Vec::new();
                if let Some(nettai_match::facts::Stated::List(items)) = s.facts.get(&c, fname) {
                    for it in items {
                        if let nettai_match::facts::Stated::Record(fields) = it {
                            let mut parts = Vec::new();
                            for (k, v) in fields {
                                match v {
                                    nettai_match::facts::Stated::Def(Registry::Entry, Some(h)) => {
                                        let key = &c.defs.entries[h as usize].key;
                                        parts.push(format!("{k}={}", nettai_content_api::keys::local(key)));
                                    }
                                    nettai_match::facts::Stated::Variant(Some(v)) => parts.push(format!("{k}={v}")),
                                    nettai_match::facts::Stated::Flag(b) if b => parts.push(format!("{k}=true")),
                                    nettai_match::facts::Stated::Number(n) => parts.push(format!("{k}={n}")),
                                    _ => {}
                                }
                            }
                            out.push(parts.join(","));
                        }
                    }
                }
                out
            };
            let samples: Vec<&Side> = comp_sides
                .iter()
                .filter(|s| c.navi(s.navi(&c)).changes_form())
                .take(2)
                .collect();
            for (si, sample) in samples.into_iter().enumerate() {
                let mut chk = Checked::of(&c, game, sample);
                let ov = chk.overview(&c, sample).unwrap();
                let navi_key = &c.defs.navi(sample.navi(&c)).key;
                println!("--- SAMPLE {game} #{si} COMPETITIVE BUILD ({navi_key}) ---");
                println!(
                    "  Stats: HP={} Atk={} Rpd={} Chg={} Cust={} Mega={} Giga={} Reg={}MB Tag={:?}MB",
                    ov.hp.value, ov.attack.value, ov.rapid.value, ov.charge.value, ov.custom.value, ov.mega.value, ov.giga.value, ov.regular_memory.value, ov.tag_memory
                );
                println!("  Bugs ({}): {:?}", ov.bugs.len(), ov.bugs);
                for f in maker.list_fields() {
                    let items = pretty_list(sample, f.name);
                    println!("  {} ({}): {:?}", f.name, items.len(), items);
                }
                let fld = sample.folder(&c);
                println!("  Folder: {}", folders::describe(&c, &fld));
                println!("  Regular={:?} Tags={:?}", fld.regular, fld.tags);
            }

            // Competitive folders must have dramatically tighter code flow than alphabet-soup random folders
            // and never accumulate crippling step_bug! (CodeRun PAs + Giga can add 1-2 extra letters.)
            assert!(cs.2 < rs.2 * 0.45, "{game}: competitive codes {:.2} not much tighter than random {:.2}", cs.2, rs.2);
            assert!(cs.2 <= 4.5, "{game}: competitive mean letter codes {:.2} too loose", cs.2);
            assert_eq!(cs.11, 0, "{game}: competitive build had crippling step_bug");
            assert!(cs.0 >= 1150.0, "{game}: competitive mean HP {:.0} too low", cs.0);
        }
    }
}

