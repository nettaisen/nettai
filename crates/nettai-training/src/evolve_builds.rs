//! Empirical win-rate discovery + MAP-Elites (Quality-Diversity) evolutionary
//! build optimizer for EXE6, EXE5, and EXE4.
//!
//! 100% engine-driven (zero hardcoded chip, NaviCust, or Patch Card names):
//! 1. **Phase 1 (Empirical Screening)**: Plays mirrored matches across diverse
//!    procedural builds using the same AI on both seats to learn Bayesian
//!    empirical win-rate ratings for every chip, primary code, NaviCust program,
//!    and Patch Card.
//! 2. **Phase 2 (MAP-Elites Evolution)**: Maintains a diverse archive bucketed
//!    by `(patch_on/off, style, primary_code)` + LinkNavi niches, applying
//!    empirically-guided folder mutations, 2D NaviCust repacking, Patch Card
//!    knapsack swaps, and body×folder crossover, selecting strictly by mirrored
//!    match win rate in the real battle engine.
//! 3. **Native Serialization**: Saves/loads standard `nettai-match` `SideFile`
//!    TOML archives (`exe6.toml`, `exe5.toml`, `exe4.toml`) usable directly in
//!    self-play training and dedicated competitive evaluation suites.

use crate::builds::{Combos, Holdout, Maker};
use crate::heuristic;
use nettai_ai::net::{Network, Scratch, SearchConfig};
use nettai_ai::observe::{AttackHistory, MatchMemory, Names, Observation, ObservationExtras, probe_custom_screen_buttons};
use nettai_ai::probe;
use nettai_ai::protocol::ButtonEffect;
use nettai_ai::search::{self, FightContext, FightHistory, ProtocolCache};
use nettai_ai::sim;
use nettai_battle::battle::mode;
use nettai_battle::content::{ChipClass, ChipCode, ChipFlags, Content, PlayerFact};
use nettai_battle::custom::folder::FOLDER_SIZE;
use nettai_battle::custom::screen::{Phase, SLOTS};
use nettai_battle::custom::FolderChip;
use nettai_battle::input::{CustomScreenChoice, Keys};
use nettai_battle::setup::GaugeSpeed;
use nettai_battle::PlayerTick;
use nettai_content_api::{ChipHandle, PanelPos, Registry};
use nettai_match::build::Checked;
use nettai_match::file::{SideFile, resolve_side, side_file};
use nettai_match::{Match, Picks, Set, Side, check, folders};
use nettai_netplay::rng::SplitMix64;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// One evolved competitive build stored in a TOML archive.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ArchivedBuild {
    pub niche: String,
    pub elo: f32,
    pub wins: u32,
    pub losses: u32,
    pub draws: u32,
    pub hp: u16,
    pub custom: u8,
    pub codes: u8,
    pub has_patch_cards: bool,
    pub side: SideFile,
}

/// Complete MAP-Elites build archive for one game (`exe6.toml`, `exe5.toml`, `exe4.toml`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BuildArchiveFile {
    pub game: String,
    pub generation: u32,
    pub evaluator: String,
    pub builds: Vec<ArchivedBuild>,
}

/// Save an archive file as human-readable TOML.
pub fn save_archive(path: &Path, archive: &BuildArchiveFile) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create archive dir: {e}"))?;
    }
    let text = toml::to_string_pretty(archive).map_err(|e| format!("serialize archive: {e}"))?;
    std::fs::write(path, text).map_err(|e| format!("write {}: {e}", path.display()))
}

/// Load all valid `Side` builds from a TOML archive file.
pub fn load_archive(content: &Content, game: &str, path: &Path) -> Result<Vec<Side>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let arc: BuildArchiveFile = toml::from_str(&text).map_err(|e| format!("parse {}: {e}", path.display()))?;
    let mut out = Vec::with_capacity(arc.builds.len());
    for (i, b) in arc.builds.iter().enumerate() {
        let mut probs = Vec::new();
        if let Some(side) = resolve_side(content, game, &b.side, &format!("archive[{i}]"), &mut probs)
            && probs.is_empty()
        {
            out.push(side);
        }
    }
    if out.is_empty() {
        return Err(format!("no valid {game} builds loaded from {}", path.display()));
    }
    Ok(out)
}

/// Bayesian empirical win-rate ratings learned purely from played battles.
#[derive(Clone, Debug, Default)]
pub struct EmpiricalRatings {
    pub chips: HashMap<ChipHandle, (f32, f32)>,
    pub codes: [(f32, f32); 26],
    pub entries: HashMap<u16, (f32, f32)>,
}

impl EmpiricalRatings {
    pub fn record(&mut self, content: &Content, list_fields: &[String], side: &Side, score: f32) {
        let fld = side.folder(content);
        let mut seen_chips = BTreeSet::new();
        let mut code_counts = [0u8; 26];
        for fc in fld.chips() {
            seen_chips.insert(fc.id);
            if fc.code.0 < 26 {
                code_counts[fc.code.0 as usize] = code_counts[fc.code.0 as usize].saturating_add(1);
            }
        }
        for id in seen_chips {
            let e = self.chips.entry(id).or_insert((0.0, 0.0));
            e.0 += score;
            e.1 += 1.0;
        }
        if let Some((dom, &cnt)) = code_counts.iter().enumerate().max_by_key(|&(_, c)| c)
            && cnt >= 4
        {
            self.codes[dom].0 += score;
            self.codes[dom].1 += 1.0;
        }
        for fname in list_fields {
            if let Some(nettai_match::facts::Stated::List(items)) = side.facts.get(content, fname) {
                let mut seen_entries = BTreeSet::new();
                for it in items {
                    if let nettai_match::facts::Stated::Record(fields) = it {
                        for (_, v) in fields {
                            if let nettai_match::facts::Stated::Def(Registry::Entry, Some(h)) = v {
                                seen_entries.insert(h);
                            }
                        }
                    }
                }
                for h in seen_entries {
                    let e = self.entries.entry(h).or_insert((0.0, 0.0));
                    e.0 += score;
                    e.1 += 1.0;
                }
            }
        }
    }

    pub fn chip_rate(&self, id: ChipHandle) -> f32 {
        let (w, n) = self.chips.get(&id).copied().unwrap_or((0.0, 0.0));
        (w + 6.0) / (n + 12.0)
    }

    pub fn code_rate(&self, code: ChipCode) -> f32 {
        if code == ChipCode::ASTERISK {
            return 1.0;
        }
        if (code.0 as usize) < 26 {
            let (w, n) = self.codes[code.0 as usize];
            (w + 4.0) / (n + 8.0)
        } else {
            0.5
        }
    }

    pub fn entry_rates_map(&self) -> HashMap<u16, f32> {
        self.entries
            .iter()
            .map(|(&h, &(w, n))| (h, (w + 5.0) / (n + 10.0)))
            .collect()
    }

    pub fn top_codes(&self, k: usize) -> Vec<u8> {
        let mut ranked: Vec<(u8, f32)> = (0..26u8)
            .map(|c| {
                let (w, n) = self.codes[c as usize];
                (c, (w + 4.0) / (n + 8.0))
            })
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        ranked.into_iter().take(k).map(|(c, _)| c).collect()
    }
}

/// Summary metadata for a build's MAP-Elites niche.
#[derive(Clone, Debug)]
struct BuildMeta {
    niche: String,
    hp: u16,
    custom: u8,
    codes: u8,
    has_patch_cards: bool,
}

fn inspect_build(content: &Arc<Content>, game: &str, side: &Side, top_codes: &[u8]) -> Option<BuildMeta> {
    let m = Match {
        sides: [side.clone(), side.clone()],
        ..Match::empty(content, game).ok()?
    };
    let b = check::set_up(content, &m).ok()?;
    let st = b.stats[0];
    let has_patch_cards = matches!(
        side.facts.get(content, "patch_cards"),
        Some(nettai_match::facts::Stated::List(v)) if !v.is_empty()
    );
    let fld = side.folder(content);
    let mut letters = BTreeSet::new();
    let mut counts = [0u8; 26];
    for fc in fld.chips() {
        if fc.code.0 < 26 {
            letters.insert(fc.code.0);
            if matches!(content.chip(fc.id).class, ChipClass::Standard | ChipClass::Mega) {
                counts[fc.code.0 as usize] = counts[fc.code.0 as usize].saturating_add(1);
            }
        }
    }
    let primary_code = counts
        .iter()
        .enumerate()
        .max_by_key(|&(_, c)| c)
        .filter(|&(_, &c)| c > 0)
        .map(|(i, _)| ChipCode(i as u8));

    let niche = if !content.navi(side.navi(content)).changes_form() {
        let code_tag = primary_code.map_or('*', |c| c.letter());
        format!("link_{}", if top_codes.iter().take(3).any(|&t| Some(ChipCode(t)) == primary_code) { code_tag } else { 'X' })
    } else {
        let patch_tag = if has_patch_cards { "patch" } else { "nopatch" };
        let style_tag = if st.gauge_speed == GaugeSpeed::Slow || (st.attack >= 4 && st.rapid >= 4) {
            "buster"
        } else if st.gauge_speed == GaugeSpeed::Fast || st.custom_level >= 7 {
            "fast"
        } else {
            "bal"
        };
        let code_tag = match primary_code {
            Some(c) if top_codes.contains(&c.0) => format!("{}", c.letter()),
            _ => "other".to_string(),
        };
        format!("{patch_tag}_{style_tag}_{code_tag}")
    };

    Some(BuildMeta {
        niche,
        hp: st.max_hp,
        custom: st.custom_level,
        codes: letters.len() as u8,
        has_patch_cards,
    })
}

/// Evaluator used on BOTH seats during mirrored build-strength matches.
#[derive(Clone)]
enum BuildEvaluator {
    Heuristic(heuristic::Level),
    /// Historical league of neural checkpoints (rotates per mirrored pair to prevent
    /// co-evolution local-maximum lock-in; both seats of every pair use the same checkpoint).
    NeuralLeague {
        nets: Vec<Arc<Network>>,
        knobs: Vec<SearchConfig>,
        label: String,
    },
}

struct NeuralSeat {
    net: Arc<Network>,
    knobs: SearchConfig,
    names: Arc<Names>,
    rng: SplitMix64,
    obs: Observation,
    scratch: Scratch,
    ring: FightHistory,
    attack_log: AttackHistory,
    memory: MatchMemory,
    my_inputs: [Keys; 64],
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
    fight_ticks: u32,
}

impl NeuralSeat {
    fn new(net: Arc<Network>, knobs: SearchConfig, names: Arc<Names>, seed: u64) -> Self {
        let scratch = net.scratch();
        let ring = FightHistory::new(knobs.delay, knobs.k);
        Self {
            net,
            knobs,
            names,
            rng: SplitMix64::new(seed ^ 0x4B7B_21DA),
            obs: Observation::new(),
            scratch,
            ring,
            attack_log: AttackHistory::default(),
            memory: MatchMemory::default(),
            my_inputs: [Keys::empty(); 64],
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
            fight_ticks: 0,
        }
    }

    fn reset_fight(&mut self) {
        self.ring.clear();
        self.my_inputs = [Keys::empty(); 64];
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
        self.memory.clear_turn_temporal();
        self.fight_ticks = 0;
    }

    fn screen_tick(&mut self, battle: &nettai_battle::Battle, side: u8) -> Option<CustomScreenChoice> {
        if !self.in_screen {
            self.in_screen = true;
            self.screen_decisions = 0;
            self.refused_slots = 0;
            self.refused_forms = 0;
            self.buttons_probed = false;
            self.reset_fight();
        }
        let scr = battle.custom.sides[side as usize].screen.as_ref().filter(|s| s.phase == Phase::Choosing)?;
        if !self.buttons_probed {
            self.button_effects = probe_custom_screen_buttons(battle, side);
            self.buttons_probed = true;
        }
        let only_ok = self.screen_decisions >= 18;
        let extra = ObservationExtras {
            delay: self.knobs.delay,
            log: self.attack_log,
            refused_slots: self.refused_slots,
            refused_forms: self.refused_forms,
            screen_decisions: self.screen_decisions,
            only_ok,
            button_effects: self.button_effects,
            enemy_stationary_ticks: self.enemy_stationary_ticks,
            own_stationary_ticks: self.own_stationary_ticks,
            memory: self.memory,
            parallel_custom_screen_sim: false,
        };
        let dec = search::decide_custom_screen(
            battle,
            side,
            &extra,
            &self.knobs,
            self.knobs.temperature,
            self.rng.next_u64(),
            &self.names,
            &self.net,
            &mut self.obs,
            &mut self.scratch,
        )?;
        let _ = scr;
        self.screen_decisions = self.screen_decisions.saturating_add(1);
        Some(dec.choice)
    }

    fn fight_tick(&mut self, battle: &nettai_battle::Battle, side: u8) -> Keys {
        if self.in_screen {
            self.in_screen = false;
        }
        self.attack_log.push(battle);
        self.memory.push(battle, side);
        if !sim::fight_runs(battle) {
            return Keys::empty();
        }
        let ft = self.fight_ticks;
        self.ring.record(ft, battle, self.attack_log, self.memory);
        let k = self.knobs.k.max(1);
        if self.cmd_dimmed_only && !battle.is_dimmed() {
            self.cmd_queue.clear();
            self.cmd_dimmed_only = false;
        }
        if self.cmd_queue.is_empty() && ft % k == 0 {
            if let Some((snap_tick, snap, attack_log, memory)) = self.ring.take(ft) {
                let ep = if snap.sees(side, side ^ 1) { sim::enemy_seen_panel(&snap, side) } else { None };
                match (ep, self.enemy_last_panel) {
                    (Some(cur), Some(prev)) if cur == prev => self.enemy_stationary_ticks = self.enemy_stationary_ticks.saturating_add(k),
                    (Some(cur), _) => {
                        self.enemy_last_panel = Some(cur);
                        self.enemy_stationary_ticks = 0;
                    }
                    (None, _) => {}
                }
                let mut past = Vec::new();
                for t in snap_tick..ft {
                    past.push(self.my_inputs[(t as usize) % 64]);
                }
                let ctx = FightContext {
                    snap,
                    side,
                    past_inputs: past,
                    luck: self.rng.next_u64(),
                    knobs: self.knobs.clone(),
                    attack_log,
                    enemy_stationary_ticks: self.enemy_stationary_ticks,
                    own_stationary_ticks: self.own_stationary_ticks,
                    memory,
                    protocol_cache: self.protocol_cache.clone(),
                    search_temp: self.knobs.temperature,
                    telemetry: None,
                };
                let dec = search::decide_fight(ctx, &self.names, &self.net, &mut self.obs, &mut self.scratch);
                self.held_first = dec.first;
                self.held_after = dec.after;
                self.held_first_ticks = dec.first_ticks;
                self.decision_age = 0;
                if !dec.cmd_queue.is_empty() {
                    self.cmd_queue = dec.cmd_queue;
                    self.cmd_dimmed_only = dec.cmd_dimmed_only;
                }
                self.protocol_cache = dec.protocol_cache;
            }
        }
        let out = if !self.cmd_queue.is_empty() {
            let keys = self.cmd_queue[0].0;
            if self.cmd_queue[0].1 <= 1 {
                self.cmd_queue.remove(0);
            } else {
                self.cmd_queue[0].1 -= 1;
            }
            keys
        } else if self.decision_age < self.held_first_ticks as u32 {
            self.held_first
        } else {
            self.held_after
        };
        if !battle.is_dimmed() {
            let op = sim::navi_panel(battle, side);
            match (op, self.own_last_panel) {
                (Some(cur), Some(prev)) if cur == prev => self.own_stationary_ticks = self.own_stationary_ticks.saturating_add(1),
                (Some(cur), _) => {
                    self.own_last_panel = Some(cur);
                    self.own_stationary_ticks = 0;
                }
                (None, _) => {}
            }
        }
        self.my_inputs[(ft as usize) % 64] = out & !(Keys::L | Keys::R);
        self.decision_age = self.decision_age.saturating_add(1);
        self.fight_ticks = self.fight_ticks.wrapping_add(1);
        out
    }
}

enum SeatPlayer {
    Heuristic(heuristic::Fighter),
    Neural(Box<NeuralSeat>),
}

impl SeatPlayer {
    fn screen_tick(&mut self, battle: &nettai_battle::Battle, side: u8) -> Option<CustomScreenChoice> {
        match self {
            SeatPlayer::Heuristic(f) => f.screen_tick(battle, side),
            SeatPlayer::Neural(ai) => ai.screen_tick(battle, side),
        }
    }

    fn fight_tick(&mut self, battle: &nettai_battle::Battle, side: u8) -> Keys {
        match self {
            SeatPlayer::Heuristic(f) => f.fight_tick(battle, side),
            SeatPlayer::Neural(ai) => ai.fight_tick(battle, side),
        }
    }
}

impl BuildEvaluator {
    fn from_config(cfg: &EvolveConfig) -> Result<Self, String> {
        if cfg.neural_weights.is_empty() {
            return Ok(BuildEvaluator::Heuristic(cfg.level));
        }
        let mut nets = Vec::with_capacity(cfg.neural_weights.len());
        let mut knobs = Vec::with_capacity(cfg.neural_weights.len());
        let mut names = Vec::with_capacity(cfg.neural_weights.len());
        for path in &cfg.neural_weights {
            let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
            let net = Arc::new(Network::from_safetensors(&bytes)?);
            let mut k = net
                .level("hard")
                .cloned()
                .ok_or_else(|| format!("missing 'hard' level in {}", path.display()))?;
            k.delay = 8;
            k.leaf_v_weight = if net.has_state_eval_v4() { 0.30 } else { 0.50 };
            k.evade_weight = 0.25;
            k.threat_weight = 0.65;
            k.custom_screen_sim_2step = false;
            k.custom_screen_sim_weight = 1.80;
            k.custom_screen_sim_lt_weight = 0.12;
            if cfg.neural_full {
                k.candidates = k.candidates.max(6);
                k.horizon = 52;
                k.sim_2p_weight = 0.40;
                k.custom_screen_sim_k = 10;
                k.custom_screen_sim_ticks = 280;
            } else {
                // Fast neural build-eval mode: full Transformer + StateEval v4 Custom Screen + fast search.
                k.candidates = 2;
                k.horizon = 36;
                k.sim_2p_weight = 0.0;
                k.custom_screen_sim_k = 4;
                k.custom_screen_sim_ticks = 180;
            }
            let stem = path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .unwrap_or("net");
            names.push(stem.to_string());
            nets.push(net);
            knobs.push(k);
        }
        let mode_tag = if cfg.neural_full { "hard" } else { "fast" };
        let label = format!("neural_{mode_tag}[{}]", names.join("+"));
        Ok(BuildEvaluator::NeuralLeague { nets, knobs, label })
    }

    fn label(&self) -> String {
        match self {
            BuildEvaluator::Heuristic(lvl) => format!("heuristic_{lvl:?}").to_lowercase(),
            BuildEvaluator::NeuralLeague { label, .. } => label.clone(),
        }
    }

    fn make_pair(&self, names: &Arc<Names>, pair_idx: usize, seed: u64) -> [SeatPlayer; 2] {
        match self {
            BuildEvaluator::Heuristic(lvl) => [
                SeatPlayer::Heuristic(heuristic::Fighter::inline(*lvl, seed ^ 0xA11CE).with_open_custom(false)),
                SeatPlayer::Heuristic(heuristic::Fighter::inline(*lvl, seed ^ 0xB0B05).with_open_custom(false)),
            ],
            BuildEvaluator::NeuralLeague { nets, knobs, .. } => {
                let idx = pair_idx % nets.len();
                let net = &nets[idx];
                let k = &knobs[idx];
                [
                    SeatPlayer::Neural(Box::new(NeuralSeat::new(Arc::clone(net), k.clone(), Arc::clone(names), seed ^ 0xA11CE))),
                    SeatPlayer::Neural(Box::new(NeuralSeat::new(Arc::clone(net), k.clone(), Arc::clone(names), seed ^ 0xB0B05))),
                ]
            }
        }
    }
}

/// Play one full round between `a` (seat 0) and `b` (seat 1) using identical
/// evaluator on both seats (fair 8-tick delay, public state only).
/// Returns `+1.0` if seat 0 won, `0.0` if seat 1 won, `0.5` on draw/timeout.
#[allow(clippy::too_many_arguments)]
fn play_build_match(
    content: &Arc<Content>,
    maker: &Maker,
    names: &Arc<Names>,
    a: &Side,
    b: &Side,
    seed: u64,
    max_fight_ticks: u32,
    eval: &BuildEvaluator,
    pair_idx: usize,
) -> f32 {
    let m_seed = (seed & 0xFFFF_FFFF) as u32;
    let Ok(m) = maker.round_with([a.clone(), b.clone()], None, m_seed) else {
        return 0.5;
    };
    let mut battle = Set::of(content, &m, m_seed).start();
    let mut fighters = eval.make_pair(names, pair_idx, seed);
    let mut rng = SplitMix64::new(seed ^ 0x9E37_79B9);
    let mut opener_at: Option<u32> = None;
    let mut opener_side = 0usize;
    let mut fight_ticks = 0u32;
    let mut screen_ticks = 0u32;
    let mut total_ticks = 0u32;
    let max_total = max_fight_ticks * 4 + 6000;
    while fight_ticks < max_fight_ticks && total_ticks < max_total && screen_ticks < 2400 {
        if let Some(nettai_battle::RoundEnd::Error(_)) = battle.round_end() {
            return 0.5;
        }
        if battle.round.mode == mode::FIGHTING
            && matches!(
                battle.fight.state,
                nettai_battle::battle::fight::WIN | nettai_battle::battle::fight::LOSE | nettai_battle::battle::fight::DRAW
            )
        {
            let local = battle.round.local_side as usize & 1;
            let winner = match battle.fight.state {
                nettai_battle::battle::fight::WIN => Some(local),
                nettai_battle::battle::fight::LOSE => Some(local ^ 1),
                _ => None,
            };
            return match winner {
                Some(0) => 1.0,
                Some(1) => 0.0,
                _ => 0.5,
            };
        }
        let in_custom = battle.round.mode == mode::CUSTOM;
        let fighting = sim::fight_runs(&battle);
        if in_custom {
            screen_ticks += 1;
            opener_at = None;
        } else {
            screen_ticks = 0;
            if fighting && !battle.is_dimmed() {
                fight_ticks += 1;
            }
        }
        let mut opener_l = [false; 2];
        if sim::may_open(&battle) {
            let at = *opener_at.get_or_insert_with(|| {
                opener_side = (rng.next_u64() & 1) as usize;
                total_ticks + 2 + (rng.next_u64() % 18) as u32
            });
            if sim::presses_l(total_ticks, at) {
                opener_l[opener_side] = true;
            }
        } else {
            opener_at = None;
        }
        let mut ticks = [PlayerTick::default(); 2];
        if in_custom {
            for s in 0..2 {
                if battle.custom.sides[s]
                    .screen
                    .is_some_and(|sc| sc.phase == nettai_battle::custom::screen::Phase::Choosing)
                    && let Some(ch) = fighters[s].screen_tick(&battle, s as u8)
                {
                    ticks[s] = PlayerTick::default().with_choice(Some(ch));
                }
            }
        } else {
            for s in 0..2 {
                let mut k = fighters[s].fight_tick(&battle, s as u8) & !(Keys::START | Keys::SELECT);
                if fighting {
                    if opener_l[s] {
                        k.insert(Keys::L);
                    }
                    ticks[s] = PlayerTick::buttons(k);
                }
            }
        }
        if !sim::step_ticks(&mut battle, ticks) {
            break;
        }
        total_ticks += 1;
    }
    // Tie-break truncated stalls by remaining HP fraction so ultra-tanky stalemates still resolve smoothly.
    let f0 = sim::navi_hp(&battle, 0) as f32 / sim::navi_max_hp(&battle, 0).max(1) as f32;
    let f1 = sim::navi_hp(&battle, 1) as f32 / sim::navi_max_hp(&battle, 1).max(1) as f32;
    if (f0 - f1).abs() < 0.02 { 0.5 } else if f0 > f1 { 0.75 } else { 0.25 }
}

/// Empirically-guided folder mutation: removes 1–2 lowest-rated / off-code / mismatched-gauge
/// chips and replaces them with high-empirical-rating same-code or `*` chips, keeping 1 copy max
/// per Mega/Giga and style-coherent Regular/Tag chips.
pub fn mutate_folder_guided(
    content: &Arc<Content>,
    game: &str,
    side: &mut Side,
    picks: &mut Picks,
    ratings: &EmpiricalRatings,
    profs: &[[f32; probe::PROBE_WIDTH]],
) -> Result<bool, String> {
    let m0 = Match {
        sides: [side.clone(), side.clone()],
        ..Match::empty(content, game)?
    };
    let mut b = check::set_up(content, &m0)?;
    let st = b.stats[0];
    let pool = folders::pool(content, game, &mut b, 0);
    if pool.len() < 8 {
        return Ok(false);
    }

    let mut folder = side.folder(content);
    let mut chips: Vec<FolderChip> = folder.chips().collect();
    if chips.len() != FOLDER_SIZE {
        return Ok(false);
    }

    // Identify dominant primary letter code(s).
    let mut counts = [0u8; 26];
    for fc in &chips {
        if fc.code.0 < 26 && matches!(content.chip(fc.id).class, ChipClass::Standard | ChipClass::Mega) {
            counts[fc.code.0 as usize] = counts[fc.code.0 as usize].saturating_add(1);
        }
    }
    let mut ranked_codes: Vec<(u8, u8)> = counts.iter().enumerate().filter(|&(_, &c)| c > 0).map(|(i, &c)| (i as u8, c)).collect();
    ranked_codes.sort_by(|a, b| b.1.cmp(&a.1));
    let mut primary_codes: Vec<ChipCode> = ranked_codes.iter().take(2).map(|&(c, _)| ChipCode(c)).collect();
    if primary_codes.is_empty() {
        let top = ratings.top_codes(6);
        let c = top[picks.below(top.len().max(1))];
        primary_codes.push(ChipCode(c));
    }
    let is_buster = st.gauge_speed == GaugeSpeed::Slow || (st.attack >= 4 && st.rapid >= 4);

    // Score each current chip slot so weaker / mismatched-gauge chips are dropped first,
    // while strong empirically-winning off-code splashes (Giga, Mega, or Standard) survive!
    let slot_badness = |fc: FolderChip| -> f32 {
        let d = content.chip(fc.id);
        let p = profs.get(fc.id.0 as usize);
        let rate = ratings.chip_rate(fc.id);
        let mut score = rate;
        let on_code = fc.code == ChipCode::ASTERISK || primary_codes.contains(&fc.code);
        if !on_code {
            match d.class {
                ChipClass::Giga => {}
                ChipClass::Mega => score -= if rate >= 0.48 { 0.04 } else { 0.12 },
                ChipClass::Standard => score -= if rate >= 0.50 { 0.08 } else { 0.20 },
                _ => score -= 0.15,
            }
        }
        if let Some(p) = p {
            // Penalize SloGauge on low-Atk non-buster builds and FstGauge on SlowBuster builds!
            if !is_buster && p[16] < -0.15 {
                score -= 0.35;
            }
            if is_buster && p[16] > 0.15 {
                score -= 0.20;
            }
        }
        1.0 - score
    };

    // Pick 1–2 distinct chip IDs to drop (biased toward worst `slot_badness`).
    let mut uniq_slots: Vec<(ChipHandle, f32)> = Vec::new();
    for fc in &chips {
        if !uniq_slots.iter().any(|(id, _)| *id == fc.id) {
            uniq_slots.push((fc.id, slot_badness(*fc)));
        }
    }
    uniq_slots.sort_by(|a, b| b.1.total_cmp(&a.1));
    let n_drop_ids = (1 + picks.below(2)).min(uniq_slots.len());
    let mut drop_ids: Vec<ChipHandle> = Vec::new();
    for _ in 0..n_drop_ids {
        let top = uniq_slots.len().min(6);
        let idx = picks.below(top);
        drop_ids.push(uniq_slots.remove(idx).0);
    }
    chips.retain(|fc| !drop_ids.contains(&fc.id));
    let freed = FOLDER_SIZE.saturating_sub(chips.len());
    if freed == 0 {
        return Ok(false);
    }

    // Build empirically-weighted replacement candidates: primary codes & `*` at full weight,
    // plus off-code splashes across ALL classes (Giga, Mega, and Standard) whenever empirically
    // strong or high-utility so real meta splashes emerge naturally from win-rate selection.
    let mut cands: Vec<(ChipHandle, ChipCode, bool, f32)> = Vec::new();
    for &id in &pool {
        let d = content.chip(id);
        if d.flags.contains(ChipFlags::DARK) {
            continue;
        }
        if matches!(d.class, ChipClass::Mega | ChipClass::Giga) && chips.iter().any(|c| c.id == id) {
            continue;
        }
        let p = profs.get(id.0 as usize);
        if let Some(p) = p {
            if !is_buster && p[16] < -0.15 {
                continue;
            }
        }
        let rate = ratings.chip_rate(id);
        let high_util = p.is_some_and(|p| p[10] > 0.5 || p[7] > 0.5 || p[11] > 0.5 || p[24] > 0.5) || d.trap.is_some();
        let best_off_code = || -> Option<ChipCode> {
            d.codes
                .iter()
                .copied()
                .max_by(|&a, &b| ratings.code_rate(a).total_cmp(&ratings.code_rate(b)))
        };
        let (code, on_code, splash_mult) = if d.codes.contains(&ChipCode::ASTERISK) {
            (ChipCode::ASTERISK, true, 1.0)
        } else if let Some(&c) = d.codes.iter().find(|c| primary_codes.contains(c)) {
            (c, true, 1.0)
        } else if d.class == ChipClass::Giga {
            let Some(c) = best_off_code() else { continue };
            (c, false, 1.0)
        } else if d.class == ChipClass::Mega {
            let Some(c) = best_off_code() else { continue };
            let m = if rate >= 0.50 || high_util { 0.55 } else { 0.25 };
            (c, false, m)
        } else {
            let Some(c) = best_off_code() else { continue };
            let m = if rate >= 0.52 || high_util { 0.22 } else { 0.06 };
            (c, false, m)
        };
        // Strong nonlinear preference for proven winners!
        let mut w = (rate / 0.50).powf(4.0) * splash_mult;
        if let Some(p) = p {
            if high_util {
                w *= 1.5;
            }
            if (!is_buster && p[16] > 0.15) || (is_buster && p[16] < -0.15) {
                w *= 1.8;
            }
        }
        if matches!(d.class, ChipClass::Mega | ChipClass::Giga) {
            w *= 1.6;
        }
        cands.push((id, code, on_code, w.max(0.01)));
    }
    if cands.is_empty() {
        return Ok(false);
    }

    let cw: Vec<f32> = cands.iter().map(|x| x.3).collect();
    let total_w: f32 = cw.iter().sum();
    let pick_cand = |picks: &mut Picks| -> usize {
        let mut u = ((picks.next() >> 11) as f64 / (1u64 << 53) as f64) as f32 * total_w;
        for (i, &w) in cw.iter().enumerate() {
            u -= w;
            if u <= 0.0 {
                return i;
            }
        }
        cw.len() - 1
    };

    for _ in 0..80 {
        if chips.len() >= FOLDER_SIZE {
            break;
        }
        let (id, code, on_code, _) = cands[pick_cand(picks)];
        let d = content.chip(id);
        if matches!(d.class, ChipClass::Mega | ChipClass::Giga) && chips.iter().any(|c| c.id == id) {
            continue;
        }
        let want = if d.class == ChipClass::Standard {
            let copies = if on_code { 2 + picks.below(3) } else { 1 + picks.below(2) };
            copies.min(FOLDER_SIZE - chips.len())
        } else {
            1
        };
        for _ in 0..want {
            chips.push(FolderChip::new(id, code));
            if !b.check_folder(0, &chips, None, None, false).is_empty() {
                chips.pop();
                break;
            }
        }
    }
    if chips.len() != FOLDER_SIZE {
        return Ok(false);
    }

    // Re-pick smart style-aligned Regular chip.
    let mut reg_cands: Vec<(u8, f32)> = (0..FOLDER_SIZE as u8)
        .filter(|&i| b.check_folder(0, &chips, Some(i), None, true).is_empty())
        .map(|i| {
            let fc = chips[i as usize];
            let p = profs.get(fc.id.0 as usize);
            let mut s = ratings.chip_rate(fc.id);
            if fc.code == ChipCode::ASTERISK {
                s *= 1.6;
            }
            if let Some(p) = p {
                if (!is_buster && p[16] > 0.15) || (is_buster && p[16] < -0.15) {
                    s *= 3.0;
                } else if p[7] > 0.5 || p[10] > 0.5 {
                    s *= 1.8;
                }
            }
            (i, s)
        })
        .collect();
    reg_cands.sort_by(|a, b| b.1.total_cmp(&a.1));
    let regular = if reg_cands.is_empty() {
        None
    } else {
        Some(reg_cands[picks.below(reg_cands.len().min(3))].0)
    };

    // Re-pick matching-code Tag chips where supported.
    let mut tags = None;
    if content.defs.fact_field(PlayerFact::TagChips).is_some() {
        let mut tc: Vec<((u8, u8), f32)> = Vec::new();
        for a in 0..FOLDER_SIZE as u8 {
            if Some(a) == regular {
                continue;
            }
            for b_i in (a + 1)..FOLDER_SIZE as u8 {
                if Some(b_i) == regular {
                    continue;
                }
                let ca = chips[a as usize];
                let cb = chips[b_i as usize];
                if (ca.code == cb.code || ca.code == ChipCode::ASTERISK || cb.code == ChipCode::ASTERISK)
                    && b.check_folder(0, &chips, regular, Some((a, b_i)), true).is_empty()
                {
                    tc.push(((a, b_i), ratings.chip_rate(ca.id) + ratings.chip_rate(cb.id)));
                }
            }
        }
        if !tc.is_empty() {
            tc.sort_by(|a, b| b.1.total_cmp(&a.1));
            tags = Some(tc[picks.below(tc.len().min(4))].0);
        }
    }

    folder.chips = std::array::from_fn(|i| Some(chips[i]));
    folder.regular = regular;
    folder.tags = tags;
    side.set_folder(content, &folder)?;
    Ok(Checked::of(content, game, side).ready())
}

/// Crossover: combine Parent A's body (Navi, Forms, NaviCust, Patch Cards) with
/// Parent B's Folder, legally repairing Mega/Giga caps if needed.
fn crossover_build(
    content: &Arc<Content>,
    game: &str,
    body_parent: &Side,
    folder_parent: &Side,
    picks: &mut Picks,
    ratings: &EmpiricalRatings,
    profs: &[[f32; probe::PROBE_WIDTH]],
) -> Option<Side> {
    let mut child = body_parent.clone();
    let fld = folder_parent.folder(content);
    child.set_folder(content, &fld).ok()?;
    if Checked::of(content, game, &child).ready() {
        return Some(child);
    }
    // Repair if body_parent has lower Mega/Giga/Regular/Tag caps than folder_parent.
    let m0 = Match {
        sides: [child.clone(), child.clone()],
        ..Match::empty(content, game).ok()?
    };
    let mut b = check::set_up(content, &m0).ok()?;
    let pool = folders::pool(content, game, &mut b, 0);
    let mut chips: Vec<FolderChip> = Vec::with_capacity(FOLDER_SIZE);
    for fc in fld.chips() {
        chips.push(fc);
        if !b.check_folder(0, &chips, None, None, false).is_empty() {
            chips.pop();
        }
    }
    let std_cands: Vec<(ChipHandle, ChipCode)> = pool
        .iter()
        .filter_map(|&id| {
            let d = content.chip(id);
            if d.class == ChipClass::Standard && d.codes.contains(&ChipCode::ASTERISK) {
                Some((id, ChipCode::ASTERISK))
            } else {
                None
            }
        })
        .collect();
    for _ in 0..80 {
        if chips.len() >= FOLDER_SIZE || std_cands.is_empty() {
            break;
        }
        let (id, code) = std_cands[picks.below(std_cands.len())];
        chips.push(FolderChip::new(id, code));
        if !b.check_folder(0, &chips, None, None, false).is_empty() {
            chips.pop();
        }
    }
    if chips.len() != FOLDER_SIZE {
        return None;
    }
    let repaired = nettai_match::Folder {
        chips: std::array::from_fn(|i| Some(chips[i])),
        regular: None,
        tags: None,
    };
    child.set_folder(content, &repaired).ok()?;
    let _ = mutate_folder_guided(content, game, &mut child, picks, ratings, profs);
    Checked::of(content, game, &child).ready().then_some(child)
}

/// Light mutation applied during self-play training when sampling from an evolved
/// archive (30% of draws) so the AI sees rich local variations around elites.
pub fn light_mutate_for_training(content: &Arc<Content>, game: &str, base: &Side, picks: &mut Picks) -> Side {
    let mut copy = base.clone();
    let profs = probe::chip_profiles(content);
    let ratings = EmpiricalRatings::default();
    if mutate_folder_guided(content, game, &mut copy, picks, &ratings, &profs).unwrap_or(false)
        && Checked::of(content, game, &copy).ready()
    {
        copy
    } else {
        base.clone()
    }
}

/// Configuration for one MAP-Elites evolutionary build discovery run.
#[derive(Clone, Debug)]
pub struct EvolveConfig {
    pub threads: usize,
    pub seed: u64,
    pub screen_deals: usize,
    pub generations: usize,
    pub offspring_per_gen: usize,
    pub eval_opponents: usize,
    pub val_deals: usize,
    pub max_fight_ticks: u32,
    pub level: heuristic::Level,
    /// Optional neural AI checkpoint league (overrides `level` when non-empty).
    pub neural_weights: Vec<PathBuf>,
    /// Use full `hard` search instead of fast neural mode when evaluating builds with neural AIs.
    pub neural_full: bool,
    /// Optional prior archive TOML (or directory containing `{game}.toml`) to warm-start Phase 1.
    pub seed_archive: Option<PathBuf>,
}

impl Default for EvolveConfig {
    fn default() -> Self {
        Self {
            threads: 8,
            seed: 777001,
            screen_deals: 600,
            generations: 20,
            offspring_per_gen: 48,
            eval_opponents: 6,
            val_deals: 48,
            max_fight_ticks: 6_000,
            level: heuristic::Level::Hard,
            neural_weights: Vec::new(),
            neural_full: false,
            seed_archive: None,
        }
    }
}

#[derive(Clone)]
struct Elite {
    side: Side,
    meta: BuildMeta,
    elo: f32,
    wins: u32,
    losses: u32,
    draws: u32,
}

/// Run full Empirical Screening + MAP-Elites Evolution for `game`, returning the
/// evolved `BuildArchiveFile` and printing generation progress + final head-to-head
/// validation against uniform-random and Gen-0 builds.
pub fn evolve_game(content: &Arc<Content>, game: &str, cfg: &EvolveConfig) -> Result<BuildArchiveFile, String> {
    let maker = Arc::new(Maker::new(content)?);
    let profs = probe::chip_profiles(content);
    let list_fields = maker.list_field_names();
    let mut ratings = EmpiricalRatings::default();
    let mut rng = SplitMix64::new(cfg.seed);
    let n_threads = cfg.threads.max(1);

    let eval = BuildEvaluator::from_config(cfg)?;
    println!(
        "\n==================== EVOLVING {game} (threads={n_threads}, eval={}) ====================",
        eval.label()
    );

    // ---- Phase 1: Empirical Win-Rate Screening ----
    let t0 = std::time::Instant::now();
    let seed_pool_n = 96usize;
    let mut init_sides: Vec<Side> = Vec::with_capacity(seed_pool_n);
    // Optional warm-start from a previous archive (keeps up to half the seed pool from prior
    // elites and fills the rest with fresh procedural builds to prevent local-maximum lock-in).
    if let Some(seed_path) = &cfg.seed_archive {
        let p = if seed_path.is_dir() {
            seed_path.join(format!("{game}.toml"))
        } else {
            seed_path.clone()
        };
        if p.exists() {
            match load_archive(content, game, &p) {
                Ok(mut prior) => {
                    let take = prior.len().min(seed_pool_n / 2);
                    prior.truncate(take);
                    println!("[{game}] Warm-started Phase 1 with {take} elites from {}", p.display());
                    init_sides.extend(prior);
                }
                Err(e) => eprintln!("[{game}] Warning: could not load seed archive {}: {e}", p.display()),
            }
        }
    }
    let fresh_n = seed_pool_n.saturating_sub(init_sides.len());
    if fresh_n > 0 {
        let next = AtomicUsize::new(0);
        let built: Vec<std::sync::Mutex<Option<Side>>> = (0..fresh_n).map(|_| std::sync::Mutex::new(None)).collect();
        std::thread::scope(|s| {
            for _ in 0..n_threads.min(fresh_n) {
                let maker = &maker;
                let next = &next;
                let built = &built;
                let base_seed = cfg.seed;
                s.spawn(move || {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= fresh_n {
                            break;
                        }
                        let mut p = Picks::new(base_seed.wrapping_add(i as u64 * 1009) as u32);
                        let res = if i % 6 == 0 {
                            maker.random_with(&mut p, &Holdout::default(), 0.75, 0.5, Combos::NONE)
                        } else {
                            maker.competitive(&mut p, &Holdout::default())
                        };
                        if let Ok(b) = res {
                            *built[i].lock().unwrap() = Some(b.side);
                        }
                    }
                });
            }
        });
        for m in built {
            if let Some(side) = m.into_inner().unwrap() {
                init_sides.push(side);
            }
        }
    }
    println!(
        "[{game}] Built {} seed builds in {:.1}s; running {} mirrored screening deals ({} games)...",
        init_sides.len(),
        t0.elapsed().as_secs_f64(),
        cfg.screen_deals,
        cfg.screen_deals * 2
    );

    let screen_pairs: Vec<(usize, usize, u64)> = (0..cfg.screen_deals)
        .map(|_| {
            let a = (rng.next_u64() as usize) % init_sides.len();
            let mut b = (rng.next_u64() as usize) % init_sides.len();
            if b == a {
                b = (a + 1) % init_sides.len();
            }
            (a, b, rng.next_u64())
        })
        .collect();

    let t1 = std::time::Instant::now();
    let screen_scores = eval_pairs_parallel(content, &maker, &init_sides, &screen_pairs, n_threads, cfg.max_fight_ticks, &eval);
    let mut init_w = vec![0.0f32; init_sides.len()];
    let mut init_n = vec![0.0f32; init_sides.len()];
    for (&(a, b, _), &sa) in screen_pairs.iter().zip(&screen_scores) {
        let sb = 2.0 - sa;
        init_w[a] += sa;
        init_n[a] += 2.0;
        init_w[b] += sb;
        init_n[b] += 2.0;
        ratings.record(content, &list_fields, &init_sides[a], sa * 0.5);
        ratings.record(content, &list_fields, &init_sides[b], sb * 0.5);
    }
    let top_codes = ratings.top_codes(8);
    let top_code_str: String = top_codes.iter().map(|&c| ChipCode(c).letter()).collect();
    println!(
        "[{game}] Phase 1 screening done in {:.1}s ({:.1} g/s) | top empirical codes: {top_code_str}",
        t1.elapsed().as_secs_f64(),
        (cfg.screen_deals * 2) as f64 / t1.elapsed().as_secs_f64().max(0.01)
    );

    // Seed MAP-Elites archive from screened builds.
    let mut archive: BTreeMap<String, Elite> = BTreeMap::new();
    for (i, side) in init_sides.iter().enumerate() {
        let Some(meta) = inspect_build(content, game, side, &top_codes) else { continue };
        let wr = if init_n[i] > 0.0 { init_w[i] / init_n[i] } else { 0.5 };
        let elo = 1500.0 + 400.0 * ((wr.clamp(0.03, 0.97)) / (1.0 - wr.clamp(0.03, 0.97))).log10();
        let entry = Elite {
            side: side.clone(),
            meta: meta.clone(),
            elo,
            wins: init_w[i].round() as u32,
            losses: (init_n[i] - init_w[i]).round() as u32,
            draws: 0,
        };
        archive
            .entry(meta.niche)
            .and_modify(|cur| {
                if entry.elo > cur.elo {
                    *cur = entry.clone();
                }
            })
            .or_insert(entry);
    }
    let gen0_snapshot: Vec<Side> = archive.values().map(|e| e.side.clone()).collect();
    println!("[{game}] Seeded MAP-Elites archive with {} niches (mean Elo {:.1})", archive.len(), mean_elo(&archive));

    // ---- Phase 2: MAP-Elites Evolutionary Loop ----
    for gen_idx in 1..=cfg.generations {
        let tg = std::time::Instant::now();
        let elites: Vec<Elite> = archive.values().cloned().collect();
        let entry_rates = ratings.entry_rates_map();

        // Generate mutated/crossed offspring in parallel.
        let mut offspring: Vec<Side> = Vec::with_capacity(cfg.offspring_per_gen);
        {
            let next = AtomicUsize::new(0);
            let slots: Vec<std::sync::Mutex<Option<Side>>> = (0..cfg.offspring_per_gen).map(|_| std::sync::Mutex::new(None)).collect();
            let gen_seed = rng.next_u64();
            std::thread::scope(|s| {
                for _ in 0..n_threads.min(cfg.offspring_per_gen) {
                    let maker = &maker;
                    let content = &content;
                    let elites = &elites;
                    let ratings = &ratings;
                    let entry_rates = &entry_rates;
                    let profs = &profs;
                    let next = &next;
                    let slots = &slots;
                    s.spawn(move || {
                        loop {
                            let i = next.fetch_add(1, Ordering::Relaxed);
                            if i >= slots.len() {
                                break;
                            }
                            let mut p = Picks::new(gen_seed.wrapping_add(i as u64 * 7919) as u32);
                            // Tournament selection over archive elites (prefers top-Elo elites while keeping diversity).
                            let pick_parent = |p: &mut Picks| -> &Elite {
                                let a = &elites[p.below(elites.len())];
                                let b = &elites[p.below(elites.len())];
                                if b.elo > a.elo { b } else { a }
                            };
                            let parent = pick_parent(&mut p);
                            let mut child = parent.side.clone();
                            let op = p.below(100);
                            let ok = if op < 45 {
                                // Empirically-guided folder mutation (most frequent lever!)
                                mutate_folder_guided(content, game, &mut child, &mut p, ratings, profs).unwrap_or(false)
                            } else if op < 68 {
                                // 2D NaviCust repacking mutation
                                maker.mutate_side_list(&mut child, &mut p, false, entry_rates).unwrap_or(false)
                                    && Checked::of(content, game, &child).ready()
                            } else if op < 85 && parent.meta.has_patch_cards {
                                // Patch Card knapsack mutation
                                maker.mutate_side_list(&mut child, &mut p, true, entry_rates).unwrap_or(false)
                                    && Checked::of(content, game, &child).ready()
                            } else if op < 95 {
                                // Body × Folder crossover
                                let other = pick_parent(&mut p);
                                if let Some(c) = crossover_build(content, game, &parent.side, &other.side, &mut p, ratings, profs) {
                                    child = c;
                                    true
                                } else {
                                    false
                                }
                            } else {
                                // Fresh competitive immigrant for global exploration
                                if let Ok(b) = maker.competitive(&mut p, &Holdout::default()) {
                                    child = b.side;
                                    true
                                } else {
                                    false
                                }
                            };
                            if ok && Checked::of(content, game, &child).ready() {
                                *slots[i].lock().unwrap() = Some(child);
                            }
                        }
                    });
                }
            });
            for m in slots {
                if let Some(side) = m.into_inner().unwrap() {
                    offspring.push(side);
                }
            }
        }
        if offspring.is_empty() {
            continue;
        }

        // Evaluate every offspring against `eval_opponents` diverse elites from the archive (mirrored pairs!).
        let mut combined: Vec<Side> = elites.iter().map(|e| e.side.clone()).collect();
        let off_base = combined.len();
        combined.extend(offspring.iter().cloned());

        let mut eval_pairs: Vec<(usize, usize, u64)> = Vec::with_capacity(offspring.len() * cfg.eval_opponents);
        let mut sorted_elite_idx: Vec<usize> = (0..elites.len()).collect();
        sorted_elite_idx.sort_by(|&a, &b| elites[b].elo.total_cmp(&elites[a].elo));
        let top_half = (elites.len() / 2).max(1);
        for oi in 0..offspring.len() {
            for k in 0..cfg.eval_opponents {
                // Half against top-half elites, half across full archive for broad meta robustness.
                let ei = if k % 2 == 0 {
                    sorted_elite_idx[(rng.next_u64() as usize) % top_half]
                } else {
                    (rng.next_u64() as usize) % elites.len()
                };
                eval_pairs.push((off_base + oi, ei, rng.next_u64()));
            }
        }

        let scores = eval_pairs_parallel(content, &maker, &combined, &eval_pairs, n_threads, cfg.max_fight_ticks, &eval);
        let mut off_w = vec![0.0f32; offspring.len()];
        let mut off_n = vec![0.0f32; offspring.len()];
        let mut off_opp_elo = vec![0.0f32; offspring.len()];
        let mut elite_delta = vec![0.0f32; elites.len()];

        for (&(ca, eb, _), &sa) in eval_pairs.iter().zip(&scores) {
            let oi = ca - off_base;
            let sb = 2.0 - sa;
            off_w[oi] += sa;
            off_n[oi] += 2.0;
            off_opp_elo[oi] += elites[eb].elo * 2.0;
            // Gentle Elo update for defending elites so stale elites deflate if outpaced.
            let exp_b = 1.0 / (1.0 + 10.0f32.powf((1550.0 - elites[eb].elo) / 400.0));
            elite_delta[eb] += 6.0 * (sb * 0.5 - exp_b);
            ratings.record(content, &list_fields, &offspring[oi], sa * 0.5);
            ratings.record(content, &list_fields, &elites[eb].side, sb * 0.5);
        }
        for (ei, e) in elites.iter().enumerate() {
            if let Some(cur) = archive.get_mut(&e.meta.niche) {
                cur.elo = (cur.elo + elite_delta[ei]).clamp(1100.0, 2200.0);
            }
        }

        let mut promoted = 0usize;
        for (oi, side) in offspring.into_iter().enumerate() {
            if off_n[oi] < 2.0 {
                continue;
            }
            let Some(meta) = inspect_build(content, game, &side, &top_codes) else { continue };
            let wr = (off_w[oi] / off_n[oi]).clamp(0.02, 0.98);
            let avg_opp = off_opp_elo[oi] / off_n[oi];
            let cand_elo = avg_opp + 400.0 * (wr / (1.0 - wr)).log10();
            let cand = Elite {
                side,
                meta: meta.clone(),
                elo: cand_elo,
                wins: off_w[oi].round() as u32,
                losses: (off_n[oi] - off_w[oi]).round() as u32,
                draws: 0,
            };
            match archive.get_mut(&meta.niche) {
                Some(cur) if cand.elo > cur.elo => {
                    *cur = cand;
                    promoted += 1;
                }
                None => {
                    archive.insert(meta.niche, cand);
                    promoted += 1;
                }
                _ => {}
            }
        }
        let best_elo = archive.values().map(|e| e.elo).fold(0.0f32, f32::max);
        println!(
            "[{game} Gen {:2}/{}] {:.1}s | niches={} promoted={} | mean_elo={:.1} max_elo={:.1}",
            gen_idx,
            cfg.generations,
            tg.elapsed().as_secs_f64(),
            archive.len(),
            promoted,
            mean_elo(&archive),
            best_elo
        );
    }

    // ---- Phase 3: Head-to-Head Verification (Evolved Elites vs Uniform Random & Gen 0) ----
    let mut final_elites: Vec<Elite> = archive.into_values().collect();
    final_elites.sort_by(|a, b| b.elo.total_cmp(&a.elo));
    let top_k = final_elites.len().min(20);
    let top_sides: Vec<Side> = final_elites[..top_k].iter().map(|e| e.side.clone()).collect();
    let mut rand_sides: Vec<Side> = Vec::with_capacity(24);
    let mut rp = Picks::new(cfg.seed.wrapping_add(99999) as u32);
    for _ in 0..24 {
        if let Ok(b) = maker.random_with(&mut rp, &Holdout::default(), 0.75, 0.5, Combos::NONE) {
            rand_sides.push(b.side);
        }
    }
    let val_vs_rand = head_to_head_rate(content, &maker, &top_sides, &rand_sides, cfg.val_deals, cfg.seed ^ 0x1111, n_threads, cfg.max_fight_ticks, &eval);
    let val_vs_gen0 = head_to_head_rate(content, &maker, &top_sides, &gen0_snapshot, cfg.val_deals, cfg.seed ^ 0x2222, n_threads, cfg.max_fight_ticks, &eval);
    println!(
        "[{game} VALIDATION (same AI both seats, {}g each)] Evolved Top-{top_k} vs Random: {:.1}% | vs Gen-0 Competitive: {:.1}%",
        cfg.val_deals * 2,
        100.0 * val_vs_rand,
        100.0 * val_vs_gen0
    );

    // Print top 4 evolved builds in full human-readable detail!
    for (rank, e) in final_elites.iter().take(4).enumerate() {
        let mut chk = Checked::of(content, game, &e.side);
        let ov = chk.overview(content, &e.side);
        let fld = e.side.folder(content);
        println!(
            "  #{rank} [{}] Elo={:.0} ({}W-{}L) HP={} Cust={} Codes={} Patch={}",
            e.meta.niche, e.elo, e.wins, e.losses, e.meta.hp, e.meta.custom, e.meta.codes, e.meta.has_patch_cards
        );
        if let Some(ov) = ov {
            println!(
                "     Stats: HP={} Atk={} Rpd={} Chg={} Cust={} Mega={} Giga={} Bugs={}",
                ov.hp.value, ov.attack.value, ov.rapid.value, ov.charge.value, ov.custom.value, ov.mega.value, ov.giga.value, ov.bugs.len()
            );
        }
        println!("     Folder: {}", folders::describe(content, &fld));
    }

    let builds = final_elites
        .into_iter()
        .map(|e| ArchivedBuild {
            niche: e.meta.niche,
            elo: e.elo,
            wins: e.wins,
            losses: e.losses,
            draws: e.draws,
            hp: e.meta.hp,
            custom: e.meta.custom,
            codes: e.meta.codes,
            has_patch_cards: e.meta.has_patch_cards,
            side: side_file(content, &e.side),
        })
        .collect();

    Ok(BuildArchiveFile {
        game: game.to_string(),
        generation: cfg.generations as u32,
        evaluator: eval.label(),
        builds,
    })
}

fn eval_pairs_parallel(
    content: &Arc<Content>,
    maker: &Arc<Maker>,
    sides: &[Side],
    pairs: &[(usize, usize, u64)],
    n_threads: usize,
    max_fight_ticks: u32,
    eval: &BuildEvaluator,
) -> Vec<f32> {
    let names = Arc::new(Names::of(content));
    let next = AtomicUsize::new(0);
    let results: Vec<std::sync::Mutex<f32>> = (0..pairs.len()).map(|_| std::sync::Mutex::new(1.0)).collect();
    std::thread::scope(|s| {
        for _ in 0..n_threads.min(pairs.len().max(1)) {
            let content = content;
            let maker = maker;
            let names = &names;
            let next = &next;
            let results = &results;
            s.spawn(move || {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= pairs.len() {
                        break;
                    }
                    let (a, b, sd) = pairs[i];
                    let leg0 = play_build_match(content, maker, names, &sides[a], &sides[b], sd, max_fight_ticks, eval, i);
                    let leg1 = 1.0 - play_build_match(content, maker, names, &sides[b], &sides[a], sd ^ 0x5555, max_fight_ticks, eval, i);
                    *results[i].lock().unwrap() = leg0 + leg1;
                }
            });
        }
    });
    results.into_iter().map(|m| m.into_inner().unwrap()).collect()
}

#[allow(clippy::too_many_arguments)]
fn head_to_head_rate(
    content: &Arc<Content>,
    maker: &Arc<Maker>,
    group_a: &[Side],
    group_b: &[Side],
    deals: usize,
    seed: u64,
    n_threads: usize,
    max_fight_ticks: u32,
    eval: &BuildEvaluator,
) -> f32 {
    if group_a.is_empty() || group_b.is_empty() || deals == 0 {
        return 0.5;
    }
    let mut combined: Vec<Side> = group_a.to_vec();
    let b_off = combined.len();
    combined.extend(group_b.iter().cloned());
    let mut rng = SplitMix64::new(seed);
    let pairs: Vec<(usize, usize, u64)> = (0..deals)
        .map(|_| {
            let a = (rng.next_u64() as usize) % group_a.len();
            let b = b_off + (rng.next_u64() as usize) % group_b.len();
            (a, b, rng.next_u64())
        })
        .collect();
    let scores = eval_pairs_parallel(content, maker, &combined, &pairs, n_threads, max_fight_ticks, eval);
    scores.iter().sum::<f32>() / (deals as f32 * 2.0)
}

fn mean_elo(archive: &BTreeMap<String, Elite>) -> f32 {
    if archive.is_empty() {
        return 1500.0;
    }
    archive.values().map(|e| e.elo).sum::<f32>() / archive.len() as f32
}
