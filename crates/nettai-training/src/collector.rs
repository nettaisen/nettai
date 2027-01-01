//! Multi-threaded Rust self-play data collector and duplicate-deal evaluator
//! for `nettai-ai` (Stage 0 heuristic bootstrap & Stage 1..N Expert Iteration).
//!
//! Runs complete battles across persistent worker threads (each caching its
//! Luau runtimes per game), packs present observation tokens into compact
//! CSR arrays for zero-overhead transfer to Python, and backfills exact round
//! outcomes and realized 300-tick HP deltas onto every recorded decision.

use crate::bots::{Bot, BotKind};
use crate::builds::{Combos, Holdout, Maker};
use crate::heuristic;
use nettai_ai::act;
use nettai_ai::net::{Heads, Network, Scratch};
use nettai_ai::search::SearchConfig;
use nettai_ai::observe::{self, AttackHistory, MatchMemory, Names, Observation, ObservationExtras, legal_custom_screen_actions, probe_custom_screen_buttons};
use nettai_ai::protocol::ButtonEffect;
use nettai_ai::search::{self, FightContext, ProtocolCache, opener_wait, custom_screen_choice_to_action};
use nettai_ai::sim;
use nettai_ai::spec;
use nettai_battle::battle::{fight, mode};
use nettai_battle::custom::screen::{FORM_LIST_ENTRIES, Phase, SLOTS, SlotKind, SlotState};
use nettai_battle::hud::CustomGauge;
use nettai_battle::input::{Keys, CustomScreenChoice};
use nettai_battle::{Battle, Content, PlayerTick};
use nettai_content_api::PanelPos;
use nettai_match::{Picks, Set};
use nettai_netplay::rng::SplitMix64;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Load one game's battle content headlessly (no graphics/sound assets needed).
pub fn load_game(content: Option<&Path>, game: &str) -> Result<Arc<Content>, String> {
    let dir = content.map(Path::to_path_buf).unwrap_or_else(nettai_content::index::content);
    let (content, _) = nettai_content::load::load_battle(&dir, game).map_err(|r| format!("{game}: {r}"))?;
    Ok(Arc::new(content))
}

/// Suppress redundant panic-hook stderr spam when headless rollouts catch engine failures.
pub fn quiet_engine_panics() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = std::panic::take_hook();
        std::panic::set_hook(Box::new(|_| {}));
    });
}

const INPUT_RING: usize = 64;
const HP_DELTA_HORIZON: usize = 300;
const MAX_SCREEN_TICKS: u32 = 3600;

/// Re-exported heuristic AI difficulty level for Stage 0 bootstrap & benchmarking.
pub use heuristic::Level as HeuristicLevel;

/// Controller specification for one seat of a collected or evaluated round.
#[derive(Clone)]
pub enum SeatAgent {
    Heuristic(heuristic::Level),
    Bot(BotKind),
    Neural {
        net: Arc<Network>,
        knobs: SearchConfig,
        search_temp: f32,
        /// Optional diagnostic-only overrides: swap screen or fight with heuristic to isolate bottlenecks.
        screen_override: Option<heuristic::Level>,
        fight_override: Option<heuristic::Level>,
    },
}

/// Configuration for [`Collector`].
#[derive(Clone, Debug)]
pub struct CollectorConfig {
    pub games: Vec<String>,
    pub threads: usize,
    pub content: Option<PathBuf>,
    pub randomize: f64,
    pub full_lists: f64,
    /// Fraction of deals using procedural/evolved competitive high-synergy builds (`0.0` = pure broad random).
    pub competitive_share: f64,
    /// Optional directory holding evolved TOML archives (`exe6.toml`, `exe5.toml`, `exe4.toml`).
    pub competitive_archive: Option<PathBuf>,
    pub max_fight_ticks: u32,
    pub practice: f64,
}

impl Default for CollectorConfig {
    fn default() -> CollectorConfig {
        CollectorConfig {
            games: vec!["exe6".into(), "exe5".into(), "exe4".into()],
            threads: 4,
            content: None,
            randomize: 0.75,
            full_lists: 0.5,
            competitive_share: 0.0,
            competitive_archive: None,
            max_fight_ticks: 18_000,
            practice: 0.25,
        }
    }
}

/// Draw a matched-tier pair of builds: both evolved/procedural competitive (with chance
/// `cfg.competitive_share`) or both broad random (`Maker::random_with`).
/// When `cfg.competitive_share <= 0.0`, consumes zero extra RNG so existing seeds stay bit-for-bit identical.
/// When `0.0 < cfg.competitive_share < 1.0` and an evolved archive is loaded, mixes 70% archive builds
/// (half pure elite, half lightly mutated) with 30% fresh procedural competitive builds to prevent
/// co-evolution local-maximum collapse while keeping power-matched pairs.
/// When `cfg.competitive_share >= 1.0` and an archive is loaded, draws pure archive builds for clean eval.
fn draw_build_pair(game: &LoadedGame, cfg: &CollectorConfig, picks: &mut Picks, mirror: bool) -> Result<[crate::builds::Build; 2], String> {
    let comp = cfg.competitive_share > 0.0 && (cfg.competitive_share >= 1.0 || crate::builds::chance(picks, cfg.competitive_share));
    let pure_archive_eval = comp && cfg.competitive_share >= 1.0 && !game.archive.is_empty();
    let use_archive = comp
        && !game.archive.is_empty()
        && (pure_archive_eval || picks.below(10) < 7);
    let draw_one = |picks: &mut Picks| -> Result<crate::builds::Build, String> {
        if use_archive {
            let base = &game.archive[picks.below(game.archive.len())];
            let side = if !pure_archive_eval && picks.below(2) == 0 {
                crate::evolve_builds::light_mutate_for_training(&game.content, &game.name, base, picks)
            } else {
                base.clone()
            };
            Ok(crate::builds::Build { side })
        } else if comp {
            game.maker.draw_build(picks, &Holdout::default(), cfg.randomize, cfg.full_lists, 1.0, Combos::NONE)
        } else {
            game.maker.random_with(picks, &Holdout::default(), cfg.randomize, cfg.full_lists, Combos::NONE)
        }
    };
    let b0 = draw_one(picks)?;
    let b1 = if mirror { b0.clone() } else { draw_one(picks)? };
    Ok([b0, b1])
}

/// Options for one [`Collector::collect`] batch.
#[derive(Clone)]
pub struct CollectOpts {
    pub rounds: usize,
    pub seat0: SeatAgent,
    pub seat1: SeatAgent,
    pub seed: u64,
    pub delay: (u16, u16),
    pub k: u32,
    pub record_seats: [bool; 2],
    pub fight_sample_rate: f32,
    pub judged_cost: f32,
    /// Optional shadow teacher for on-policy DAgger labeling on [`SeatAgent::Neural`] seats:
    /// The neural policy still executes its own actions (visiting its own state distribution), while
    /// the shadow teacher records what it would have pressed on those exact delayed states.
    pub teacher: Option<heuristic::Level>,
}

/// Options for pure self-play counterfactual Custom Screen rollouts ([`Collector::collect_custom_screen_cf`]).
#[derive(Clone)]
pub struct CustomScreenCfOpts {
    pub rounds: usize,
    pub agent: SeatAgent,
    pub opponent: SeatAgent,
    pub seed: u64,
    pub max_candidates: usize,
    pub rollout_ticks: u32,
    pub cf_temp: f32,
}

/// Options for causal pairwise Common-Random-Numbers (CRN) fight counterfactual
/// collection ([`Collector::collect_fight_cf`]).
#[derive(Clone)]
pub struct FightCfOpts {
    pub rounds: usize,
    pub agent: SeatAgent,
    pub opponent: SeatAgent,
    pub seed: u64,
    pub sample_every: u32,
    pub leaf_horizon: u32,
    pub rollout_ticks: u32,
}

/// Options for variance-reduced paired duplicate-deal self-play ([`Collector::collect_paired_selfplay`]).
#[derive(Clone)]
pub struct PairedSelfPlayOpts {
    pub deals: usize,
    pub learner: SeatAgent,
    pub opponent: SeatAgent,
    pub seed: u64,
    pub delay: (u16, u16),
    pub k: u32,
    pub fight_sample_rate: f32,
    pub judged_cost: f32,
    pub mirror: bool,
}

/// Compact CSR buffers for one token set across `N` collected samples.
#[derive(Clone, Debug, Default)]
pub struct PackedSet {
    pub offsets: Vec<i32>,
    pub pos: Vec<u8>,
    pub x: Vec<f32>,
    pub ids: Vec<i32>,
}

/// Summary statistics for a collected batch.
#[derive(Clone, Debug, Default)]
pub struct CollectStats {
    pub rounds: usize,
    pub completed: usize,
    pub truncated: usize,
    pub seat0_wins: usize,
    pub seat1_wins: usize,
    pub draws: usize,
    pub fight_decisions: usize,
    pub screen_decisions: usize,
    pub avg_fight_ticks: f64,
    pub seconds: f64,
}

/// Compact packed batch of recorded decisions returned to Python.
#[derive(Clone, Debug)]
pub struct CollectedBatch {
    pub n: usize,
    pub sets: Vec<PackedSet>,
    pub phase: Vec<i8>,
    pub legal_screen: Vec<bool>,
    pub pi_fight: Vec<f32>,
    pub pi_screen: Vec<f32>,
    pub opp_action: Vec<i8>,
    pub hp_delta: Vec<f32>,
    pub outcome: Vec<f32>,
    pub leg_result: Vec<f32>,
    /// Sample counts in paired play, in batch order (even for empty legs).
    pub leg_lengths: Vec<usize>,
    pub shard: Vec<u32>,
    pub search_value: Vec<f32>,
    pub safe_fight_mask: Vec<u32>,
    pub draw_action: Vec<u8>,
    pub draw_scale: Vec<f32>,
    pub draw_logits: Vec<f32>,
    pub game: Vec<i8>,
    pub stats: CollectStats,
}

impl CollectedBatch {
    fn new() -> CollectedBatch {
        CollectedBatch {
            n: 0,
            sets: (0..spec::SETS.len())
                .map(|_| PackedSet { offsets: vec![0], ..PackedSet::default() })
                .collect(),
            phase: Vec::new(),
            legal_screen: Vec::new(),
            pi_fight: Vec::new(),
            pi_screen: Vec::new(),
            opp_action: Vec::new(),
            hp_delta: Vec::new(),
            outcome: Vec::new(),
            leg_result: Vec::new(),
            leg_lengths: Vec::new(),
            shard: Vec::new(),
            search_value: Vec::new(),
            safe_fight_mask: Vec::new(),
            draw_action: Vec::new(),
            draw_scale: Vec::new(),
            draw_logits: Vec::new(),
            game: Vec::new(),
            stats: CollectStats::default(),
        }
    }

    fn push_sample(&mut self, obs: &Observation, rec: &PendingSample, outcome: f32, hp_delta: f32, game: i8) {
        self.n += 1;
        for (si, set) in spec::SETS.iter().enumerate() {
            let src = &obs.sets[si];
            let dst = &mut self.sets[si];
            for i in 0..set.count {
                if src.mask[i] {
                    dst.pos.push(i as u8);
                    dst.x.extend_from_slice(&src.x[i * set.width..(i + 1) * set.width]);
                    dst.ids.extend_from_slice(&src.ids[i * set.ids..(i + 1) * set.ids]);
                }
            }
            dst.offsets.push(dst.pos.len() as i32);
        }
        self.phase.push(rec.phase);
        self.legal_screen.extend_from_slice(&rec.legal_screen);
        self.pi_fight.extend_from_slice(&rec.pi_fight);
        self.pi_screen.extend_from_slice(&rec.pi_screen);
        self.opp_action.push(rec.opp_action);
        self.hp_delta.push(hp_delta);
        self.outcome.push(outcome);
        self.leg_result.push(outcome);
        self.shard.push(0);
        self.search_value.push(rec.search_value);
        self.safe_fight_mask.push(rec.safe_fight_mask);
        self.draw_action.push(rec.draw.action);
        self.draw_scale.push(rec.draw.policy_scale);
        self.draw_logits.extend_from_slice(&rec.draw.logits);
        self.game.push(game);
    }

    fn extend_from(&mut self, other: CollectedBatch) {
        self.leg_lengths.extend(other.leg_lengths);
        if other.n == 0 {
            self.stats.rounds += other.stats.rounds;
            self.stats.completed += other.stats.completed;
            self.stats.truncated += other.stats.truncated;
            self.stats.seat0_wins += other.stats.seat0_wins;
            self.stats.seat1_wins += other.stats.seat1_wins;
            self.stats.draws += other.stats.draws;
            self.stats.avg_fight_ticks += other.stats.avg_fight_ticks;
            return;
        }
        self.n += other.n;
        for (dst, src) in self.sets.iter_mut().zip(other.sets) {
            let base = dst.pos.len() as i32;
            dst.pos.extend_from_slice(&src.pos);
            dst.x.extend_from_slice(&src.x);
            dst.ids.extend_from_slice(&src.ids);
            for &off in &src.offsets[1..] {
                dst.offsets.push(base + off);
            }
        }
        self.phase.extend_from_slice(&other.phase);
        self.legal_screen.extend_from_slice(&other.legal_screen);
        self.pi_fight.extend_from_slice(&other.pi_fight);
        self.pi_screen.extend_from_slice(&other.pi_screen);
        self.opp_action.extend_from_slice(&other.opp_action);
        self.hp_delta.extend_from_slice(&other.hp_delta);
        self.outcome.extend_from_slice(&other.outcome);
        self.leg_result.extend_from_slice(&other.leg_result);
        self.shard.extend_from_slice(&other.shard);
        self.search_value.extend_from_slice(&other.search_value);
        self.safe_fight_mask.extend_from_slice(&other.safe_fight_mask);
        self.draw_action.extend_from_slice(&other.draw_action);
        self.draw_scale.extend_from_slice(&other.draw_scale);
        self.draw_logits.extend_from_slice(&other.draw_logits);
        self.game.extend_from_slice(&other.game);
        self.stats.rounds += other.stats.rounds;
        self.stats.completed += other.stats.completed;
        self.stats.truncated += other.stats.truncated;
        self.stats.seat0_wins += other.stats.seat0_wins;
        self.stats.seat1_wins += other.stats.seat1_wins;
        self.stats.draws += other.stats.draws;
        self.stats.fight_decisions += other.stats.fight_decisions;
        self.stats.screen_decisions += other.stats.screen_decisions;
        self.stats.avg_fight_ticks += other.stats.avg_fight_ticks;
    }
}

/// Per-game duplicate-deal duel results.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GameDuelStats {
    pub game: String,
    pub deals: usize,
    pub a_both: usize,
    pub b_both: usize,
    pub split: usize,
    pub draws: usize,
    pub a_wins: usize,
    pub b_wins: usize,
    pub truncated: usize,
    pub a_hp_dealt: f64,
    pub b_hp_dealt: f64,
    pub avg_fight_ticks: f64,
}

struct LoadedGame {
    name: String,
    content: Arc<Content>,
    maker: Maker,
    names: Names,
    archive: Vec<nettai_match::Side>,
}

fn load_game_archive(cfg: &CollectorConfig, content: &Content, name: &str) -> Result<Vec<nettai_match::Side>, String> {
    let Some(ref dir) = cfg.competitive_archive else {
        return Ok(Vec::new());
    };
    let path = dir.join(format!("{name}.toml"));
    if !path.exists() {
        return Ok(Vec::new());
    }
    crate::evolve_builds::load_archive(content, name, &path)
}

/// Multi-threaded game runner holding loaded game contents & build makers.
pub struct Collector {
    cfg: CollectorConfig,
    games: Arc<Vec<LoadedGame>>,
}

impl Collector {
    pub fn new(cfg: CollectorConfig) -> Result<Collector, String> {
        quiet_engine_panics();
        let mut games = Vec::with_capacity(cfg.games.len());
        for name in &cfg.games {
            let content = load_game(cfg.content.as_deref(), name)?;
            let maker = Maker::new(&content)?;
            let names = Names::of(&content);
            let archive = load_game_archive(&cfg, &content, name)?;
            games.push(LoadedGame { name: name.clone(), content, maker, names, archive });
        }
        Ok(Collector { cfg, games: Arc::new(games) })
    }

    pub fn with_contents(cfg: CollectorConfig, contents: Vec<(String, Arc<Content>)>) -> Result<Collector, String> {
        quiet_engine_panics();
        let mut games = Vec::with_capacity(contents.len());
        for (name, content) in contents {
            let maker = Maker::new(&content)?;
            let names = Names::of(&content);
            let archive = load_game_archive(&cfg, &content, &name)?;
            games.push(LoadedGame { name, content, maker, names, archive });
        }
        Ok(Collector { cfg, games: Arc::new(games) })
    }

    pub fn games(&self) -> Vec<String> {
        self.games.iter().map(|g| g.name.clone()).collect()
    }

    /// Return `(game_name, Vec<([id0, id1], [f32; PROBE_WIDTH])>)` for every chip across loaded games.
    pub fn chip_profiles_by_ids(&self) -> Vec<(String, Vec<([i32; 2], [f32; nettai_ai::probe::PROBE_WIDTH])>)> {
        self.games
            .iter()
            .map(|g| {
                let pairs = g
                    .names
                    .chip_ids()
                    .iter()
                    .copied()
                    .zip(g.names.all_chip_profiles().iter().copied())
                    .collect();
                (g.name.clone(), pairs)
            })
            .collect()
    }

    /// Collect `opts.rounds` completed rounds in parallel across worker threads.
    pub fn collect(&self, opts: CollectOpts) -> Result<CollectedBatch, String> {
        let t0 = Instant::now();
        let threads = self.cfg.threads.max(1).min(opts.rounds.max(1));
        let next = Arc::new(AtomicUsize::new(0));
        let out_batches: Arc<Mutex<Vec<Result<CollectedBatch, String>>>> = Arc::new(Mutex::new(Vec::with_capacity(threads)));

        std::thread::scope(|scope| {
            for _ in 0..threads {
                let games = self.games.clone();
                let cfg = self.cfg.clone();
                let opts = opts.clone();
                let next = next.clone();
                let out_batches = out_batches.clone();
                scope.spawn(move || {
                    let res = collect_worker(&games, &cfg, &opts, &next);
                    out_batches.lock().unwrap().push(res);
                });
            }
        });

        let mut merged = CollectedBatch::new();
        for res in std::mem::take(&mut *out_batches.lock().unwrap()) {
            merged.extend_from(res?);
        }
        if merged.stats.completed > 0 {
            merged.stats.avg_fight_ticks /= merged.stats.completed as f64;
        }
        merged.stats.seconds = t0.elapsed().as_secs_f64();
        Ok(merged)
    }

    /// Collect contrastive complete-hand ranking groups (`fight_start` states) for training the
    /// custom-screen hand evaluator (`hp1`/`hp2`) with ListNet / softmax cross-entropy loss.
    ///
    /// Each group (`opp_action == group_id`) contains 1 positive completed hand (`outcome == 1.0`,
    /// built by Heuristic Hard) and 1..K distinct negative completed hands (`outcome == -1.0`,
    /// built by rolling out `agent`'s other candidate first clicks via `complete_custom_screen_to_fight`).
    pub fn collect_screen_rankings(&self, rounds: usize, agent: SeatAgent, seed: u64, max_candidates: usize) -> Result<CollectedBatch, String> {
        let SeatAgent::Neural { net, knobs, .. } = agent else {
            return Err("collect_screen_rankings requires a neural agent".into());
        };
        let t0 = Instant::now();
        let threads = self.cfg.threads.max(1).min(rounds.max(1));
        let next = Arc::new(AtomicUsize::new(0));
        let next_gid = Arc::new(AtomicUsize::new(1));
        let out_batches: Arc<Mutex<Vec<Result<CollectedBatch, String>>>> = Arc::new(Mutex::new(Vec::with_capacity(threads)));

        std::thread::scope(|scope| {
            for _ in 0..threads {
                let games = self.games.clone();
                let cfg = self.cfg.clone();
                let net = net.clone();
                let knobs = knobs.clone();
                let next = next.clone();
                let next_gid = next_gid.clone();
                let out_batches = out_batches.clone();
                scope.spawn(move || {
                    let res = collect_screen_rankings_worker(&games, &cfg, &net, &knobs, rounds, seed, max_candidates, &next, &next_gid);
                    out_batches.lock().unwrap().push(res);
                });
            }
        });

        let mut merged = CollectedBatch::new();
        for res in std::mem::take(&mut *out_batches.lock().unwrap()) {
            merged.extend_from(res?);
        }
        merged.stats.seconds = t0.elapsed().as_secs_f64();
        Ok(merged)
    }

    /// Collect pure self-play counterfactual Custom Screen rollouts (ZERO Heuristic Hard!).
    ///
    /// On each fresh Custom Screen (`selected == 0`) visited by `opts.agent`, branches `K`
    /// distinct candidate opening clicks from the exact same battle state, completes each hand
    /// against `opts.opponent` with a shared RNG seed, and simulates `opts.rollout_ticks`
    /// undimmed fight ticks (~1-2 turns) using fast neural search.
    ///
    /// Returns a compact CSR [`CollectedBatch`] containing:
    /// - `phase == 1`: `fight_start` observations grouped by `search_value == group_id`, with
    ///   `opp_action = cand_action`, `hp_delta = cf_return`, `outcome = cf_return - mean_cf`.
    /// - `phase == 2`: root Custom Screen observations with `search_value == group_id`,
    ///   `pi_screen` = counterfactual softmax over tested candidates, `hp_delta = best_cf - mean_cf`,
    ///   `outcome = best_cf - worst_cf`, `opp_action = best_cand_action`.
    pub fn collect_custom_screen_cf(&self, opts: CustomScreenCfOpts) -> Result<CollectedBatch, String> {
        let SeatAgent::Neural { ref net, ref knobs, .. } = opts.agent else {
            return Err("collect_custom_screen_cf requires a neural agent".into());
        };
        let net = net.clone();
        let knobs = knobs.clone();
        let t0 = Instant::now();
        let threads = self.cfg.threads.max(1).min(opts.rounds.max(1));
        let next = Arc::new(AtomicUsize::new(0));
        let next_gid = Arc::new(AtomicUsize::new(1));
        let out_batches: Arc<Mutex<Vec<Result<CollectedBatch, String>>>> = Arc::new(Mutex::new(Vec::with_capacity(threads)));

        std::thread::scope(|scope| {
            for _ in 0..threads {
                let games = self.games.clone();
                let cfg = self.cfg.clone();
                let net = net.clone();
                let knobs = knobs.clone();
                let opts = opts.clone();
                let next = next.clone();
                let next_gid = next_gid.clone();
                let out_batches = out_batches.clone();
                scope.spawn(move || {
                    let res = collect_custom_screen_cf_worker(&games, &cfg, &net, &knobs, &opts, &next, &next_gid);
                    out_batches.lock().unwrap().push(res);
                });
            }
        });

        let mut merged = CollectedBatch::new();
        for res in std::mem::take(&mut *out_batches.lock().unwrap()) {
            merged.extend_from(res?);
        }
        merged.stats.seconds = t0.elapsed().as_secs_f64();
        Ok(merged)
    }

    /// Collect causal pairwise Common-Random-Numbers (CRN) fight leaf counterfactuals (ZERO Heuristic Hard!).
    ///
    /// Samples mid-fight idle states from pure self-play, rolls out 2-3 contrasting root actions
    /// (`stand`, `fire_a`, `special/release_b/move`) for `opts.leaf_horizon` undimmed ticks (matching
    /// `search.rs` Pass 1), records each fair leaf observation, then continues BOTH seats for
    /// `opts.rollout_ticks` fight ticks with a shared RNG seed (`branch_seed`) to measure exact
    /// post-leaf strategic return `(hp_lead_end - hp_lead_leaf) + 0.25 * ko_outcome`.
    ///
    /// Returns a CSR [`CollectedBatch`] with `phase == 1`, integer group ID in `safe_fight_mask`,
    /// `opp_action = branch_tag` (`0=stand, 1=fire_a, 2=move/special`), `hp_delta = future_ret`,
    /// `outcome = hp_lead_leaf`, and `search_value = future_ret - stand_ret`.
    pub fn collect_fight_cf(&self, opts: FightCfOpts) -> Result<CollectedBatch, String> {
        let SeatAgent::Neural { ref net, ref knobs, .. } = opts.agent else {
            return Err("collect_fight_cf requires a neural agent".into());
        };
        let net = net.clone();
        let knobs = knobs.clone();
        let t0 = Instant::now();
        let threads = self.cfg.threads.max(1).min(opts.rounds.max(1));
        let next = Arc::new(AtomicUsize::new(0));
        let next_gid = Arc::new(AtomicUsize::new(1));
        let out_batches: Arc<Mutex<Vec<Result<CollectedBatch, String>>>> = Arc::new(Mutex::new(Vec::with_capacity(threads)));

        std::thread::scope(|scope| {
            for _ in 0..threads {
                let games = self.games.clone();
                let cfg = self.cfg.clone();
                let net = net.clone();
                let knobs = knobs.clone();
                let opts = opts.clone();
                let next = next.clone();
                let next_gid = next_gid.clone();
                let out_batches = out_batches.clone();
                scope.spawn(move || {
                    let res = collect_fight_cf_worker(&games, &cfg, &net, &knobs, &opts, &next, &next_gid);
                    out_batches.lock().unwrap().push(res);
                });
            }
        });

        let mut merged = CollectedBatch::new();
        for res in std::mem::take(&mut *out_batches.lock().unwrap()) {
            merged.extend_from(res?);
        }
        merged.stats.seconds = t0.elapsed().as_secs_f64();
        Ok(merged)
    }

    /// Collect live-opponent 8-tick delayed causal action counterfactuals (ZERO Heuristic Hard!).
    ///
    /// Plays pure-neural self-play with genuine delayed `FightHistory`, samples idle fight frames,
    /// encodes Seat 0's exact fair `delay`-tick delayed replay (`root_obs`), then branches from the
    /// TRUE LIVE battle state across Seat 0's legal root actions `{stand, moves, A, rel_B, B+Back}`
    /// while Seat 1 plays LIVE (not frozen!) using Common Random Numbers (`branch_seed`) for
    /// `opts.rollout_ticks` fight ticks. Stores all tested actions' centered returns in `draw_logits`
    /// and the tested action bitmask in `safe_fight_mask`.
    pub fn collect_live_fight_cf(&self, opts: FightCfOpts) -> Result<CollectedBatch, String> {
        let SeatAgent::Neural { ref net, ref knobs, .. } = opts.agent else {
            return Err("collect_live_fight_cf requires a neural agent".into());
        };
        let net = net.clone();
        let knobs = knobs.clone();
        let t0 = Instant::now();
        let threads = self.cfg.threads.max(1).min(opts.rounds.max(1));
        let next = Arc::new(AtomicUsize::new(0));
        let out_batches: Arc<Mutex<Vec<Result<CollectedBatch, String>>>> = Arc::new(Mutex::new(Vec::with_capacity(threads)));

        std::thread::scope(|scope| {
            for _ in 0..threads {
                let games = self.games.clone();
                let cfg = self.cfg.clone();
                let net = net.clone();
                let knobs = knobs.clone();
                let opts = opts.clone();
                let next = next.clone();
                let out_batches = out_batches.clone();
                scope.spawn(move || {
                    let res = collect_live_fight_cf_worker(&games, &cfg, &net, &knobs, &opts, &next);
                    out_batches.lock().unwrap().push(res);
                });
            }
        });

        let mut merged = CollectedBatch::new();
        for res in std::mem::take(&mut *out_batches.lock().unwrap()) {
            merged.extend_from(res?);
        }
        merged.stats.seconds = t0.elapsed().as_secs_f64();
        Ok(merged)
    }

    /// Collect variance-reduced paired duplicate-deal self-play against `opts.opponent` (ZERO Heuristic Hard!).
    ///
    /// For each deal, plays BOTH legs (`learner=seat0 vs opp=seat1` AND `opp=seat0 vs learner=seat1`)
    /// on the exact same deal/folders/seed, recording `learner`'s decisions with deal-neutral paired
    /// outcome `0.5 * (out_leg0 + out_leg1)` (`+1` won both, `-1` lost both, `0` split -> zero deal luck!).
    pub fn collect_paired_selfplay(&self, opts: PairedSelfPlayOpts) -> Result<CollectedBatch, String> {
        self.collect_paired_league(opts, &[], 0)
    }

    /// Interleave all opponents on a single queue. Each shard uses the same
    /// deal seeds as its standalone collection, including an uneven last batch.
    pub fn collect_paired_league(&self, opts: PairedSelfPlayOpts, additional: &[SeatAgent], retries: u8) -> Result<CollectedBatch, String> {
        let opponents = std::iter::once(opts.opponent.clone()).chain(additional.iter().cloned()).collect::<Vec<_>>();
        let opponents = opponents.as_slice();
        let t0 = Instant::now();
        let threads = self.cfg.threads.max(1).min(opts.deals.saturating_mul(2).max(1));
        let work = Mutex::new(PairedWork::new(opts.deals));
        let out_batches: Arc<Mutex<Vec<Result<CollectedBatch, String>>>> = Arc::new(Mutex::new(Vec::with_capacity(threads)));

        std::thread::scope(|scope| {
            for _ in 0..threads {
                let games = self.games.clone();
                let cfg = self.cfg.clone();
                let opts = opts.clone();
                let work = &work;
                let out_batches = out_batches.clone();
                scope.spawn(move || {
                    let res = collect_paired_selfplay_worker(&games, &cfg, &opts, opponents, retries, work);
                    out_batches.lock().unwrap().push(res);
                });
            }
        });

        let mut merged = CollectedBatch::new();
        for res in std::mem::take(&mut *out_batches.lock().unwrap()) {
            merged.extend_from(res?);
        }
        if merged.stats.completed > 0 {
            merged.stats.avg_fight_ticks /= merged.stats.completed as f64;
        }
        merged.stats.seconds = t0.elapsed().as_secs_f64();
        Ok(merged)
    }

    /// Run `deals_per_game` mirrored duplicate deals per game (each leg parallelized across worker threads).
    pub fn duel(&self, deals_per_game: usize, player_a: SeatAgent, player_b: SeatAgent, seed: u64, mirror: bool) -> Result<Vec<GameDuelStats>, String> {
        self.duel_seeds(deals_per_game, player_a, player_b, &[seed], mirror)
    }

    /// Share one work queue across seeds so long rounds from one seed don't idle the other workers.
    /// Each seed has exactly the same deals and independent leg RNGs as a single `duel` call.
    pub fn duel_seeds(
        &self, deals_per_seed: usize, player_a: SeatAgent, player_b: SeatAgent, seeds: &[u64], mirror: bool,
    ) -> Result<Vec<GameDuelStats>, String> {
        let mut groups = self.duel_groups(deals_per_seed, player_a, player_b, &[(seeds, false)], mirror)?;
        Ok(groups.pop().unwrap())
    }

    /// Run suites on one work queue. Each group supplies seeds and whether
    /// to exchange policies before assigning seats and drawing policy RNGs.
    /// Group and queue order never enter the deal seed.
    pub fn duel_groups(
        &self, deals_per_seed: usize, player_a: SeatAgent, player_b: SeatAgent, groups: &[(&[u64], bool)], mirror: bool,
    ) -> Result<Vec<Vec<GameDuelStats>>, String> {
        if groups.is_empty() || groups.iter().any(|(seeds, _)| seeds.is_empty()) || deals_per_seed == 0 {
            return Err("duel requires at least one seed and one deal per seed in each group".into());
        }
        let seeds: Vec<_> = groups.iter().enumerate().flat_map(|(group, &(seeds, swap))| {
            seeds.iter().map(move |&seed| (group, seed, swap))
        }).collect();
        let deals_per_game = seeds.len().checked_mul(deals_per_seed).ok_or("too many deals")?;
        let total_legs = self.games.len().checked_mul(deals_per_game).and_then(|n| n.checked_mul(2)).ok_or("too many legs")?;
        let threads = self.cfg.threads.max(1).min(total_legs.max(1));
        let next = Arc::new(AtomicUsize::new(0));
        let results: Arc<Mutex<Vec<Result<(usize, usize, DuelLegOutcome), String>>>> = Arc::new(Mutex::new(Vec::with_capacity(total_legs)));

        let seeds = &seeds;
        std::thread::scope(|scope| {
            for _ in 0..threads {
                let games = self.games.clone();
                let cfg = self.cfg.clone();
                let pa = player_a.clone();
                let pb = player_b.clone();
                let next = next.clone();
                let results = results.clone();
                scope.spawn(move || {
                    let mut obs = Observation::new();
                    let mut s0 = match &pa {
                        SeatAgent::Neural { net, .. } => Some(net.scratch()),
                        _ => None,
                    };
                    let mut s1 = match &pb {
                        SeatAgent::Neural { net, .. } => Some(net.scratch()),
                        _ => None,
                    };
                    loop {
                        let leg_job = next.fetch_add(1, Ordering::Relaxed);
                        if leg_job >= total_legs {
                            break;
                        }
                        let deal_job = leg_job / 2;
                        let leg = leg_job % 2;
                        // Interleave the games and seeds, including the two
                        // policy orders. Keep the duplicate legs together.
                        let g_idx = deal_job % games.len();
                        let deal_idx = deal_job / games.len();
                        let (_, seed, swap) = seeds[deal_idx % seeds.len()];
                        let (a, b, sa, sb) = if swap {
                            (&pb, &pa, s1.as_mut(), s0.as_mut())
                        } else {
                            (&pa, &pb, s0.as_mut(), s1.as_mut())
                        };
                        let r = run_duplicate_leg(
                            &games[g_idx],
                            &cfg,
                            a,
                            b,
                            seed.wrapping_add((g_idx as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)).wrapping_add((deal_idx / seeds.len()) as u64),
                            leg,
                            mirror,
                            &mut obs,
                            sa,
                            sb,
                        );
                        results.lock().unwrap().push(r.map(|o| (g_idx, deal_idx, o)));
                    }
                });
            }
        });

        let mut suites: Vec<Vec<_>> = groups.iter().map(|(group, _)| {
            self.games.iter().map(|g| GameDuelStats {
                game: g.name.clone(), deals: group.len() * deals_per_seed, ..GameDuelStats::default()
            }).collect()
        }).collect();
        let mut deal_scores = vec![vec![(0, 0, 0); deals_per_game]; self.games.len()];
        for item in std::mem::take(&mut *results.lock().unwrap()) {
            let (gi, di, d) = item?;
            let group = seeds[di % seeds.len()].0;
            let st = &mut suites[group][gi];
            st.a_wins += d.a_wins;
            st.b_wins += d.b_wins;
            st.draws += d.draws;
            st.truncated += d.truncated;
            st.a_hp_dealt += d.a_hp_dealt;
            st.b_hp_dealt += d.b_hp_dealt;
            st.avg_fight_ticks += d.fight_ticks as f64;
            let ds = &mut deal_scores[gi][di];
            ds.0 += d.a_wins;
            ds.1 += d.b_wins;
            ds.2 += d.truncated;
        }
        for (gi, scores) in deal_scores.iter().enumerate() {
            for (di, &(aw, bw, tr)) in scores.iter().enumerate() {
                if tr != 0 {
                    continue;
                }
                let st = &mut suites[seeds[di % seeds.len()].0][gi];
                match (aw, bw) {
                    (2, 0) => st.a_both += 1,
                    (0, 2) => st.b_both += 1,
                    (1, 1) => st.split += 1,
                    _ => {}
                }
            }
        }
        for st in suites.iter_mut().flatten() {
            let completed = st.a_wins + st.b_wins + st.draws;
            if completed > 0 {
                st.avg_fight_ticks /= completed as f64;
            }
        }
        Ok(suites)
    }
}

struct DuelLegOutcome {
    a_wins: usize,
    b_wins: usize,
    draws: usize,
    truncated: usize,
    a_hp_dealt: f64,
    b_hp_dealt: f64,
    fight_ticks: u64,
}

#[allow(clippy::too_many_arguments)]
fn run_duplicate_leg(
    game: &LoadedGame,
    cfg: &CollectorConfig,
    pa: &SeatAgent,
    pb: &SeatAgent,
    deal_seed: u64,
    leg: usize,
    mirror: bool,
    obs: &mut Observation,
    sa: Option<&mut Scratch>,
    sb: Option<&mut Scratch>,
) -> Result<DuelLegOutcome, String> {
    let mut picks = Picks::new(deal_seed as u32);
    let [b0, b1] = draw_build_pair(game, cfg, &mut picks, mirror)?;
    let match_seed = picks.next() as u32;
    let a_seat = leg & 1;
    let m = if a_seat == 0 {
        game.maker.round_with([b0.side, b1.side], None, match_seed)?
    } else {
        game.maker.round_with([b1.side, b0.side], None, match_seed)?
    };
    let mut battle = Set::of(&game.content, &m, match_seed).start();
    let seats = if a_seat == 0 { [pa.clone(), pb.clone()] } else { [pb.clone(), pa.clone()] };
    let scratches = if a_seat == 0 { [sa, sb] } else { [sb, sa] };
    let r_seed = deal_seed.wrapping_add((leg as u64 + 1) * 0x517C_C1B7);
    let res = play_round(
        &mut battle,
        game,
        cfg,
        seats,
        [false, false],
        r_seed,
        (8, 12),
        4,
        0.0,
        0.75,
        obs,
        scratches,
        None,
        0,
        None,
    );
    let mut out = DuelLegOutcome {
        a_wins: 0,
        b_wins: 0,
        draws: 0,
        truncated: 0,
        a_hp_dealt: 0.0,
        b_hp_dealt: 0.0,
        fight_ticks: 0,
    };
    // An artificial fight-tick cap is an unfinished duel. Keep the training
    // penalty separate from the engine's actual draws and timed judgments.
    if res.truncated || res.by_limit {
        out.truncated = 1;
    } else {
        out.fight_ticks = res.fight_ticks as u64;
        let a_res = res.result[a_seat];
        if a_res > 0 {
            out.a_wins = 1;
        } else if a_res < 0 {
            out.b_wins = 1;
        } else {
            out.draws = 1;
        }
        out.a_hp_dealt = res.hp_lost[a_seat ^ 1] as f64;
        out.b_hp_dealt = res.hp_lost[a_seat] as f64;
    }
    Ok(out)
}

fn collect_worker(
    games: &[LoadedGame],
    cfg: &CollectorConfig,
    opts: &CollectOpts,
    next: &AtomicUsize,
) -> Result<CollectedBatch, String> {
    let mut batch = CollectedBatch::new();
    let mut obs = Observation::new();
    let mut s0 = match &opts.seat0 {
        SeatAgent::Neural { net, .. } => Some(net.scratch()),
        _ => None,
    };
    let mut s1 = match &opts.seat1 {
        SeatAgent::Neural { net, .. } => Some(net.scratch()),
        _ => None,
    };

    loop {
        let idx = next.fetch_add(1, Ordering::Relaxed);
        if idx >= opts.rounds {
            break;
        }
        let r_seed = opts.seed.wrapping_add((idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut rng = SplitMix64::new(r_seed);
        let g_idx = (rng.next_u64() as usize) % games.len();
        let game = &games[g_idx];

        let mut picks = Picks::new(rng.next_u64() as u32);
        let [b0, b1] = draw_build_pair(game, cfg, &mut picks, false)?;
        let m_seed = picks.next() as u32;
        let m = game.maker.round_with([b0.side, b1.side], None, m_seed)?;
        let mut battle = Set::of(&game.content, &m, m_seed).start();

        // Practice option randomization (full gauge / folder order).
        let full_gauge = ((rng.next_u64() >> 11) as f64 / ((1u64 << 53) as f64)) < cfg.practice;
        if full_gauge {
            battle.gauge.value = CustomGauge::FULL;
        }

        let res = play_round(
            &mut battle,
            game,
            cfg,
            [opts.seat0.clone(), opts.seat1.clone()],
            opts.record_seats,
            rng.next_u64(),
            opts.delay,
            opts.k,
            opts.fight_sample_rate,
            opts.judged_cost,
            &mut obs,
            [s0.as_mut(), s1.as_mut()],
            Some(&mut batch),
            g_idx as i8,
            opts.teacher,
        );
        batch.stats.rounds += 1;
        if res.truncated {
            batch.stats.truncated += 1;
        } else {
            batch.stats.completed += 1;
            batch.stats.avg_fight_ticks += res.fight_ticks as f64;
            if res.result[0] > 0 {
                batch.stats.seat0_wins += 1;
            } else if res.result[1] > 0 {
                batch.stats.seat1_wins += 1;
            } else {
                batch.stats.draws += 1;
            }
        }
    }
    Ok(batch)
}

#[allow(clippy::too_many_arguments)]
fn collect_screen_rankings_worker(
    games: &[LoadedGame],
    cfg: &CollectorConfig,
    net: &Arc<Network>,
    knobs: &SearchConfig,
    rounds: usize,
    seed: u64,
    max_candidates: usize,
    next: &AtomicUsize,
    next_gid: &AtomicUsize,
) -> Result<CollectedBatch, String> {
    let mut batch = CollectedBatch::new();
    let mut obs = Observation::new();
    let mut scratch = net.scratch();

    let hand_sig = |b: &Battle, side: usize| {
        let h = &b.hands[side];
        (h.ids, h.damage, h.attack_bonus, b.stats[side].form)
    };

    loop {
        let idx = next.fetch_add(1, Ordering::Relaxed);
        if idx >= rounds {
            break;
        }
        let r_seed = seed.wrapping_add((idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut rng = SplitMix64::new(r_seed);
        let g_idx = (rng.next_u64() as usize) % games.len();
        let game = &games[g_idx];

        let mut picks = Picks::new(rng.next_u64() as u32);
        let [b0, b1] = draw_build_pair(game, cfg, &mut picks, false)?;
        let m_seed = picks.next() as u32;
        let m = game.maker.round_with([b0.side, b1.side], None, m_seed)?;
        let mut b = Set::of(&game.content, &m, m_seed).start();

        let mut fighters = [
            heuristic::Fighter::inline(heuristic::Level::Hard, rng.next_u64()).with_open_custom(false),
            heuristic::Fighter::inline(heuristic::Level::Hard, rng.next_u64()).with_open_custom(false),
        ];
        let mut attack_log = AttackHistory::default();
        let mut memories = [MatchMemory::default(), MatchMemory::default()];
        let mut opener_at: Option<u32> = None;
        let mut opener_side: usize = 0;
        let mut captured_this_screen = [false; 2];
        let mut fight_ticks = 0u32;
        let mut screen_ticks = 0u32;
        let mut total_ticks = 0u32;
        let max_total = cfg.max_fight_ticks * 4 + MAX_SCREEN_TICKS * 4;

        loop {
            if b.round_end().is_some()
                || (b.round.mode == mode::FIGHTING && matches!(b.fight.state, fight::WIN | fight::LOSE | fight::DRAW))
                || fight_ticks > cfg.max_fight_ticks
                || screen_ticks > MAX_SCREEN_TICKS
                || total_ticks > max_total
            {
                break;
            }
            let in_custom = b.round.mode == mode::CUSTOM;
            let fighting = sim::fight_runs(&b);
            if in_custom {
                screen_ticks += 1;
                opener_at = None;
            } else {
                screen_ticks = 0;
                captured_this_screen = [false; 2];
                if fighting && !b.is_dimmed() {
                    fight_ticks += 1;
                }
            }

            // On fresh custom screen (`selected == 0`, once per screen visit per side), build
            // one contrastive group: 1 positive (Heuristic Hard completed hand) + 1..K distinct
            // negatives (the neural policy's other candidate first clicks completed via `complete_custom_screen_to_fight`).
            if in_custom {
                for side in 0..2usize {
                    let s_u8 = side as u8;
                    if captured_this_screen[side] {
                        continue;
                    }
                    let Some(scr) = b.custom.sides[side].screen.filter(|s| s.phase == Phase::Choosing && s.selected == 0) else {
                        continue;
                    };
                    captured_this_screen[side] = true;

                    // 1. Positive completed hand (Heuristic Hard's own screen choices -> mode::FIGHTING).
                    let mut teacher_b = sim::sanitize_battle(&b, s_u8, rng.next_u64());
                    let mut tf = heuristic::Fighter::inline(heuristic::Level::Hard, rng.next_u64()).with_open_custom(false);
                    let mut teacher_first: Option<usize> = None;
                    for _ in 0..24 {
                        if teacher_b.round.mode != mode::CUSTOM {
                            break;
                        }
                        if let Some(tscr) = teacher_b.custom.sides[side].screen.filter(|s| s.phase == Phase::Choosing) {
                            if let Some(ch) = tf.screen_tick(&teacher_b, s_u8) {
                                if teacher_first.is_none() {
                                    teacher_first = custom_screen_choice_to_action(ch, &tscr);
                                }
                                teacher_b = search::preview_custom_screen_choice(&teacher_b, s_u8, ch, rng.next_u64());
                                continue;
                            }
                        }
                        if !sim::step_ticks(&mut teacher_b, [PlayerTick::default(); 2]) {
                            break;
                        }
                    }
                    if teacher_b.round.mode == mode::CUSTOM {
                        teacher_b = search::preview_custom_screen_choice(&teacher_b, s_u8, CustomScreenChoice::Ok, rng.next_u64());
                    }
                    if teacher_b.round.mode == mode::CUSTOM {
                        continue;
                    }
                    let pos_sig = hand_sig(&teacher_b, side);

                    // 2. Candidate negatives from the neural policy's legal openings completed via `complete_custom_screen_to_fight`.
                    let legal = legal_custom_screen_actions(&b, s_u8, 0, 0, false);
                    let root_extra = ObservationExtras {
                        delay: knobs.delay,
                        log: attack_log,
                        button_effects: probe_custom_screen_buttons(&b, s_u8),
                        memory: memories[side],
                        ..ObservationExtras::default()
                    };
                    observe::encode(&b, s_u8, &game.names, &root_extra, &mut obs);
                    let out = net.forward(&obs, Heads::CustomScreen, &mut scratch);
                    let mut logits = out.screen.unwrap();
                    for i in 0..spec::SCREEN_ACTIONS {
                        if !legal[i] {
                            logits[i] = f32::NEG_INFINITY;
                        }
                    }
                    let mut order: Vec<usize> = (0..spec::SCREEN_ACTIONS).filter(|&i| logits[i].is_finite()).collect();
                    order.sort_by(|&a, &b_i| logits[b_i].total_cmp(&logits[a]).then(a.cmp(&b_i)));
                    let mut cands: Vec<usize> = order.iter().copied().take(max_candidates).collect();
                    if let Some(&best_btn) = order.iter().find(|&&i| i < SLOTS && matches!(scr.slots[i].kind, SlotKind::Button { .. }))
                        && !cands.contains(&best_btn)
                    {
                        cands.push(best_btn);
                    }
                    if let Some(&best_form) = order.iter().find(|&&i| i >= SLOTS)
                        && !cands.contains(&best_form)
                    {
                        cands.push(best_form);
                    }

                    let mut seen_sigs = vec![pos_sig];
                    let mut neg_battles: Vec<Battle> = Vec::new();
                    for &a in &cands {
                        if Some(a) == teacher_first || neg_battles.len() >= 6 {
                            continue;
                        }
                        let ch = search::action_to_custom_screen_choice(a, &scr);
                        let after_first = search::preview_custom_screen_choice(&b, s_u8, ch, rng.next_u64());
                        let end_b = search::complete_custom_screen_to_fight(after_first, s_u8, &root_extra, knobs, &mut rng, &game.names, net, &mut obs, &mut scratch);
                        if end_b.round.mode == mode::CUSTOM {
                            continue;
                        }
                        let sig = hand_sig(&end_b, side);
                        if !seen_sigs.contains(&sig) {
                            seen_sigs.push(sig);
                            neg_battles.push(end_b);
                        }
                    }

                    if !neg_battles.is_empty() {
                        let gid = next_gid.fetch_add(1, Ordering::Relaxed) as f32;
                        let end_extra = ObservationExtras { delay: knobs.delay, log: attack_log, memory: memories[side], ..ObservationExtras::default() };
                        let dummy = PendingSample {
                            obs: Observation::new(),
                            phase: 1,
                            legal_screen: [false; spec::SCREEN_ACTIONS],
                            pi_fight: [0.0; spec::FIGHT_ACTIONS],
                            pi_screen: [0.0; spec::SCREEN_ACTIONS],
                            opp_action: -1,
                            search_value: gid,
                            safe_fight_mask: 0,
                            draw: search::FightDraw::default(),
                            fight_tick_idx: None,
                            own_hp_frac: 0.0,
                            opp_hp_frac: 0.0,
                        };
                        observe::encode(&teacher_b, s_u8, &game.names, &end_extra, &mut obs);
                        batch.push_sample(&obs, &dummy, 1.0, 0.0, g_idx as i8);
                        for nb in &neg_battles {
                            observe::encode(nb, s_u8, &game.names, &end_extra, &mut obs);
                            batch.push_sample(&obs, &dummy, -1.0, 0.0, g_idx as i8);
                        }
                        batch.stats.screen_decisions += 1;
                    }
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
                }
            } else {
                opener_at = None;
            }

            let mut ticks = [PlayerTick::default(); 2];
            for side in 0..2usize {
                if in_custom {
                    let ch = fighters[side].screen_tick(&b, side as u8);
                    ticks[side] = PlayerTick::default().with_choice(ch);
                } else {
                    let mut k = fighters[side].fight_tick(&b, side as u8);
                    if opener_l[side] {
                        k.insert(Keys::L);
                    }
                    ticks[side] = PlayerTick::buttons(k);
                }
            }
            if !sim::step_ticks(&mut b, ticks) {
                break;
            }
            if b.round.mode != mode::CUSTOM {
                attack_log.push(&b);
                memories[0].push(&b, 0);
                memories[1].push(&b, 1);
            } else {
                memories[0].clear_turn_temporal();
                memories[1].clear_turn_temporal();
            }
            total_ticks += 1;
        }
        batch.stats.rounds += 1;
        batch.stats.completed += 1;
    }
    Ok(batch)
}

fn fast_rollout_agent(spec: &SeatAgent) -> SeatAgent {
    match spec {
        SeatAgent::Neural { net, knobs, search_temp, .. } => {
            let mut fk = knobs.clone();
            fk.k = fk.k.max(6);
            fk.candidates = fk.candidates.min(4);
            fk.horizon = fk.horizon.min(32);
            fk.cap = fk.cap.min(240);
            fk.custom_screen_lookahead = if net.has_leaf_eval() { knobs.custom_screen_lookahead } else { 0 };
            fk.custom_screen_sim_k = 0;
            fk.greedy = true;
            fk.epsilon = 0.0;
            SeatAgent::Neural {
                net: net.clone(),
                knobs: fk,
                search_temp: *search_temp,
                screen_override: None,
                fight_override: None,
            }
        }
        other => other.clone(),
    }
}

/// Complete a custom screen on `b` where seat 0 follows `prefix_actions` (opening click, PA sequence,
/// or chip + FormOffer sacrifice) and then finishes via `net` (`maximal = true` extends legal chip
/// chains before pressing `OK`), while seat 1 finishes via `opp_spec` (synchronized by `branch_seed`).
#[allow(clippy::too_many_arguments)]
fn complete_cf_screen_pair(
    b: &mut Battle,
    prefix_actions: &[usize],
    maximal: bool,
    game: &LoadedGame,
    net: &Arc<Network>,
    knobs: &SearchConfig,
    opp_spec: &SeatAgent,
    mem0: MatchMemory,
    mem1: MatchMemory,
    attack_log: AttackHistory,
    branch_seed: u64,
    obs: &mut Observation,
    scratch0: &mut Scratch,
    mut scratch1: Option<&mut Scratch>,
    out_steps: &mut Vec<(Observation, [bool; spec::SCREEN_ACTIONS], usize)>,
) -> bool {
    let mut opp_seat = RuntimeSeat::from_spec(opp_spec.clone(), branch_seed ^ 0x1111, None);
    let mut rng0 = SplitMix64::new(branch_seed ^ 0x3333);
    let mut prefix_idx = 0usize;
    let mut dec0: u16 = 0;
    let mut ref_s0: u16 = 0;
    let mut ref_f0: u8 = 0;
    let mut btn_eff0 = [ButtonEffect::None; SLOTS];
    let mut probed0 = false;
    let mut last_sent0: Option<(CustomScreenChoice, u8, Option<nettai_content_api::FormHandle>, bool, u16)> = None;
    let max_dec = SearchConfig::screen_decisions_of(net);

    for _ in 0..320u32 {
        if b.round.mode != mode::CUSTOM {
            return b.round_end().is_none();
        }
        let mut ticks = [PlayerTick::default(); 2];

        // Seat 0: scripted `prefix_actions`, then greedy (or maximal chip-chain) `net` screen policy.
        if let Some(scr) = b.custom.sides[0].screen.filter(|s| s.phase == Phase::Choosing) {
            let cur_att = scr
                .slots
                .iter()
                .enumerate()
                .fold(0u16, |m, (i, sl)| if sl.attached.is_some() { m | (1 << i) } else { m });
            if let Some((prev, sel0, form0, trade0, att0)) = last_sent0.take()
                && scr.selected == sel0
                && scr.form == form0
                && scr.trade.is_some() == trade0
                && cur_att == att0
            {
                match prev {
                    CustomScreenChoice::Pick(sl) | CustomScreenChoice::Press(sl) if (sl as usize) < SLOTS => ref_s0 |= 1 << sl,
                    CustomScreenChoice::ChooseForm(k) if (k as usize) < FORM_LIST_ENTRIES => ref_f0 |= 1 << k,
                    _ => {}
                }
            } else {
                probed0 = false;
            }
            if !probed0 {
                btn_eff0 = probe_custom_screen_buttons(b, 0);
                probed0 = true;
            }
            let only_ok = dec0 >= max_dec;
            let legal = legal_custom_screen_actions(b, 0, ref_s0, ref_f0, only_ok);
            let extra = ObservationExtras {
                delay: knobs.delay,
                log: attack_log,
                refused_slots: ref_s0,
                refused_forms: ref_f0,
                screen_decisions: dec0,
                only_ok,
                button_effects: btn_eff0,
                memory: mem0,
                ..ObservationExtras::default()
            };
            let chosen_action: Option<usize> = if prefix_idx < prefix_actions.len() {
                let a = prefix_actions[prefix_idx];
                prefix_idx += 1;
                if dec0 >= 1 && a < spec::SCREEN_ACTIONS && legal[a] {
                    let mut step_obs = Observation::new();
                    observe::encode(b, 0, &game.names, &extra, &mut step_obs);
                    out_steps.push((step_obs, legal, a));
                }
                Some(a)
            } else {
                observe::encode(b, 0, &game.names, &extra, obs);
                let out = net.forward(obs, Heads::CustomScreen, scratch0);
                let mut logits = out.screen.unwrap();
                for i in 0..spec::SCREEN_ACTIONS {
                    if !legal[i] {
                        logits[i] = f32::NEG_INFINITY;
                    }
                }
                if maximal && !only_ok {
                    // When completing maximally, mask OK while another legal chip slot can still be added.
                    let has_legal_chip = (0..SLOTS).any(|i| legal[i] && matches!(scr.slots[i].kind, SlotKind::Chip { .. } | SlotKind::Offered(_)));
                    if has_legal_chip {
                        for i in 0..spec::SCREEN_ACTIONS {
                            if i >= SLOTS || !matches!(scr.slots[i].kind, SlotKind::Chip { .. } | SlotKind::Offered(_)) {
                                logits[i] = f32::NEG_INFINITY;
                            }
                        }
                    }
                }
                let pick = (0..spec::SCREEN_ACTIONS)
                    .filter(|&i| logits[i].is_finite())
                    .max_by(|&a, &bi| logits[a].total_cmp(&logits[bi]).then(bi.cmp(&a)));
                if let Some(a) = pick
                    && dec0 >= 1
                    && legal.iter().filter(|&&v| v).count() >= 2
                {
                    out_steps.push((obs.clone(), legal, a));
                }
                pick
            };
            if let Some(a) = chosen_action {
                let ch = search::action_to_custom_screen_choice(a, &scr);
                dec0 = dec0.saturating_add(1);
                last_sent0 = Some((ch, scr.selected, scr.form, scr.trade.is_some(), cur_att));
                ticks[0] = PlayerTick::default().with_choice(Some(ch));
            }
        }

        // Seat 1: opponent screen decision (synchronized across all K branches).
        match &mut opp_seat {
            RuntimeSeat::Heuristic(f) => {
                if b.custom.sides[1].screen.is_some_and(|s| s.phase == Phase::Choosing) {
                    ticks[1] = PlayerTick::default().with_choice(f.screen_tick(b, 1));
                }
            }
            RuntimeSeat::Bot(_) => {
                if let Some(scr) = b.custom.sides[1].screen.filter(|s| s.phase == Phase::Choosing) {
                    let ch = if scr.selected == 0 {
                        scr.slots
                            .iter()
                            .enumerate()
                            .find(|(_, sl)| matches!(sl.kind, SlotKind::Chip { .. }) && sl.state == SlotState::Selectable)
                            .map(|(i, _)| CustomScreenChoice::Pick(i as u8))
                            .unwrap_or(CustomScreenChoice::Ok)
                    } else {
                        CustomScreenChoice::Ok
                    };
                    ticks[1] = PlayerTick::default().with_choice(Some(ch));
                }
            }
            RuntimeSeat::Neural {
                net: onet,
                knobs: oknobs,
                screen_decisions,
                refused_slots,
                refused_forms,
                button_effects,
                buttons_probed,
                last_screen_sent,
                rng: srng,
                ..
            } => {
                if let Some(scr) = b.custom.sides[1].screen.filter(|s| s.phase == Phase::Choosing) {
                    let cur_att = scr
                        .slots
                        .iter()
                        .enumerate()
                        .fold(0u16, |m, (i, sl)| if sl.attached.is_some() { m | (1 << i) } else { m });
                    if let Some((prev, sel0, form0, trade0, att0)) = last_screen_sent.take()
                        && scr.selected == sel0
                        && scr.form == form0
                        && scr.trade.is_some() == trade0
                        && cur_att == att0
                    {
                        match prev {
                            CustomScreenChoice::Pick(sl) | CustomScreenChoice::Press(sl) if (sl as usize) < SLOTS => *refused_slots |= 1 << sl,
                            CustomScreenChoice::ChooseForm(k) if (k as usize) < FORM_LIST_ENTRIES => *refused_forms |= 1 << k,
                            _ => {}
                        }
                    } else {
                        *buttons_probed = false;
                    }
                    if !*buttons_probed {
                        *button_effects = probe_custom_screen_buttons(b, 1);
                        *buttons_probed = true;
                    }
                    let only_ok = *screen_decisions >= SearchConfig::screen_decisions_of(onet);
                    let extra = ObservationExtras {
                        delay: oknobs.delay,
                        log: attack_log,
                        refused_slots: *refused_slots,
                        refused_forms: *refused_forms,
                        screen_decisions: *screen_decisions,
                        only_ok,
                        button_effects: *button_effects,
                        memory: mem1,
                        ..ObservationExtras::default()
                    };
                    let sc1 = scratch1.as_deref_mut().expect("opp network scratch");
                    if let Some(dec) = search::decide_custom_screen(b, 1, &extra, oknobs, 0.01, srng.next_u64(), &game.names, onet, obs, sc1) {
                        *screen_decisions = screen_decisions.saturating_add(1);
                        *last_screen_sent = Some((dec.choice, scr.selected, scr.form, scr.trade.is_some(), cur_att));
                        ticks[1] = PlayerTick::default().with_choice(Some(dec.choice));
                    }
                }
            }
        }
        let _ = rng0.next_u64();
        if !sim::step_ticks(b, ticks) {
            return false;
        }
    }
    b.round.mode != mode::CUSTOM && b.round_end().is_none()
}

/// The exchange installs hands immediately, but forms only after the turn-start
/// sequence. Preview our new form with the opponent's pre-screen stats and no
/// secret selection. Only the return target uses the actual joint battle.
fn screen_training_preview(before: &Battle, exchanged: &Battle, seed: u64) -> Option<Battle> {
    let mut preview = sim::sanitize_battle(exchanged, 0, seed);
    preview.stats[1] = before.stats[1];
    preview.transform_requests[1] = nettai_battle::transform::TransformRequest::NONE;
    for _ in 0..420 {
        if !sim::step_battle(&mut preview, [Keys::empty(); 2]) {
            return None;
        }
        if sim::fight_runs(&preview) {
            return Some(preview);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn collect_custom_screen_cf_worker(
    games: &[LoadedGame],
    cfg: &CollectorConfig,
    net: &Arc<Network>,
    knobs: &SearchConfig,
    opts: &CustomScreenCfOpts,
    next: &AtomicUsize,
    next_gid: &AtomicUsize,
) -> Result<CollectedBatch, String> {
    let mut batch = CollectedBatch::new();
    let mut obs = Observation::new();
    let mut scratch0 = net.scratch();
    let mut scratch1 = match &opts.opponent {
        SeatAgent::Neural { net: onet, .. } => Some(onet.scratch()),
        _ => None,
    };
    let fast0 = fast_rollout_agent(&opts.agent);
    let fast1 = fast_rollout_agent(&opts.opponent);
    let mut cf_cfg = cfg.clone();
    cf_cfg.max_fight_ticks = opts.rollout_ticks.max(120);

    let hand_sig = |b: &Battle, side: usize| {
        let h = &b.hands[side];
        (h.ids, h.damage, h.attack_bonus, b.stats[side].form)
    };
    let hp_frac = |b: &Battle, side: u8| {
        let max_hp = sim::navi_max_hp(b, side).max(1) as f32;
        sim::navi_hp(b, side) as f32 / max_hp
    };

    loop {
        let idx = next.fetch_add(1, Ordering::Relaxed);
        if idx >= opts.rounds {
            break;
        }
        let r_seed = opts.seed.wrapping_add((idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut rng = SplitMix64::new(r_seed);
        let g_idx = (rng.next_u64() as usize) % games.len();
        let game = &games[g_idx];

        let mut picks = Picks::new(rng.next_u64() as u32);
        let [b0, b1] = draw_build_pair(game, cfg, &mut picks, false)?;
        let m_seed = picks.next() as u32;
        let m = game.maker.round_with([b0.side, b1.side], None, m_seed)?;
        let mut b = Set::of(&game.content, &m, m_seed).start();

        let mut seats = [
            RuntimeSeat::from_spec(fast0.clone(), rng.next_u64(), None),
            RuntimeSeat::from_spec(fast1.clone(), rng.next_u64(), None),
        ];
        let mut attack_log = AttackHistory::default();
        let mut memories = [MatchMemory::default(), MatchMemory::default()];
        let mut opener_at: Option<u32> = None;
        let mut opener_side: usize = 0;
        let mut captured_this_screen = false;
        let mut fight_ticks = 0u32;
        let mut screen_ticks = 0u32;
        let mut total_ticks = 0u32;
        let max_total = cfg.max_fight_ticks * 4 + MAX_SCREEN_TICKS * 4;

        loop {
            if b.round_end().is_some()
                || (b.round.mode == mode::FIGHTING && matches!(b.fight.state, fight::WIN | fight::LOSE | fight::DRAW))
                || fight_ticks > cfg.max_fight_ticks
                || screen_ticks > MAX_SCREEN_TICKS
                || total_ticks > max_total
            {
                break;
            }
            let in_custom = b.round.mode == mode::CUSTOM;
            let fighting = sim::fight_runs(&b);
            if in_custom {
                screen_ticks += 1;
                opener_at = None;
            } else {
                screen_ticks = 0;
                captured_this_screen = false;
                if fighting && !b.is_dimmed() {
                    fight_ticks += 1;
                }
            }

            // Counterfactual Custom Screen branching on seat 0's fresh screen (`selected == 0`).
            if in_custom
                && !captured_this_screen
                && let Some(scr) = b.custom.sides[0].screen.filter(|s| s.phase == Phase::Choosing && s.selected == 0)
            {
                captured_this_screen = true;
                memories[0].clear_turn_temporal();
                memories[1].clear_turn_temporal();
                let legal = legal_custom_screen_actions(&b, 0, 0, 0, false);
                let legal_count = legal.iter().filter(|&&v| v).count();
                if legal_count >= 2 {
                    let root_extra = ObservationExtras {
                        delay: knobs.delay,
                        log: attack_log,
                        button_effects: probe_custom_screen_buttons(&b, 0),
                        memory: memories[0],
                        ..ObservationExtras::default()
                    };
                    let mut root_obs = Observation::new();
                    observe::encode(&b, 0, &game.names, &root_extra, &mut root_obs);
                    let out = net.forward(&root_obs, Heads::CustomScreen, &mut scratch0);
                    let mut logits = out.screen.unwrap();
                    for i in 0..spec::SCREEN_ACTIONS {
                        if !legal[i] {
                            logits[i] = f32::NEG_INFINITY;
                        }
                    }
                    let mut order: Vec<usize> = (0..spec::SCREEN_ACTIONS).filter(|&i| logits[i].is_finite()).collect();
                    order.sort_by(|&a, &bi| logits[bi].total_cmp(&logits[a]).then(a.cmp(&bi)));
                    let max_k = opts.max_candidates.clamp(2, 8);
                    let mut cands: Vec<usize> = order.iter().copied().take(2.min(max_k)).collect();
                    if cands.len() < max_k
                        && let Some(&best_btn) = order.iter().find(|&&i| i < SLOTS && matches!(scr.slots[i].kind, SlotKind::Button { .. }))
                        && !cands.contains(&best_btn)
                    {
                        cands.push(best_btn);
                    }
                    if cands.len() < max_k
                        && let Some(&best_form) = order.iter().find(|&&i| i >= SLOTS)
                        && !cands.contains(&best_form)
                    {
                        cands.push(best_form);
                    }
                    // Also sample 1 exploratory alternative legal form (e.g. a different EXE6 Cross)
                    // so CRN directly contrasts elemental counter-forms in the exact same matchup!
                    let rem_forms: Vec<usize> = order.iter().copied().filter(|&a| a >= SLOTS && !cands.contains(&a)).collect();
                    if cands.len() < max_k && !rem_forms.is_empty() {
                        let pick_f = rem_forms[(rng.next_u64() as usize) % rem_forms.len()];
                        cands.push(pick_f);
                    }
                    // Include 1 random exploratory legal action (discovers hands beyond BC policy).
                    let rem: Vec<usize> = order.iter().copied().filter(|a| !cands.contains(a)).collect();
                    if cands.len() < max_k && !rem.is_empty() {
                        let pick = rem[(rng.next_u64() as usize) % rem.len()];
                        cands.push(pick);
                    }
                    for &a in &order {
                        if cands.len() >= max_k {
                            break;
                        }
                        if !cands.contains(&a) {
                            cands.push(a);
                        }
                    }

                    let branch_seed = rng.next_u64();
                    let mut seen_sigs = Vec::with_capacity(cands.len() + 6);
                    let mut branches: Vec<(usize, Observation, Battle, Vec<(Observation, [bool; spec::SCREEN_ACTIONS], usize)>)> =
                        Vec::with_capacity(cands.len() + 6);
                    let fs_extra = ObservationExtras { delay: knobs.delay, log: attack_log, memory: memories[0], ..ObservationExtras::default() };
                    // Build combinatorial candidate plans: (root_action, prefix_actions, maximal)
                    let mut plans: Vec<(usize, Vec<usize>, bool)> = Vec::with_capacity(cands.len() + 8);
                    let ok_slot_opt = (0..SLOTS).find(|&i| legal[i] && matches!(scr.slots[i].kind, SlotKind::Ok));
                    for (ci, &a_k) in cands.iter().enumerate() {
                        plans.push((a_k, vec![a_k], true));
                        if ci < 2 {
                            // Also include NN's own greedy-stop hand so CRN directly compares early-OK vs maximal chain!
                            plans.push((a_k, vec![a_k], false));
                        }
                    }
                    // Include explicit conservation hands (0-chip OK hold & 1-chip stop) so 720-tick
                    // multi-turn CRN directly teaches StateEval when saving chips beats over-selecting!
                    if let Some(ok_sl) = ok_slot_opt {
                        plans.push((ok_sl, vec![ok_sl], false));
                        if let Some(&top_chip) = cands.iter().find(|&&a| {
                            a < SLOTS && matches!(scr.slots[a].kind, SlotKind::Chip { .. } | SlotKind::Offered(_))
                        }) {
                            plans.push((top_chip, vec![top_chip, ok_sl], false));
                        }
                    }
                    // Check ALL legal chip slots for unlocked FormOffer (EXE4 Double Soul / EXE5 Soul Unison).
                    let mut form_offers_added = 0usize;
                    for &a_k in &order {
                        if form_offers_added >= 2 {
                            break;
                        }
                        if a_k < SLOTS && matches!(scr.slots[a_k].kind, SlotKind::Chip { .. } | SlotKind::Offered(_)) {
                            let after_pick = search::preview_custom_screen_choice(&b, 0, CustomScreenChoice::Pick(a_k as u8), branch_seed);
                            if after_pick.round.mode == mode::CUSTOM {
                                let effs = probe_custom_screen_buttons(&after_pick, 0);
                                if let Some(btn_sl) = effs.iter().position(|e| matches!(e, ButtonEffect::Form(_))) {
                                    plans.push((a_k, vec![a_k, btn_sl], true));
                                    form_offers_added += 1;
                                }
                            }
                        }
                    }
                    // Also include distinct maximal legal code-group & same-ID chip plans (pure engine legality).
                    for plan in search::enumerate_legal_code_plans(&b, 0, &legal, &logits).into_iter().take(4) {
                        if let Some(&s0) = plan.first()
                            && s0 < SLOTS
                            && legal[s0]
                        {
                            plans.push((s0, plan, true));
                        }
                    }
                    // Also include any legal Program Advance sequence (engine `content.program_advances()`, zero heuristics!).
                    for pa_seq in observe::find_legal_pa_sequences(&b, 0).into_iter().take(2) {
                        if let Some(&s0) = pa_seq.first()
                            && s0 < SLOTS
                            && legal[s0]
                        {
                            plans.push((s0, pa_seq, true));
                        }
                    }
                    for (a_k, prefix, maximal) in plans {
                        if branches.len() >= max_k + 6 {
                            break;
                        }
                        let mut b_k = b.clone();
                        let mut step_trace: Vec<(Observation, [bool; spec::SCREEN_ACTIONS], usize)> = Vec::with_capacity(6);
                        if !complete_cf_screen_pair(
                            &mut b_k,
                            &prefix,
                            maximal,
                            game,
                            net,
                            knobs,
                            &fast1,
                            memories[0],
                            memories[1],
                            attack_log,
                            branch_seed,
                            &mut obs,
                            &mut scratch0,
                            scratch1.as_mut(),
                            &mut step_trace,
                        ) {
                            continue;
                        }
                        let Some(preview) = screen_training_preview(&b, &b_k, branch_seed) else {
                            continue;
                        };
                        let sig = hand_sig(&preview, 0);
                        if seen_sigs.contains(&sig) {
                            continue;
                        }
                        seen_sigs.push(sig);
                        let mut fs_obs = Observation::new();
                        observe::encode(&preview, 0, &game.names, &fs_extra, &mut fs_obs);
                        branches.push((a_k, fs_obs, b_k, step_trace));
                    }

                    if branches.len() >= 2 {
                        let mut rets: Vec<f32> = Vec::with_capacity(branches.len());
                        for (_, _, b_k, _) in &mut branches {
                            let own0 = hp_frac(b_k, 0);
                            let opp0 = hp_frac(b_k, 1);
                            let summary = play_round_with_memories(
                                b_k,
                                game,
                                &cf_cfg,
                                [fast0.clone(), fast1.clone()],
                                [false, false],
                                branch_seed ^ 0x2222,
                                (knobs.delay, knobs.delay),
                                knobs.k,
                                0.0,
                                0.0,
                                &mut obs,
                                [Some(&mut scratch0), scratch1.as_mut()],
                                None,
                                g_idx as i8,
                                None,
                                memories,
                            );
                            let own1 = hp_frac(b_k, 0);
                            let opp1 = hp_frac(b_k, 1);
                            let hp_swing = (own1 - own0) - (opp1 - opp0);
                            let cf_ret = if b_k.round_end().is_some() {
                                let term = summary.result[0] as f32;
                                hp_swing + 0.50 * term
                            } else if net.has_state_eval_lt() {
                                // Bootstrapped TD(n) multi-turn target: short rollout HP delta + decoupled
                                // long-term continuation value seeing remaining folder/reserve forms/bugs/opp_used.
                                let end_extra = ObservationExtras {
                                    delay: knobs.delay,
                                    memory: summary.memories[0],
                                    ..ObservationExtras::default()
                                };
                                observe::encode_fast_leaf(b_k, 0, &game.names, &end_extra, &mut obs);
                                let lt_end = net
                                    .eval_state_eval_full(&obs)
                                    .map_or(0.0, |[_, _, _, _, lt_fight]| (0.5 * lt_fight).tanh());
                                hp_swing + 0.35 * lt_end
                            } else {
                                hp_swing
                            };
                            rets.push(cf_ret);
                        }
                        let mean_ret: f32 = rets.iter().sum::<f32>() / rets.len() as f32;
                        let best_ret = rets.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                        let worst_ret = rets.iter().copied().fold(f32::INFINITY, f32::min);
                        let spread = best_ret - worst_ret;
                        if spread > 1e-4 {
                            let gid = next_gid.fetch_add(1, Ordering::Relaxed) as f32;
                            let best_idx = rets
                                .iter()
                                .enumerate()
                                .max_by(|(_, a), (_, bi)| a.total_cmp(bi))
                                .map(|(i, _)| i)
                                .unwrap_or(0);
                            let best_a = branches[best_idx].0;

                            // Push fight_start counterfactual hand samples (phase == 1).
                            for ((a_k, fs_obs, _, _), &cf_ret) in branches.iter().zip(&rets) {
                                let rec = PendingSample {
                                    obs: Observation::new(),
                                    phase: 1,
                                    legal_screen: [false; spec::SCREEN_ACTIONS],
                                    pi_fight: [0.0; spec::FIGHT_ACTIONS],
                                    pi_screen: [0.0; spec::SCREEN_ACTIONS],
                                    opp_action: *a_k as i8,
                                    search_value: gid,
                                    safe_fight_mask: 0,
                                    draw: search::FightDraw::default(),
                                    fight_tick_idx: None,
                                    own_hp_frac: 0.0,
                                    opp_hp_frac: 0.0,
                                };
                                batch.push_sample(fs_obs, &rec, cf_ret - mean_ret, cf_ret, g_idx as i8);
                            }

                            // Push root screen distillation sample (phase == 2) using MAX return per unique root action.
                            let inv_t = 1.0 / opts.cf_temp.max(1e-3);
                            let mut max_ret_per_a = [f32::NEG_INFINITY; spec::SCREEN_ACTIONS];
                            for ((a_k, _, _, _), &cf_ret) in branches.iter().zip(&rets) {
                                if cf_ret > max_ret_per_a[*a_k] {
                                    max_ret_per_a[*a_k] = cf_ret;
                                }
                            }
                            let mut pi_s = [0.0f32; spec::SCREEN_ACTIONS];
                            let mut sum_e = 0.0f32;
                            for a_k in 0..spec::SCREEN_ACTIONS {
                                if max_ret_per_a[a_k].is_finite() {
                                    let e = ((max_ret_per_a[a_k] - best_ret) * inv_t).exp();
                                    pi_s[a_k] = e;
                                    sum_e += e;
                                }
                            }
                            if sum_e > 0.0 {
                                for v in &mut pi_s {
                                    *v /= sum_e;
                                }
                            }
                            let root_rec = PendingSample {
                                obs: Observation::new(),
                                phase: 2,
                                legal_screen: legal,
                                pi_fight: [0.0; spec::FIGHT_ACTIONS],
                                pi_screen: pi_s,
                                opp_action: best_a as i8,
                                search_value: gid,
                                safe_fight_mask: 0,
                                draw: search::FightDraw::default(),
                                fight_tick_idx: None,
                                own_hp_frac: 0.0,
                                opp_hp_frac: 0.0,
                            };
                            batch.push_sample(&root_obs, &root_rec, spread, best_ret - mean_ret, g_idx as i8);

                            // Push full-sequence winning-branch follow-up steps (phase == 3, selected >= 1 -> OK)
                            // so `screen_logits` learns multi-chip chains, FormOffer Soul clicks, PAs, and when to OK!
                            for (step_obs, step_legal, step_a) in &branches[best_idx].3 {
                                let mut pi_step = [0.0f32; spec::SCREEN_ACTIONS];
                                pi_step[*step_a] = 1.0;
                                let step_rec = PendingSample {
                                    obs: Observation::new(),
                                    phase: 3,
                                    legal_screen: *step_legal,
                                    pi_fight: [0.0; spec::FIGHT_ACTIONS],
                                    pi_screen: pi_step,
                                    opp_action: *step_a as i8,
                                    search_value: gid,
                                    safe_fight_mask: 0,
                                    draw: search::FightDraw::default(),
                                    fight_tick_idx: None,
                                    own_hp_frac: 0.0,
                                    opp_hp_frac: 0.0,
                                };
                                batch.push_sample(step_obs, &step_rec, spread, best_ret - mean_ret, g_idx as i8);
                            }
                            batch.stats.screen_decisions += 1;
                        }
                    }
                }
            }

            // Advance main self-play trajectory by one tick using fast neural seats.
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
            for side in 0..2usize {
                let s_u8 = side as u8;
                let sc_opt = if side == 0 { Some(&mut scratch0) } else { scratch1.as_mut() };
                match &mut seats[side] {
                    RuntimeSeat::Heuristic(f) => {
                        if in_custom {
                            ticks[side] = PlayerTick::default().with_choice(f.screen_tick(&b, s_u8));
                        } else if fighting {
                            let mut k = f.fight_tick(&b, s_u8);
                            if opener_l[side] {
                                k.insert(Keys::L);
                            }
                            ticks[side] = PlayerTick::buttons(k);
                        }
                    }
                    RuntimeSeat::Bot(bot) => {
                        if in_custom {
                            if let Some(scr) = b.custom.sides[side].screen.filter(|s| s.phase == Phase::Choosing) {
                                let ch = if scr.selected == 0 {
                                    scr.slots
                                        .iter()
                                        .enumerate()
                                        .find(|(_, sl)| matches!(sl.kind, SlotKind::Chip { .. }) && sl.state == SlotState::Selectable)
                                        .map(|(i, _)| CustomScreenChoice::Pick(i as u8))
                                        .unwrap_or(CustomScreenChoice::Ok)
                                } else {
                                    CustomScreenChoice::Ok
                                };
                                ticks[side] = PlayerTick::default().with_choice(Some(ch));
                            }
                        } else if fighting {
                            let mut k = bot.fight(&b, s_u8);
                            if opener_l[side] {
                                k.insert(Keys::L);
                            }
                            ticks[side] = PlayerTick::buttons(k);
                        }
                    }
                    RuntimeSeat::Neural {
                        net: snet,
                        knobs: sknobs,
                        search_temp,
                        ring,
                        my_inputs,
                        held_first,
                        held_after,
                        held_first_ticks,
                        decision_age,
                        cmd_queue,
                        cmd_dimmed_only,
                        enemy_last_panel,
                        enemy_stationary_ticks,
                        own_last_panel,
                        own_stationary_ticks,
                        protocol_cache,
                        screen_decisions,
                        refused_slots,
                        refused_forms,
                        button_effects,
                        buttons_probed,
                        last_screen_sent,
                        in_screen,
                        fight_ticks: ft,
                        rng: srng,
                        ..
                    } => {
                        let sc = sc_opt.expect("network scratch");
                        ring.banner(&b, s_u8, srng, attack_log, memories[side]);
                        if in_custom {
                            if !*in_screen {
                                ring.clear();
                                *my_inputs = [Keys::empty(); INPUT_RING];
                                *ft = 0;
                                *held_first = Keys::empty();
                                *held_after = Keys::empty();
                                *held_first_ticks = 0;
                                *decision_age = 0;
                                cmd_queue.clear();
                                *cmd_dimmed_only = false;
                                *enemy_last_panel = None;
                                *enemy_stationary_ticks = 0;
                                *own_last_panel = None;
                                *own_stationary_ticks = 0;
                                memories[side].clear_turn_temporal();
                                *in_screen = true;
                                *screen_decisions = 0;
                                *refused_slots = 0;
                                *refused_forms = 0;
                                *button_effects = [ButtonEffect::None; SLOTS];
                                *buttons_probed = false;
                                *last_screen_sent = None;
                            }
                            if let Some(scr) = b.custom.sides[side].screen.filter(|s| s.phase == Phase::Choosing) {
                                let cur_att = scr
                                    .slots
                                    .iter()
                                    .enumerate()
                                    .fold(0u16, |m, (i, sl)| if sl.attached.is_some() { m | (1 << i) } else { m });
                                if let Some((prev, sel0, form0, trade0, att0)) = last_screen_sent.take()
                                    && scr.selected == sel0
                                    && scr.form == form0
                                    && scr.trade.is_some() == trade0
                                    && cur_att == att0
                                {
                                    match prev {
                                        CustomScreenChoice::Pick(sl) | CustomScreenChoice::Press(sl) if (sl as usize) < SLOTS => *refused_slots |= 1 << sl,
                                        CustomScreenChoice::ChooseForm(k) if (k as usize) < FORM_LIST_ENTRIES => *refused_forms |= 1 << k,
                                        _ => {}
                                    }
                                } else {
                                    *buttons_probed = false;
                                }
                                if !*buttons_probed {
                                    *button_effects = probe_custom_screen_buttons(&b, s_u8);
                                    *buttons_probed = true;
                                }
                                let only_ok = *screen_decisions >= SearchConfig::screen_decisions_of(snet);
                                let extra = ObservationExtras {
                                    delay: sknobs.delay,
                                    log: attack_log,
                                    refused_slots: *refused_slots,
                                    refused_forms: *refused_forms,
                                    screen_decisions: *screen_decisions,
                                    only_ok,
                                    button_effects: *button_effects,
                                    enemy_stationary_ticks: *enemy_stationary_ticks,
                                    own_stationary_ticks: *own_stationary_ticks,
                                    memory: memories[side],
                                    parallel_custom_screen_sim: false,
                                    switched_this_screen: false,
                                };
                                if let Some(dec) = search::decide_custom_screen(&b, s_u8, &extra, sknobs, *search_temp, srng.next_u64(), &game.names, snet, &mut obs, sc) {
                                    *screen_decisions = screen_decisions.saturating_add(1);
                                    *last_screen_sent = Some((dec.choice, scr.selected, scr.form, scr.trade.is_some(), cur_att));
                                    ticks[side] = PlayerTick::default().with_choice(Some(dec.choice));
                                }
                            }
                        } else {
                            *in_screen = false;
                            if fighting {
                                let cur_ft = *ft;
                                let k = sknobs.k;
                                ring.record(cur_ft, &b, attack_log, memories[side]);
                                if cmd_queue.is_empty() && cur_ft.is_multiple_of(k)
                                    && let Some((snap_tick, snap, log0, mem0)) = ring.take(cur_ft)
                                {
                                    let mut past_inputs = Vec::with_capacity(cur_ft.saturating_sub(snap_tick) as usize);
                                    for t in snap_tick..cur_ft {
                                        past_inputs.push(my_inputs[(t as usize) % INPUT_RING]);
                                    }
                                    let ctx = FightContext {
                                        snap,
                                        side: s_u8,
                                        past_inputs,
                                        luck: srng.next_u64(),
                                        knobs: sknobs.clone(),
                                        attack_log: log0,
                                        enemy_stationary_ticks: *enemy_stationary_ticks,
                                        own_stationary_ticks: *own_stationary_ticks,
                                        memory: mem0,
                                        protocol_cache: protocol_cache.clone(),
                                        search_temp: *search_temp,
                                        telemetry: None,
                                    };
                                    let dec = search::decide_fight(ctx, &game.names, snet, &mut obs, sc);
                                    *held_first = dec.first;
                                    *held_after = dec.after;
                                    *held_first_ticks = dec.first_ticks;
                                    *decision_age = 0;
                                    if !dec.cmd_queue.is_empty() {
                                        *cmd_queue = dec.cmd_queue;
                                        *cmd_dimmed_only = dec.cmd_dimmed_only;
                                    }
                                    *protocol_cache = dec.protocol_cache;
                                }
                                let mut out = if !cmd_queue.is_empty() {
                                    let keys = cmd_queue[0].0;
                                    if cmd_queue[0].1 <= 1 {
                                        cmd_queue.remove(0);
                                    } else {
                                        cmd_queue[0].1 -= 1;
                                    }
                                    keys
                                } else if *decision_age < *held_first_ticks as u32 {
                                    *held_first
                                } else {
                                    *held_after
                                };
                                my_inputs[(cur_ft as usize) % INPUT_RING] = out & !(Keys::L | Keys::R);
                                *decision_age = decision_age.saturating_add(1);
                                *ft = ft.wrapping_add(1);
                                if opener_l[side] {
                                    out.insert(Keys::L);
                                }
                                ticks[side] = PlayerTick::buttons(out);
                            }
                        }
                    }
                }
            }
            if !sim::step_ticks(&mut b, ticks) {
                break;
            }
            if b.round.mode != mode::CUSTOM {
                attack_log.push(&b);
                memories[0].push(&b, 0);
                memories[1].push(&b, 1);
            }
            total_ticks += 1;
        }
        batch.stats.rounds += 1;
        batch.stats.completed += 1;
    }
    Ok(batch)
}

#[allow(clippy::too_many_arguments)]
fn collect_fight_cf_worker(
    games: &[LoadedGame],
    cfg: &CollectorConfig,
    net: &Arc<Network>,
    knobs: &SearchConfig,
    opts: &FightCfOpts,
    next: &AtomicUsize,
    next_gid: &AtomicUsize,
) -> Result<CollectedBatch, String> {
    let mut batch = CollectedBatch::new();
    let mut obs = Observation::new();
    let mut scratch0 = net.scratch();
    let mut scratch1 = match &opts.opponent {
        SeatAgent::Neural { net: onet, .. } => Some(onet.scratch()),
        _ => None,
    };
    let fast0 = fast_rollout_agent(&opts.agent);
    let fast1 = fast_rollout_agent(&opts.opponent);

    let mut step_cfg = cfg.clone();
    step_cfg.max_fight_ticks = opts.sample_every.max(30);
    let mut cf_cfg = cfg.clone();
    cf_cfg.max_fight_ticks = opts.rollout_ticks.max(120);

    let hp_frac = |b: &Battle, side: u8| {
        let max_hp = sim::navi_max_hp(b, side).max(1) as f32;
        sim::navi_hp(b, side) as f32 / max_hp
    };

    loop {
        let idx = next.fetch_add(1, Ordering::Relaxed);
        if idx >= opts.rounds {
            break;
        }
        let r_seed = opts.seed.wrapping_add((idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut rng = SplitMix64::new(r_seed);
        let g_idx = (rng.next_u64() as usize) % games.len();
        let game = &games[g_idx];

        let mut picks = Picks::new(rng.next_u64() as u32);
        let [b0, b1] = draw_build_pair(game, cfg, &mut picks, false)?;
        let m_seed = picks.next() as u32;
        let m = game.maker.round_with([b0.side, b1.side], None, m_seed)?;
        let mut b = Set::of(&game.content, &m, m_seed).start();

        // Advance through up to 16 mid-fight checkpoints per round, preserving exact full-round
        // `MatchMemory` (`opp_used` card counting) across segments so `StateEval` sees real
        // opponent chip history for resource-optionality / delayed-LifeAura decisions!
        let mut round_memories = [MatchMemory::default(), MatchMemory::default()];
        let mut next_short_step = false;
        for ckpt in 0..16u32 {
            if b.round_end().is_some() {
                break;
            }
            // Small jitter on first segment so we sample early, mid, and late turn states;
            // shorten interval when holding any generic zero-damage (`dmg == 0`) utility chip
            // so BugFix/Invis/Barrier/AreaGrab/FastGauge/traps get dense multi-turn coverage.
            step_cfg.max_fight_ticks = if ckpt == 0 {
                16 + (rng.next_u64() % opts.sample_every.max(24) as u64) as u32
            } else if next_short_step {
                (opts.sample_every / 3).max(18)
            } else {
                opts.sample_every.max(30)
            };
            next_short_step = false;
            let seg = play_round_with_memories(
                &mut b,
                game,
                &step_cfg,
                [fast0.clone(), fast1.clone()],
                [false, false],
                rng.next_u64(),
                (knobs.delay, knobs.delay),
                knobs.k,
                0.0,
                0.0,
                &mut obs,
                [Some(&mut scratch0), scratch1.as_mut()],
                None,
                g_idx as i8,
                None,
                round_memories,
            );
            round_memories = seg.memories;
            if b.round_end().is_some() || !sim::fight_runs(&b) {
                continue;
            }
            // Wait a few ticks for seat 0 to be undimmed & idle so actions execute cleanly.
            let mut idle_ok = false;
            for _ in 0..28 {
                if b.round_end().is_some() || !sim::fight_runs(&b) {
                    break;
                }
                if !b.is_dimmed() && sim::navi_idle(&b, 0) {
                    idle_ok = true;
                    break;
                }
                if !sim::step_battle(&mut b, [Keys::empty(); 2]) {
                    break;
                }
                round_memories[0].push(&b, 0);
                round_memories[1].push(&b, 1);
            }
            if !idle_ok {
                continue;
            }

            let has_chip = b.hands[0].remaining() > 0;
            let has_zero_dmg_chip = (0..b.hands[0].remaining() as usize).any(|i| {
                b.hands[0]
                    .ids
                    .get(b.hands[0].cursor as usize + i)
                    .and_then(|&o| o)
                    .is_some_and(|id| b.content.chip(id).damage == 0)
            });
            if has_zero_dmg_chip {
                next_short_step = true;
            }
            if !has_chip && (rng.next_u64() % 3) != 0 {
                continue;
            }

            let keep_b = Keys::B;
            let mut cands: Vec<(i8, Keys, Keys)> = Vec::with_capacity(5);
            cands.push((0, keep_b, keep_b)); // Stand (hold B)
            if has_chip {
                cands.push((1, Keys::A | keep_b, keep_b)); // Fire next chip
            }
            let (b_full, has_back_sp) = sim::navi_ref(&b, 0)
                .and_then(|r| b.objects.get(r).actor)
                .map_or((false, false), |aid| {
                    let a = b.actors.get(aid);
                    (
                        a.charge_source == 2 && a.charge_level >= 2,
                        a.back_special.is_some() && a.back_special_cooldown == 0,
                    )
                });
            if b_full {
                cands.push((2, Keys::empty(), keep_b)); // Release full B-charge
            } else if has_back_sp && (rng.next_u64() & 1) == 0 {
                cands.push((2, Keys::LEFT | Keys::B, keep_b));
            }
            if let Some(cp) = sim::navi_panel(&b, 0) {
                let air = sim::navi_status(&b, 0).contains(nettai_battle::collision::StatusFlags::AIRSHOE);
                let dirs = [Keys::UP, Keys::DOWN, Keys::LEFT, Keys::RIGHT];
                let start_d = (rng.next_u64() as usize) % 4;
                let mut moves_added = 0u8;
                for off in 0..4 {
                    if moves_added >= 4 {
                        break;
                    }
                    let d = dirs[(start_d + off) % 4];
                    if let Some((nx, ny)) = sim::stepped_pos(0, cp, d)
                        && sim::walkable_panel(&b, 0, nx, ny, air)
                    {
                        cands.push((3 + moves_added as i8, d | keep_b, keep_b));
                        moves_added += 1;
                    }
                }
            }
            if cands.len() < 2 {
                continue;
            }

            let branch_seed = rng.next_u64();
            let mut results: Vec<(i8, Observation, f32, f32)> = Vec::with_capacity(cands.len());
            for &(tag, first_k, after_k) in &cands {
                let mut b_k = b.clone();
                let mut log_k = AttackHistory::default();
                let mut mem_k = round_memories;
                let mut undimmed = 0u32;
                let ft = if first_k.contains(Keys::A) { 2.min(knobs.k.saturating_sub(1).max(1)) } else { knobs.k };
                let mut t = 0u32;
                while undimmed < opts.leaf_horizon && t < 320 {
                    let mut press = [Keys::empty(); 2];
                    press[0] = if t < ft { first_k } else { after_k };
                    if !sim::step_battle(&mut b_k, press) {
                        break;
                    }
                    log_k.push(&b_k);
                    mem_k[0].push(&b_k, 0);
                    mem_k[1].push(&b_k, 1);
                    t += 1;
                    if !b_k.is_dimmed() {
                        undimmed += 1;
                    }
                    if b_k.round_end().is_some() || !sim::fight_runs(&b_k) {
                        break;
                    }
                }
                let own_leaf = hp_frac(&b_k, 0);
                let opp_leaf = hp_frac(&b_k, 1);
                let hp_lead_leaf = own_leaf - opp_leaf;
                let leaf_extra = ObservationExtras {
                    delay: knobs.delay,
                    log: log_k,
                    memory: mem_k[0],
                    ..ObservationExtras::default()
                };
                let mut leaf_obs = Observation::new();
                observe::encode(&b_k, 0, &game.names, &leaf_extra, &mut leaf_obs);

                let future_ret = if b_k.round_end().is_some() {
                    0.0
                } else {
                    let summary = play_round_with_memories(
                        &mut b_k,
                        game,
                        &cf_cfg,
                        [fast0.clone(), fast1.clone()],
                        [false, false],
                        branch_seed ^ 0x2222,
                        (knobs.delay, knobs.delay),
                        knobs.k,
                        0.0,
                        0.0,
                        &mut obs,
                        [Some(&mut scratch0), scratch1.as_mut()],
                        None,
                        g_idx as i8,
                        None,
                        mem_k,
                    );
                    let own_end = hp_frac(&b_k, 0);
                    let opp_end = hp_frac(&b_k, 1);
                    let hp_swing = (own_end - own_leaf) - (opp_end - opp_leaf);
                    if b_k.round_end().is_some() {
                        let term = summary.result[0] as f32;
                        hp_swing + 0.25 * term
                    } else if net.has_state_eval_lt() {
                        // Bootstrapped TD(n) post-leaf continuation target (subtracts leaf HP baseline so
                        // pre-leaf damage is never double-counted while preserving end-of-rollout resource value).
                        let end_extra = ObservationExtras {
                            delay: knobs.delay,
                            memory: summary.memories[0],
                            ..ObservationExtras::default()
                        };
                        observe::encode_fast_leaf(&b_k, 0, &game.names, &end_extra, &mut obs);
                        let lt_end = net
                            .eval_state_eval_full(&obs)
                            .map_or(0.0, |[_, _, _, _, lt_fight]| (0.5 * lt_fight).tanh());
                        hp_swing + 0.25 * (lt_end - (1.8 * hp_lead_leaf).tanh())
                    } else {
                        hp_swing
                    }
                };
                results.push((tag, leaf_obs, future_ret, hp_lead_leaf));
            }

            if results.len() >= 2 {
                let stand_ret = results[0].2;
                let max_diff = results.iter().map(|r| (r.2 - stand_ret).abs()).fold(0.0f32, f32::max);
                if max_diff > 1e-4 {
                    let gid = next_gid.fetch_add(1, Ordering::Relaxed) as u32;
                    for (tag, leaf_obs, future_ret, hp_lead_leaf) in results {
                        let rec = PendingSample {
                            obs: Observation::new(),
                            phase: 1,
                            legal_screen: [false; spec::SCREEN_ACTIONS],
                            pi_fight: [0.0; spec::FIGHT_ACTIONS],
                            pi_screen: [0.0; spec::SCREEN_ACTIONS],
                            opp_action: tag,
                            search_value: future_ret - stand_ret,
                            safe_fight_mask: gid,
                            draw: search::FightDraw::default(),
                            fight_tick_idx: None,
                            own_hp_frac: 0.0,
                            opp_hp_frac: 0.0,
                        };
                        batch.push_sample(&leaf_obs, &rec, hp_lead_leaf, future_ret, g_idx as i8);
                    }
                    batch.stats.fight_decisions += 1;
                }
            }
        }
        batch.stats.rounds += 1;
        batch.stats.completed += 1;
    }
    Ok(batch)
}

#[allow(clippy::too_many_arguments)]
fn collect_live_fight_cf_worker(
    games: &[LoadedGame],
    cfg: &CollectorConfig,
    net: &Arc<Network>,
    knobs: &SearchConfig,
    opts: &FightCfOpts,
    next: &AtomicUsize,
) -> Result<CollectedBatch, String> {
    let mut batch = CollectedBatch::new();
    let mut obs = Observation::new();
    let mut scratch0 = net.scratch();
    let mut scratch1 = match &opts.opponent {
        SeatAgent::Neural { net: onet, .. } => Some(onet.scratch()),
        _ => None,
    };
    let fast0 = fast_rollout_agent(&opts.agent);
    let fast1 = fast_rollout_agent(&opts.opponent);
    let mut cf_cfg = cfg.clone();
    cf_cfg.max_fight_ticks = opts.rollout_ticks.max(120);

    let hp_frac = |b: &Battle, side: u8| {
        let max_hp = sim::navi_max_hp(b, side).max(1) as f32;
        sim::navi_hp(b, side) as f32 / max_hp
    };

    loop {
        let idx = next.fetch_add(1, Ordering::Relaxed);
        if idx >= opts.rounds {
            break;
        }
        let r_seed = opts.seed.wrapping_add((idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut rng = SplitMix64::new(r_seed);
        let g_idx = (rng.next_u64() as usize) % games.len();
        let game = &games[g_idx];

        let mut picks = Picks::new(rng.next_u64() as u32);
        let [b0, b1] = draw_build_pair(game, cfg, &mut picks, false)?;
        let m_seed = picks.next() as u32;
        let m = game.maker.round_with([b0.side, b1.side], None, m_seed)?;
        let mut b = Set::of(&game.content, &m, m_seed).start();

        let mut seats = [
            RuntimeSeat::from_spec(fast0.clone(), rng.next_u64(), None),
            RuntimeSeat::from_spec(fast1.clone(), rng.next_u64(), None),
        ];
        let mut attack_log = AttackHistory::default();
        let mut memories = [MatchMemory::default(), MatchMemory::default()];
        let mut opener_at: Option<u32> = None;
        let mut opener_side: usize = 0;
        let mut fight_ticks = 0u32;
        let mut screen_ticks = 0u32;
        let mut total_ticks = 0u32;
        let max_total = cfg.max_fight_ticks * 4 + MAX_SCREEN_TICKS * 4;
        let sample_every = opts.sample_every.max(24);
        let mut next_sample_ft: u32 = 16 + (rng.next_u64() % sample_every as u64) as u32;
        let mut samples_this_round = 0u32;
        let mut seat1_last_keys = Keys::empty();

        // Dedicated fair 8-tick delayed ring for Seat 0 (strictly matching live `decide_fight`).
        let mut cf_ring = search::FightHistory::new(knobs.delay, knobs.k);
        let mut cf_inputs = [Keys::empty(); INPUT_RING];
        let mut cf_ft: u32 = 0;
        let mut cf_in_screen = false;
        let mut cf_enemy_last_panel = None;
        let mut cf_enemy_stat = 0u32;
        let mut cf_own_last_panel = None;
        let mut cf_own_stat = 0u32;

        loop {
            if b.round_end().is_some()
                || (b.round.mode == mode::FIGHTING && matches!(b.fight.state, fight::WIN | fight::LOSE | fight::DRAW))
                || fight_ticks > cfg.max_fight_ticks
                || screen_ticks > MAX_SCREEN_TICKS
                || total_ticks > max_total
                || samples_this_round >= 14
            {
                break;
            }
            let in_custom = b.round.mode == mode::CUSTOM;
            let fighting = sim::fight_runs(&b);
            if in_custom {
                screen_ticks += 1;
                opener_at = None;
                if !cf_in_screen {
                    cf_ring.clear();
                    cf_inputs = [Keys::empty(); INPUT_RING];
                    cf_ft = 0;
                    cf_enemy_last_panel = None;
                    cf_enemy_stat = 0;
                    cf_own_last_panel = None;
                    cf_own_stat = 0;
                    cf_in_screen = true;
                }
            } else {
                screen_ticks = 0;
                cf_in_screen = false;
                if fighting && !b.is_dimmed() {
                    fight_ticks += 1;
                }
            }

            cf_ring.banner(&b, 0, &mut rng, attack_log, memories[0]);
            if fighting {
                if !b.is_dimmed() {
                    let op = sim::navi_panel(&b, 0);
                    match (op, cf_own_last_panel) {
                        (Some(cur), Some(prev)) if cur == prev => cf_own_stat = cf_own_stat.saturating_add(1),
                        (Some(cur), _) => {
                            cf_own_last_panel = Some(cur);
                            cf_own_stat = 0;
                        }
                        (None, _) => {}
                    }
                }
                cf_ring.record(cf_ft, &b, attack_log, memories[0]);

                // Sample live-opponent 8-tick delayed causal action counterfactual!
                if !b.is_dimmed()
                    && sim::navi_idle(&b, 0)
                    && cf_ft.is_multiple_of(knobs.k)
                    && fight_ticks >= next_sample_ft
                    && let Some((snap_tick, snap, log0, mem0)) = cf_ring.take(cf_ft)
                {
                    let ep = if snap.sees(0, 1) { sim::enemy_seen_panel(&snap, 0) } else { None };
                    match (ep, cf_enemy_last_panel) {
                        (Some(cur), Some(prev)) if cur == prev => cf_enemy_stat = cf_enemy_stat.saturating_add(knobs.k),
                        (Some(cur), _) => {
                            cf_enemy_last_panel = Some(cur);
                            cf_enemy_stat = 0;
                        }
                        (None, _) => cf_enemy_stat = cf_enemy_stat.saturating_add(knobs.k),
                    }
                    let mut past_inputs = Vec::with_capacity(cf_ft.saturating_sub(snap_tick) as usize);
                    for t in snap_tick..cf_ft {
                        past_inputs.push(cf_inputs[(t as usize) % INPUT_RING]);
                    }
                    // 1. Reconstruct Seat 0's EXACT fair 8-tick delayed `root_obs` (zero private info!).
                    let mut sim_d = sim::sanitize_battle(&snap, 0, rng.next_u64());
                    let opp_replay_hold = sim::opp_visible_hold(&sim_d, 0);
                    let mut log_d = log0;
                    for &held in &past_inputs {
                        if !sim::step_battle(&mut sim_d, [held, opp_replay_hold]) {
                            break;
                        }
                        log_d.push(&sim_d);
                        if !sim::fight_runs(&sim_d) {
                            break;
                        }
                    }
                    if sim::fight_runs(&sim_d) && !sim_d.is_dimmed() && sim::navi_ref(&sim_d, 0).is_some() {
                        let root_extra = ObservationExtras {
                            delay: knobs.delay,
                            log: log_d,
                            enemy_stationary_ticks: cf_enemy_stat,
                            own_stationary_ticks: cf_own_stat,
                            memory: mem0,
                            ..ObservationExtras::default()
                        };
                        let mut root_obs = Observation::new();
                        observe::encode(&sim_d, 0, &game.names, &root_extra, &mut root_obs);

                        // 2. Enumerate candidate root actions purely from Seat 0's delayed replay `sim_d`.
                        let (can_b_charge, buster_held, b_full, has_back_sp) = sim::navi_ref(&sim_d, 0)
                            .and_then(|r| sim_d.objects.get(r).actor)
                            .map_or((false, false, false, false), |aid| {
                                let a = sim_d.actors.get(aid);
                                let can_c = !a.status.contains(nettai_battle::actor::ActorStatus::NO_CHARGE)
                                    && (a.charge_shot.is_some() || a.b_charge_time.is_some());
                                let held_w = a.buster.is_some_and(|w| sim_d.content.weapon(w).held);
                                let bf = a.charge_source == 2 && a.charge_level >= 2;
                                let bs = a.back_special.is_some() && a.back_special_cooldown == 0;
                                (can_c, held_w, bf, bs)
                            });
                        let keep_b = past_inputs.last().copied().unwrap_or(Keys::empty()) & Keys::B;
                        let keep_hold = if can_b_charge || buster_held { keep_b } else { Keys::empty() };
                        let stand_a = nettai_ai::act::fight_action(keep_hold) as usize;
                        let mut cands: Vec<(usize, Keys, u32, Keys, bool)> = Vec::with_capacity(8);
                        cands.push((stand_a, keep_hold, knobs.k, keep_hold, false));
                        if let Some(cp) = sim::navi_panel(&sim_d, 0) {
                            let air = sim::navi_status(&sim_d, 0).contains(nettai_battle::collision::StatusFlags::AIRSHOE);
                            for dir in [Keys::UP, Keys::DOWN, Keys::LEFT, Keys::RIGHT] {
                                if sim::stepped_pos(0, cp, dir)
                                    .is_some_and(|(nx, ny)| sim::walkable_panel(&sim_d, 0, nx, ny, air))
                                {
                                    let k_dir = dir | keep_hold;
                                    let ai = nettai_ai::act::fight_action(k_dir) as usize;
                                    if !cands.iter().any(|c| c.0 == ai) {
                                        cands.push((ai, k_dir, knobs.k, keep_hold, false));
                                    }
                                }
                            }
                        }
                        if sim_d.hands[0].remaining() > 0 {
                            let ka = Keys::A | keep_b;
                            let ai = nettai_ai::act::fight_action(ka) as usize;
                            if !cands.iter().any(|c| c.0 == ai) {
                                cands.push((ai, ka, 2.min(knobs.k.saturating_sub(1).max(1)), keep_hold, false));
                            }
                        }
                        if can_b_charge && keep_b.contains(Keys::B) && b_full {
                            let ai = nettai_ai::act::fight_action(Keys::empty()) as usize;
                            if !cands.iter().any(|c| c.0 == ai) {
                                cands.push((ai, Keys::empty(), knobs.k, Keys::empty(), false));
                            }
                        } else if can_b_charge && !keep_b.contains(Keys::B) {
                            let ai = nettai_ai::act::fight_action(Keys::B) as usize;
                            if !cands.iter().any(|c| c.0 == ai) {
                                cands.push((ai, Keys::B, knobs.k, Keys::B, false));
                            }
                        }
                        if has_back_sp {
                            let ai = nettai_ai::act::fight_action(Keys::LEFT | Keys::B) as usize;
                            if !cands.iter().any(|c| c.0 == ai) {
                                cands.push((ai, Keys::LEFT | Keys::B, 2, keep_hold, keep_b.contains(Keys::B)));
                            }
                        }

                        // 3. Branch from the TRUE LIVE battle `b` with LIVE opponent + shared CRN `branch_seed`!
                        if cands.len() >= 2 {
                            let branch_seed = rng.next_u64();
                            let own0 = hp_frac(&b, 0);
                            let opp0 = hp_frac(&b, 1);
                            let mut rets: Vec<(usize, f32)> = Vec::with_capacity(cands.len());
                            for &(a_idx, first_k, ft_k, after_k, need_rel_edge) in &cands {
                                let mut b_k = b.clone();
                                for t_step in 0..knobs.k {
                                    let k0 = if need_rel_edge {
                                        if t_step == 0 {
                                            Keys::empty()
                                        } else if t_step <= ft_k {
                                            first_k
                                        } else {
                                            after_k
                                        }
                                    } else if t_step < ft_k {
                                        first_k
                                    } else {
                                        after_k
                                    };
                                    if !sim::step_battle(&mut b_k, [k0, seat1_last_keys]) {
                                        break;
                                    }
                                    if b_k.round_end().is_some() || !sim::fight_runs(&b_k) {
                                        break;
                                    }
                                }
                                let ret = if b_k.round_end().is_some() {
                                    let term = if b_k.round.mode == mode::FIGHTING {
                                        let local = b_k.round.local_side & 1;
                                        match b_k.fight.state {
                                            fight::WIN => if local == 0 { 1.0 } else { -1.0 },
                                            fight::LOSE => if local == 0 { -1.0 } else { 1.0 },
                                            _ => 0.0,
                                        }
                                    } else {
                                        0.0
                                    };
                                    (hp_frac(&b_k, 0) - own0) - (hp_frac(&b_k, 1) - opp0) + 0.50 * term
                                } else {
                                    let summary = play_round(
                                        &mut b_k,
                                        game,
                                        &cf_cfg,
                                        [fast0.clone(), fast1.clone()],
                                        [false, false],
                                        branch_seed ^ 0x4444,
                                        (knobs.delay, knobs.delay),
                                        knobs.k,
                                        0.0,
                                        0.0,
                                        &mut obs,
                                        [Some(&mut scratch0), scratch1.as_mut()],
                                        None,
                                        g_idx as i8,
                                        None,
                                    );
                                    (hp_frac(&b_k, 0) - own0) - (hp_frac(&b_k, 1) - opp0) + 0.50 * (summary.result[0] as f32)
                                };
                                rets.push((a_idx, ret));
                            }
                            let mean_r: f32 = rets.iter().map(|r| r.1).sum::<f32>() / rets.len() as f32;
                            let best_r = rets.iter().map(|r| r.1).fold(f32::NEG_INFINITY, f32::max);
                            let worst_r = rets.iter().map(|r| r.1).fold(f32::INFINITY, f32::min);
                            let spread = best_r - worst_r;
                            if spread > 1e-4 {
                                let mut logits = [f32::NEG_INFINITY; spec::FIGHT_ACTIONS];
                                let mut mask = 0u32;
                                let mut best_a = stand_a;
                                let mut best_v = f32::NEG_INFINITY;
                                for &(a_idx, r) in &rets {
                                    logits[a_idx] = r - mean_r;
                                    mask |= 1u32 << a_idx;
                                    if r > best_v {
                                        best_v = r;
                                        best_a = a_idx;
                                    }
                                }
                                let rec = PendingSample {
                                    obs: Observation::new(),
                                    phase: 1,
                                    legal_screen: [false; spec::SCREEN_ACTIONS],
                                    pi_fight: [0.0; spec::FIGHT_ACTIONS],
                                    pi_screen: [0.0; spec::SCREEN_ACTIONS],
                                    opp_action: best_a as i8,
                                    search_value: mean_r,
                                    safe_fight_mask: mask,
                                    draw: search::FightDraw {
                                        action: best_a as u8,
                                        policy_scale: 1.0,
                                        logits,
                                    },
                                    fight_tick_idx: None,
                                    own_hp_frac: own0,
                                    opp_hp_frac: opp0,
                                };
                                batch.push_sample(&root_obs, &rec, spread, best_r - mean_r, g_idx as i8);
                                batch.stats.fight_decisions += 1;
                                samples_this_round += 1;
                            }
                            next_sample_ft = fight_ticks
                                + if spread > 1e-4 { sample_every } else { (sample_every / 2).max(16) };
                        }
                    }
                }
            }

            // Advance main self-play trajectory by one tick using fast neural seats.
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
            let mut seat0_raw = Keys::empty();
            for side in 0..2usize {
                let s_u8 = side as u8;
                let sc_opt = if side == 0 { Some(&mut scratch0) } else { scratch1.as_mut() };
                match &mut seats[side] {
                    RuntimeSeat::Heuristic(f) => {
                        if in_custom {
                            ticks[side] = PlayerTick::default().with_choice(f.screen_tick(&b, s_u8));
                        } else if fighting {
                            let mut k = f.fight_tick(&b, s_u8);
                            if side == 0 { seat0_raw = k & !(Keys::L | Keys::R); } else { seat1_last_keys = k & !(Keys::L | Keys::R); }
                            if opener_l[side] { k.insert(Keys::L); }
                            ticks[side] = PlayerTick::buttons(k);
                        }
                    }
                    RuntimeSeat::Bot(bot) => {
                        if in_custom {
                            if let Some(scr) = b.custom.sides[side].screen.filter(|s| s.phase == Phase::Choosing) {
                                let ch = if scr.selected == 0 {
                                    scr.slots
                                        .iter()
                                        .enumerate()
                                        .find(|(_, sl)| matches!(sl.kind, SlotKind::Chip { .. }) && sl.state == SlotState::Selectable)
                                        .map(|(i, _)| CustomScreenChoice::Pick(i as u8))
                                        .unwrap_or(CustomScreenChoice::Ok)
                                } else {
                                    CustomScreenChoice::Ok
                                };
                                ticks[side] = PlayerTick::default().with_choice(Some(ch));
                            }
                        } else if fighting {
                            let mut k = bot.fight(&b, s_u8);
                            if side == 0 { seat0_raw = k & !(Keys::L | Keys::R); } else { seat1_last_keys = k & !(Keys::L | Keys::R); }
                            if opener_l[side] { k.insert(Keys::L); }
                            ticks[side] = PlayerTick::buttons(k);
                        }
                    }
                    RuntimeSeat::Neural {
                        net: snet,
                        knobs: sknobs,
                        search_temp,
                        ring,
                        my_inputs,
                        held_first,
                        held_after,
                        held_first_ticks,
                        decision_age,
                        cmd_queue,
                        cmd_dimmed_only,
                        enemy_last_panel,
                        enemy_stationary_ticks,
                        own_last_panel,
                        own_stationary_ticks,
                        protocol_cache,
                        screen_decisions,
                        refused_slots,
                        refused_forms,
                        button_effects,
                        buttons_probed,
                        last_screen_sent,
                        in_screen,
                        fight_ticks: ft,
                        rng: srng,
                        ..
                    } => {
                        let sc = sc_opt.expect("network scratch");
                        ring.banner(&b, s_u8, srng, attack_log, memories[side]);
                        if in_custom {
                            if !*in_screen {
                                ring.clear();
                                *my_inputs = [Keys::empty(); INPUT_RING];
                                *ft = 0;
                                *held_first = Keys::empty();
                                *held_after = Keys::empty();
                                *held_first_ticks = 0;
                                *decision_age = 0;
                                cmd_queue.clear();
                                *cmd_dimmed_only = false;
                                *enemy_last_panel = None;
                                *enemy_stationary_ticks = 0;
                                *own_last_panel = None;
                                *own_stationary_ticks = 0;
                                memories[side].clear_turn_temporal();
                                *in_screen = true;
                                *screen_decisions = 0;
                                *refused_slots = 0;
                                *refused_forms = 0;
                                *button_effects = [ButtonEffect::None; SLOTS];
                                *buttons_probed = false;
                                *last_screen_sent = None;
                            }
                            if let Some(scr) = b.custom.sides[side].screen.filter(|s| s.phase == Phase::Choosing) {
                                let cur_att = scr
                                    .slots
                                    .iter()
                                    .enumerate()
                                    .fold(0u16, |m, (i, sl)| if sl.attached.is_some() { m | (1 << i) } else { m });
                                if let Some((prev, sel0, form0, trade0, att0)) = last_screen_sent.take()
                                    && scr.selected == sel0
                                    && scr.form == form0
                                    && scr.trade.is_some() == trade0
                                    && cur_att == att0
                                {
                                    match prev {
                                        CustomScreenChoice::Pick(sl) | CustomScreenChoice::Press(sl) if (sl as usize) < SLOTS => *refused_slots |= 1 << sl,
                                        CustomScreenChoice::ChooseForm(k) if (k as usize) < FORM_LIST_ENTRIES => *refused_forms |= 1 << k,
                                        _ => {}
                                    }
                                } else {
                                    *buttons_probed = false;
                                }
                                if !*buttons_probed {
                                    *button_effects = probe_custom_screen_buttons(&b, s_u8);
                                    *buttons_probed = true;
                                }
                                let only_ok = *screen_decisions >= SearchConfig::screen_decisions_of(snet);
                                let extra = ObservationExtras {
                                    delay: sknobs.delay,
                                    log: attack_log,
                                    refused_slots: *refused_slots,
                                    refused_forms: *refused_forms,
                                    screen_decisions: *screen_decisions,
                                    only_ok,
                                    button_effects: *button_effects,
                                    enemy_stationary_ticks: *enemy_stationary_ticks,
                                    own_stationary_ticks: *own_stationary_ticks,
                                    memory: memories[side],
                                    parallel_custom_screen_sim: false,
                                    switched_this_screen: false,
                                };
                                if let Some(dec) = search::decide_custom_screen(&b, s_u8, &extra, sknobs, *search_temp, srng.next_u64(), &game.names, snet, &mut obs, sc) {
                                    *screen_decisions = screen_decisions.saturating_add(1);
                                    *last_screen_sent = Some((dec.choice, scr.selected, scr.form, scr.trade.is_some(), cur_att));
                                    ticks[side] = PlayerTick::default().with_choice(Some(dec.choice));
                                }
                            }
                        } else {
                            *in_screen = false;
                            if fighting {
                                let cur_ft = *ft;
                                let k = sknobs.k;
                                ring.record(cur_ft, &b, attack_log, memories[side]);
                                if cmd_queue.is_empty() && cur_ft.is_multiple_of(k)
                                    && let Some((snap_tick, snap, log0, mem0)) = ring.take(cur_ft)
                                {
                                    let mut past_inputs = Vec::with_capacity(cur_ft.saturating_sub(snap_tick) as usize);
                                    for t in snap_tick..cur_ft {
                                        past_inputs.push(my_inputs[(t as usize) % INPUT_RING]);
                                    }
                                    let dec = search::decide_fight(
                                        search::FightContext {
                                            snap,
                                            side: s_u8,
                                            past_inputs,
                                            luck: srng.next_u64(),
                                            knobs: sknobs.clone(),
                                            attack_log: log0,
                                            enemy_stationary_ticks: *enemy_stationary_ticks,
                                            own_stationary_ticks: *own_stationary_ticks,
                                            memory: mem0,
                                            protocol_cache: std::mem::take(protocol_cache),
                                            search_temp: *search_temp,
                                            telemetry: None,
                                        },
                                        &game.names,
                                        snet,
                                        &mut obs,
                                        sc,
                                    );
                                    *protocol_cache = dec.protocol_cache;
                                    if !dec.cmd_queue.is_empty() {
                                        *cmd_queue = dec.cmd_queue.into();
                                        *cmd_dimmed_only = dec.cmd_dimmed_only;
                                        *held_after = dec.after;
                                    } else {
                                        *held_first = dec.first;
                                        *held_after = dec.after;
                                        *held_first_ticks = dec.first_ticks;
                                        *decision_age = 0;
                                    }
                                }
                                let out = if let Some((ck, rem)) = cmd_queue.first_mut() {
                                    let keys = *ck;
                                    *rem = rem.saturating_sub(1);
                                    if *rem == 0 {
                                        cmd_queue.remove(0);
                                    }
                                    keys
                                } else {
                                    let keys = if *decision_age < u32::from(*held_first_ticks) { *held_first } else { *held_after };
                                    *decision_age = decision_age.saturating_add(1);
                                    keys
                                };
                                my_inputs[(cur_ft as usize) % INPUT_RING] = out & !(Keys::L | Keys::R);
                                *ft = ft.saturating_add(1);
                                if side == 0 {
                                    seat0_raw = out & !(Keys::L | Keys::R);
                                } else {
                                    seat1_last_keys = out & !(Keys::L | Keys::R);
                                }
                                let mut send = out;
                                if opener_l[side] {
                                    send.insert(Keys::L);
                                }
                                ticks[side] = PlayerTick::buttons(send);
                            }
                        }
                    }
                }
            }
            if fighting {
                cf_inputs[(cf_ft as usize) % INPUT_RING] = seat0_raw;
                cf_ft = cf_ft.saturating_add(1);
            }
            if !sim::step_ticks(&mut b, ticks) {
                break;
            }
            attack_log.push(&b);
            memories[0].push(&b, 0);
            memories[1].push(&b, 1);
            total_ticks += 1;
        }
        batch.stats.rounds += 1;
        batch.stats.completed += 1;
    }
    Ok(batch)
}

// Hand each leg to the next available worker. The second worker to finish
// joins the pair in learner-seat order before computing its training targets.
// The queue lock never spans simulation or copying samples into a batch.
struct PairedWork {
    jobs: Vec<(usize, usize, u8)>,
    waiting: std::collections::HashMap<usize, (RoundSummary, CollectedBatch)>,
}

impl PairedWork {
    fn new(deals: usize) -> Self {
        let mut work = Self { jobs: Vec::new(), waiting: Default::default() };
        for idx in (0..deals).rev() {
            work.enqueue(idx, 0);
        }
        work
    }

    fn enqueue(&mut self, idx: usize, attempt: u8) {
        self.jobs.push((idx, 1, attempt));
        self.jobs.push((idx, 0, attempt));
    }
}

fn collect_paired_selfplay_worker(
    games: &[LoadedGame],
    cfg: &CollectorConfig,
    opts: &PairedSelfPlayOpts,
    opponents: &[SeatAgent],
    retries: u8,
    work: &Mutex<PairedWork>,
) -> Result<CollectedBatch, String> {
    let mut batch = CollectedBatch::new();
    let mut obs = Observation::new();
    let mut s_learn = match &opts.learner {
        SeatAgent::Neural { net, .. } => Some(net.scratch()),
        _ => None,
    };
    let mut scratches: Vec<_> = opponents.iter().map(|agent| match agent {
        SeatAgent::Neural { net, .. } => Some(net.scratch()),
        _ => None,
    }).collect();

    loop {
        let job = work.lock().unwrap().jobs.pop();
        let Some((idx, seat, attempt)) = job else { break };
        let shard = idx % opponents.len();
        let opponent = &opponents[shard];
        let s_opp = &mut scratches[shard];
        // Each retry keeps the opponent and draws a new deal outside the
        // original range. The seed is independent of worker scheduling.
        let deal = (idx / opponents.len()) as u64 + u64::from(attempt) * opts.deals as u64;
        let d_seed = opts.seed.wrapping_add(shard as u64).wrapping_add(deal.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut rng = SplitMix64::new(d_seed);
        let g_idx = (rng.next_u64() as usize) % games.len();
        let game = &games[g_idx];

        let mut picks = Picks::new(rng.next_u64() as u32);
        let [b0, b1] = draw_build_pair(game, cfg, &mut picks, opts.mirror)?;
        let m_seed = picks.next() as u32;
        let m = game.maker.round_with([b0.side, b1.side], None, m_seed)?;
        let leg_seed = rng.next_u64();

        let mut battle = Set::of(&game.content, &m, m_seed).start();
        let mut samples = CollectedBatch::new();
        let mut agents = [opts.learner.clone(), opponent.clone()];
        let mut scratches = [s_learn.as_mut(), s_opp.as_mut()];
        agents.swap(0, seat);
        scratches.swap(0, seat);
        let result = play_round(
            &mut battle,
            game,
            cfg,
            agents,
            [seat == 0, seat == 1],
            if seat == 0 { leg_seed } else { leg_seed ^ 0x55AA_55AA },
            opts.delay,
            opts.k,
            opts.fight_sample_rate,
            opts.judged_cost,
            &mut obs,
            scratches,
            Some(&mut samples),
            g_idx as i8,
            None,
        );

        let current = (result, samples);
        let other = {
            let mut queue = work.lock().unwrap();
            let Some(other) = queue.waiting.remove(&idx) else {
                queue.waiting.insert(idx, current);
                continue;
            };
            other
        };
        let ((res0, mut b_leg0), (res1, mut b_leg1)) = if seat == 0 { (current, other) } else { (other, current) };
        batch.stats.rounds += 2;
        if res0.truncated || res1.truncated || res0.by_limit || res1.by_limit {
            if attempt < retries {
                work.lock().unwrap().enqueue(idx, attempt + 1);
            }
            batch.stats.truncated += ((res0.truncated || res0.by_limit) as usize) + ((res1.truncated || res1.by_limit) as usize);
            continue;
        }
        let out0 = b_leg0.outcome.first().copied().unwrap_or(res0.result[0] as f32);
        let out1 = b_leg1.outcome.first().copied().unwrap_or(res1.result[1] as f32);
        // Deal-neutral paired advantage: +1 won both legs, -1 lost both, 0 split (zero deal luck!).
        let paired_outcome = 0.5 * (out0 + out1);
        b_leg0.shard.fill(shard as u32);
        b_leg1.shard.fill(shard as u32);
        b_leg0.outcome.fill(paired_outcome);
        b_leg1.outcome.fill(paired_outcome);
        batch.leg_lengths.extend([b_leg0.n, b_leg1.n]);

        for res_learner in [res0.result[0], res1.result[1]] {
            batch.stats.completed += 1;
            if res_learner > 0 {
                batch.stats.seat0_wins += 1;
            } else if res_learner < 0 {
                batch.stats.seat1_wins += 1;
            } else {
                batch.stats.draws += 1;
            }
        }
        batch.stats.avg_fight_ticks += (res0.fight_ticks + res1.fight_ticks) as f64;
        batch.extend_from(b_leg0);
        batch.extend_from(b_leg1);
    }
    Ok(batch)
}

struct PendingSample {
    obs: Observation,
    phase: i8,
    legal_screen: [bool; spec::SCREEN_ACTIONS],
    pi_fight: [f32; spec::FIGHT_ACTIONS],
    pi_screen: [f32; spec::SCREEN_ACTIONS],
    opp_action: i8,
    search_value: f32,
    safe_fight_mask: u32,
    draw: search::FightDraw,
    fight_tick_idx: Option<usize>,
    own_hp_frac: f32,
    opp_hp_frac: f32,
}

struct RoundSummary {
    result: [i8; 2],
    by_limit: bool,
    truncated: bool,
    fight_ticks: u32,
    hp_lost: [u32; 2],
    memories: [MatchMemory; 2],
}

enum RuntimeSeat {
    Heuristic(heuristic::Fighter),
    Bot(Bot),
    Neural {
        net: Arc<Network>,
        knobs: SearchConfig,
        search_temp: f32,
        ring: search::FightHistory,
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
        screen_decisions: u16,
        refused_slots: u16,
        refused_forms: u8,
        button_effects: [ButtonEffect; SLOTS],
        buttons_probed: bool,
        last_screen_sent: Option<(CustomScreenChoice, u8, Option<nettai_content_api::FormHandle>, bool, u16)>,
        in_screen: bool,
        fight_ticks: u32,
        rng: SplitMix64,
        screen_override: Option<heuristic::Fighter>,
        fight_override: Option<heuristic::Fighter>,
    },
}

impl RuntimeSeat {
    fn from_spec(spec: SeatAgent, seed: u64, delay_override: Option<u16>) -> RuntimeSeat {
        match spec {
            SeatAgent::Heuristic(level) => RuntimeSeat::Heuristic(heuristic::Fighter::inline(level, seed).with_open_custom(false)),
            SeatAgent::Bot(kind) => RuntimeSeat::Bot(Bot::new(kind, seed)),
            SeatAgent::Neural { net, mut knobs, search_temp, screen_override, fight_override } => {
                if let Some(d) = delay_override {
                    knobs.delay = d;
                }
                RuntimeSeat::Neural {
                    net,
                    ring: search::FightHistory::new(knobs.delay, knobs.k),
                    knobs,
                    search_temp,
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
                    screen_decisions: 0,
                    refused_slots: 0,
                    refused_forms: 0,
                    button_effects: [ButtonEffect::None; SLOTS],
                    buttons_probed: false,
                    last_screen_sent: None,
                    in_screen: false,
                    fight_ticks: 0,
                    rng: SplitMix64::new(seed ^ 0x4B7B_21DA),
                    screen_override: screen_override.map(|lvl| heuristic::Fighter::inline(lvl, seed ^ 0x5C8E_1001).with_open_custom(false)),
                    fight_override: fight_override.map(|lvl| heuristic::Fighter::inline(lvl, seed ^ 0xF164_2002).with_open_custom(false)),
                }
            }
        }
    }
}

/// Recording state for a Heuristic seat (tracks its own delayed ring so the recorded
/// observation matches the exact delayed view that AiController sees in live play!).
struct HeuristicRecorder {
    delay: u16,
    k: u32,
    ring: search::FightHistory,
    my_inputs: [Keys; INPUT_RING],
    enemy_last_panel: Option<PanelPos>,
    enemy_stationary_ticks: u32,
    own_last_panel: Option<PanelPos>,
    own_stationary_ticks: u32,
    fight_ticks: u32,
    in_screen: bool,
    screen_decisions: u16,
    button_effects: [ButtonEffect; SLOTS],
    buttons_probed: bool,
    last_sel: u8,
}

impl HeuristicRecorder {
    fn new(delay: u16, k: u32) -> HeuristicRecorder {
        HeuristicRecorder {
            delay,
            k,
            ring: search::FightHistory::new(delay, k),
            my_inputs: [Keys::empty(); INPUT_RING],
            enemy_last_panel: None,
            enemy_stationary_ticks: 0,
            own_last_panel: None,
            own_stationary_ticks: 0,
            fight_ticks: 0,
            in_screen: false,
            screen_decisions: 0,
            button_effects: [ButtonEffect::None; SLOTS],
            buttons_probed: false,
            last_sel: 0,
        }
    }

    fn reset_fight(&mut self) {
        self.ring.clear();
        self.my_inputs = [Keys::empty(); INPUT_RING];
        self.fight_ticks = 0;
        self.enemy_last_panel = None;
        self.enemy_stationary_ticks = 0;
        self.own_last_panel = None;
        self.own_stationary_ticks = 0;
    }
}

fn hp_lead(b: &Battle) -> f32 {
    let frac = |side| sim::navi_hp(b, side) as f32 / sim::navi_max_hp(b, side).max(1) as f32;
    frac(0) - frac(1)
}

/// Lead at each tick plus discounted changes through its remaining horizon.
/// Subtract the decision's own initial lead separately, since multiple screen
/// decisions can share a first fight tick. One backward pass covers both seats.
fn discounted_leads(hp: &[f32]) -> Vec<f32> {
    const GAMMA: f64 = 0.992;
    let mut values = vec![0.0; hp.len()];
    let tail = GAMMA.powi(HP_DELTA_HORIZON as i32);
    let mut value = f64::from(hp.last().copied().unwrap_or_default());
    for i in (0..hp.len()).rev() {
        let lead = f64::from(hp[i]);
        value = lead + GAMMA * (value - lead);
        let end = i + HP_DELTA_HORIZON;
        if end < hp.len() {
            value -= tail * (f64::from(hp[end]) - f64::from(hp[end - 1]));
        }
        values[i] = value as f32;
    }
    values
}

#[allow(clippy::too_many_arguments)]
fn play_round(
    b: &mut Battle,
    game: &LoadedGame,
    cfg: &CollectorConfig,
    specs: [SeatAgent; 2],
    record: [bool; 2],
    seed: u64,
    delay_range: (u16, u16),
    k_default: u32,
    fight_sample_rate: f32,
    judged_cost: f32,
    obs_buf: &mut Observation,
    scratches: [Option<&mut Scratch>; 2],
    out_batch: Option<&mut CollectedBatch>,
    game_idx: i8,
    teacher: Option<heuristic::Level>,
) -> RoundSummary {
    play_round_with_memories(
        b, game, cfg, specs, record, seed, delay_range, k_default, fight_sample_rate, judged_cost, obs_buf, scratches, out_batch, game_idx, teacher,
        [MatchMemory::default(), MatchMemory::default()],
    )
}

#[allow(clippy::too_many_arguments)]
fn play_round_with_memories(
    b: &mut Battle,
    game: &LoadedGame,
    cfg: &CollectorConfig,
    specs: [SeatAgent; 2],
    record: [bool; 2],
    seed: u64,
    delay_range: (u16, u16),
    k_default: u32,
    fight_sample_rate: f32,
    judged_cost: f32,
    obs_buf: &mut Observation,
    mut scratches: [Option<&mut Scratch>; 2],
    mut out_batch: Option<&mut CollectedBatch>,
    game_idx: i8,
    teacher: Option<heuristic::Level>,
    mut memories: [MatchMemory; 2],
) -> RoundSummary {
    let mut rng = SplitMix64::new(seed);
    let draw_delay = |rng: &mut SplitMix64| -> u16 {
        let span = (delay_range.1.saturating_sub(delay_range.0) as u64) + 1;
        delay_range.0 + (rng.next_u64() % span) as u16
    };
    let delays = [draw_delay(&mut rng), draw_delay(&mut rng)];
    let mut seats = [
        RuntimeSeat::from_spec(specs[0].clone(), rng.next_u64(), if out_batch.is_some() { Some(delays[0]) } else { None }),
        RuntimeSeat::from_spec(specs[1].clone(), rng.next_u64(), if out_batch.is_some() { Some(delays[1]) } else { None }),
    ];
    let mut h_rec = [HeuristicRecorder::new(delays[0], k_default), HeuristicRecorder::new(delays[1], k_default)];
    let mut shadow_teacher: [Option<heuristic::Fighter>; 2] = [
        teacher.filter(|_| record[0] && matches!(specs[0], SeatAgent::Neural { .. })).map(|lvl| heuristic::Fighter::inline(lvl, rng.next_u64()).with_open_custom(false)),
        teacher.filter(|_| record[1] && matches!(specs[1], SeatAgent::Neural { .. })).map(|lvl| heuristic::Fighter::inline(lvl, rng.next_u64()).with_open_custom(false)),
    ];
    let mut shadow_screen_diverged = [false; 2];
    let mut pending_switch_to: [Option<u8>; 2] = [None; 2];
    let mut pending_mic: [u8; 2] = [0; 2];
    let mut switched_this_screen = [false; 2];

    let mut attack_log = AttackHistory::default();
    let mut opener_at: Option<u32> = None;
    let mut opener_side: usize = 0;
    let mut fight_ticks = 0u32;
    let mut screen_ticks = 0u32;
    let mut total_ticks = 0u32;
    let max_total = cfg.max_fight_ticks * 4 + MAX_SCREEN_TICKS * 4;

    // At round creation the two navi objects may not yet exist.
    let mut init_hp = None;
    let mut hp_timeline = Vec::new();
    let mut pending: [Vec<PendingSample>; 2] = [Vec::new(), Vec::new()];

    let mut result = [0i8; 2];
    let mut truncated = false;
    let mut by_judge = false;
    let mut by_limit = false;

    loop {
        if let Some(nettai_battle::RoundEnd::Error(_)) = b.round_end() {
            truncated = true;
            break;
        }
        if b.round.mode == mode::FIGHTING && matches!(b.fight.state, fight::WIN | fight::LOSE | fight::DRAW) {
            let local = b.round.local_side as usize & 1;
            match b.fight.state {
                fight::WIN => (result[local], result[local ^ 1]) = (1, -1),
                fight::LOSE => (result[local], result[local ^ 1]) = (-1, 1),
                _ => {}
            }
            by_judge = b.round.time_up != 0;
            break;
        }
        if fight_ticks > cfg.max_fight_ticks {
            by_limit = true;
            break;
        }
        if screen_ticks > MAX_SCREEN_TICKS || total_ticks > max_total {
            truncated = true;
            break;
        }

        let in_custom = b.round.mode == mode::CUSTOM;
        let fighting = sim::fight_runs(b);
        if init_hp.is_none() && (in_custom || fighting) {
            let opening = [sim::navi_hp(b, 0) as u32, sim::navi_hp(b, 1) as u32];
            if !opening.contains(&0) {
                init_hp = Some(opening);
            }
        }

        if in_custom {
            screen_ticks += 1;
            opener_at = None;
        } else {
            screen_ticks = 0;
            if fighting && !b.is_dimmed() {
                fight_ticks += 1;
                if out_batch.is_some() {
                    hp_timeline.push(hp_lead(b));
                }
            }
        }

        // Custom-screen opener (shared randomized opener, like env.rs).
        let mut opener_l = [false; 2];
        if sim::may_open(b) {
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
        let mut fight_keys_raw = [Keys::empty(); 2];
        let mut fight_recorded_this_tick: [Option<PendingSample>; 2] = [None, None];

        for side in 0..2usize {
            let s_u8 = side as u8;
            let want_rec = out_batch.is_some() && record[side];
            match &mut seats[side] {
                RuntimeSeat::Bot(bot) => {
                    if in_custom {
                        if let Some(screen) = b.custom.sides[side].screen.as_ref().filter(|s| s.phase == Phase::Choosing) {
                            let choice = if screen.selected == 0 {
                                screen
                                    .slots
                                    .iter()
                                    .enumerate()
                                    .find(|(_, sl)| matches!(sl.kind, SlotKind::Chip { .. }) && sl.state == SlotState::Selectable)
                                    .map(|(i, _)| CustomScreenChoice::Pick(i as u8))
                                    .unwrap_or(CustomScreenChoice::Ok)
                            } else {
                                CustomScreenChoice::Ok
                            };
                            ticks[side] = PlayerTick::default().with_choice(Some(choice));
                        }
                    } else if fighting {
                        let mut k = bot.fight(b, s_u8);
                        fight_keys_raw[side] = k;
                        if opener_l[side] {
                            k.insert(Keys::L);
                        }
                        ticks[side] = PlayerTick::buttons(k);
                    }
                }
                RuntimeSeat::Heuristic(fighter) => {
                    let hr = &mut h_rec[side];
                    if want_rec {
                        hr.ring.banner(b, s_u8, &rng, attack_log, memories[side]);
                    }
                    if in_custom {
                        if !hr.in_screen {
                            hr.reset_fight();
                            memories[side].clear_turn_temporal();
                            hr.in_screen = true;
                            hr.screen_decisions = 0;
                            hr.buttons_probed = false;
                            hr.last_sel = 0;
                        }
                        let screen_info = b.custom.sides[side].screen.filter(|s| s.phase == Phase::Choosing);
                        if let Some(screen) = screen_info {
                            if !hr.buttons_probed || screen.selected != hr.last_sel {
                                hr.button_effects = probe_custom_screen_buttons(b, s_u8);
                                hr.buttons_probed = true;
                                hr.last_sel = screen.selected;
                            }
                            let choice = fighter.screen_tick(b, s_u8);
                            if want_rec
                                && let Some(ch) = choice
                                && let Some(a_idx) = custom_screen_choice_to_action(ch, &screen)
                            {
                                let legal = legal_custom_screen_actions(b, s_u8, 0, 0, false);
                                if legal[a_idx] {
                                    let extra = ObservationExtras {
                                        delay: hr.delay,
                                        log: attack_log,
                                        screen_decisions: hr.screen_decisions,
                                        button_effects: hr.button_effects,
                                        enemy_stationary_ticks: hr.enemy_stationary_ticks,
                                        memory: memories[side],
                                        ..ObservationExtras::default()
                                    };
                                    let mut rec_obs = Observation::new();
                                    observe::encode(b, s_u8, &game.names, &extra, &mut rec_obs);
                                    let mut pi_s = [0.0f32; spec::SCREEN_ACTIONS];
                                    pi_s[a_idx] = 1.0;
                                    let own_hp = sim::navi_hp(b, s_u8) as f32 / sim::navi_max_hp(b, s_u8).max(1) as f32;
                                    let opp_hp = sim::navi_hp(b, s_u8 ^ 1) as f32 / sim::navi_max_hp(b, s_u8 ^ 1).max(1) as f32;
                                    pending[side].push(PendingSample {
                                        obs: rec_obs,
                                        phase: 2,
                                        legal_screen: legal,
                                        pi_fight: [0.0; spec::FIGHT_ACTIONS],
                                        pi_screen: pi_s,
                                        opp_action: -1,
                                        search_value: f32::NAN,
                                        safe_fight_mask: 0,
                                        draw: search::FightDraw::default(),
                                        fight_tick_idx: Some(hp_timeline.len()),
                                        own_hp_frac: own_hp,
                                        opp_hp_frac: opp_hp,
                                    });
                                }
                            }
                            hr.screen_decisions = hr.screen_decisions.saturating_add(1);
                            ticks[side] = PlayerTick::default().with_choice(choice);
                        }
                    } else {
                        hr.in_screen = false;
                        let mut k = fighter.fight_tick(b, s_u8);
                        fight_keys_raw[side] = k & !(Keys::L | Keys::R);
                        if fighting {
                            if !b.is_dimmed() {
                                let op = sim::navi_panel(b, s_u8);
                                match (op, hr.own_last_panel) {
                                    (Some(cur), Some(prev)) if cur == prev => hr.own_stationary_ticks = hr.own_stationary_ticks.saturating_add(1),
                                    (Some(cur), _) => {
                                        hr.own_last_panel = Some(cur);
                                        hr.own_stationary_ticks = 0;
                                    }
                                    (None, _) => {}
                                }
                            }
                            let ft = hr.fight_ticks;
                            if want_rec {
                                hr.ring.record(ft, b, attack_log, memories[side]);
                            }
                            if want_rec && ft.is_multiple_of(hr.k) && !b.is_dimmed() {
                                let u = ((rng.next_u64() >> 11) as f64 / ((1u64 << 53) as f64)) as f32;
                                if u < fight_sample_rate
                                    && let Some((snap_tick, snap, log0, mem0)) = hr.ring.take(ft)
                                {
                                    let ep = if snap.sees(s_u8, s_u8 ^ 1) { sim::enemy_seen_panel(&snap, s_u8) } else { None };
                                    match (ep, hr.enemy_last_panel) {
                                        (Some(cur), Some(prev)) if cur == prev => hr.enemy_stationary_ticks = hr.enemy_stationary_ticks.saturating_add(hr.k),
                                        (Some(cur), _) => {
                                            hr.enemy_last_panel = Some(cur);
                                            hr.enemy_stationary_ticks = 0;
                                        }
                                        (None, _) => hr.enemy_stationary_ticks = hr.enemy_stationary_ticks.saturating_add(hr.k),
                                    }
                                    let mut sim_b = sim::sanitize_battle(&snap, s_u8, rng.next_u64());
                                    let opp_hold = sim::opp_visible_hold(&sim_b, s_u8);
                                    let mut sim_log = log0;
                                    for t in snap_tick..ft {
                                        let mut press = [Keys::empty(); 2];
                                        press[side] = hr.my_inputs[(t as usize) % INPUT_RING];
                                        press[side ^ 1] = opp_hold;
                                        if !sim::step_battle(&mut sim_b, press) {
                                            break;
                                        }
                                        sim_log.push(&sim_b);
                                        if !sim::fight_runs(&sim_b) {
                                            break;
                                        }
                                    }
                                    let extra = ObservationExtras {
                                        delay: hr.delay,
                                        log: sim_log,
                                        enemy_stationary_ticks: hr.enemy_stationary_ticks,
                                        own_stationary_ticks: hr.own_stationary_ticks,
                                        memory: mem0,
                                        ..ObservationExtras::default()
                                    };
                                    let mut rec_obs = Observation::new();
                                    observe::encode(&sim_b, s_u8, &game.names, &extra, &mut rec_obs);
                                    let a_idx = act::fight_action(fight_keys_raw[side]) as usize;
                                    let mut pi_f = [0.0f32; spec::FIGHT_ACTIONS];
                                    pi_f[a_idx] = 1.0;
                                    let own_hp = sim::navi_hp(b, s_u8) as f32 / sim::navi_max_hp(b, s_u8) as f32;
                                    let opp_hp = sim::navi_hp(b, s_u8 ^ 1) as f32 / sim::navi_max_hp(b, s_u8 ^ 1) as f32;
                                    fight_recorded_this_tick[side] = Some(PendingSample {
                                        obs: rec_obs,
                                        phase: 1,
                                        legal_screen: [false; spec::SCREEN_ACTIONS],
                                        pi_fight: pi_f,
                                        pi_screen: [0.0; spec::SCREEN_ACTIONS],
                                        opp_action: -1,
                                        search_value: f32::NAN,
                                        safe_fight_mask: 0,
                                        draw: search::FightDraw::default(),
                                        fight_tick_idx: Some(hp_timeline.len().saturating_sub(1)),
                                        own_hp_frac: own_hp,
                                        opp_hp_frac: opp_hp,
                                    });
                                }
                            }
                            hr.my_inputs[(ft as usize) % INPUT_RING] = fight_keys_raw[side];
                            hr.fight_ticks = hr.fight_ticks.wrapping_add(1);
                        }
                        if opener_l[side] {
                            k.insert(Keys::L);
                        }
                        ticks[side] = PlayerTick::buttons(k);
                    }
                }
                RuntimeSeat::Neural {
                    net,
                    knobs,
                    search_temp,
                    ring,
                    my_inputs,
                    held_first,
                    held_after,
                    held_first_ticks,
                    decision_age,
                    cmd_queue,
                    cmd_dimmed_only,
                    enemy_last_panel,
                    enemy_stationary_ticks,
                    own_last_panel,
                    own_stationary_ticks,
                    protocol_cache,
                    screen_decisions,
                    refused_slots,
                    refused_forms,
                    button_effects,
                    buttons_probed,
                    last_screen_sent,
                    in_screen,
                    fight_ticks: ft,
                    rng: srng,
                    screen_override,
                    fight_override,
                } => {
                    let scratch = scratches[side].as_deref_mut().expect("network scratch");
                    ring.banner(b, s_u8, srng, attack_log, memories[side]);
                    if in_custom {
                        if let Some(hf) = fight_override.as_mut() {
                            hf.notify_screen();
                        }
                        if let Some(hf) = screen_override.as_mut() {
                            if !*in_screen {
                                ring.clear();
                                *my_inputs = [Keys::empty(); INPUT_RING];
                                *ft = 0;
                                *held_first = Keys::empty();
                                *held_after = Keys::empty();
                                *held_first_ticks = 0;
                                *decision_age = 0;
                                cmd_queue.clear();
                                *cmd_dimmed_only = false;
                                *enemy_last_panel = None;
                                *enemy_stationary_ticks = 0;
                                *own_last_panel = None;
                                *own_stationary_ticks = 0;
                                memories[side].clear_turn_temporal();
                                *in_screen = true;
                            }
                            ticks[side] = PlayerTick::default().with_choice(hf.screen_tick(b, s_u8));
                            continue;
                        }
                        if !*in_screen {
                            ring.clear();
                            *my_inputs = [Keys::empty(); INPUT_RING];
                            *ft = 0;
                            *held_first = Keys::empty();
                            *held_after = Keys::empty();
                            *held_first_ticks = 0;
                            *decision_age = 0;
                            cmd_queue.clear();
                            *cmd_dimmed_only = false;
                            *enemy_last_panel = None;
                            *enemy_stationary_ticks = 0;
                            *own_last_panel = None;
                            *own_stationary_ticks = 0;
                            memories[side].clear_turn_temporal();
                            *in_screen = true;
                            *screen_decisions = 0;
                            *refused_slots = 0;
                            *refused_forms = 0;
                            *button_effects = [ButtonEffect::None; SLOTS];
                            *buttons_probed = false;
                            *last_screen_sent = None;
                            shadow_screen_diverged[side] = false;
                            switched_this_screen[side] = false;
                            pending_switch_to[side] = None;
                            pending_mic[side] = 0;
                        }
                        if let Some(screen) = b.custom.sides[side].screen.as_ref().filter(|s| s.phase == Phase::Choosing) {
                            let cur_att = screen
                                .slots
                                .iter()
                                .enumerate()
                                .fold(0u16, |m, (i, sl)| if sl.attached.is_some() { m | (1 << i) } else { m });
                            if let Some((prev, sel0, form0, trade0, att0)) = last_screen_sent.take()
                                && screen.selected == sel0
                                && screen.form == form0
                                && screen.trade.is_some() == trade0
                                && cur_att == att0
                            {
                                match prev {
                                    CustomScreenChoice::Pick(sl) | CustomScreenChoice::Press(sl) if (sl as usize) < SLOTS => *refused_slots |= 1 << sl,
                                    CustomScreenChoice::ChooseForm(k) if (k as usize) < FORM_LIST_ENTRIES => *refused_forms |= 1 << k,
                                    _ => {}
                                }
                            } else {
                                *buttons_probed = false;
                            }
                            if !*buttons_probed {
                                *button_effects = probe_custom_screen_buttons(b, s_u8);
                                *buttons_probed = true;
                            }
                            let only_ok = *screen_decisions >= SearchConfig::screen_decisions_of(net);
                            let extra = ObservationExtras {
                                delay: knobs.delay,
                                log: attack_log,
                                refused_slots: *refused_slots,
                                refused_forms: *refused_forms,
                                screen_decisions: *screen_decisions,
                                only_ok,
                                button_effects: *button_effects,
                                enemy_stationary_ticks: *enemy_stationary_ticks,
                                own_stationary_ticks: *own_stationary_ticks,
                                memory: memories[side],
                                parallel_custom_screen_sim: false,
                                switched_this_screen: switched_this_screen[side],
                            };
                            let legal = legal_custom_screen_actions(b, s_u8, *refused_slots, *refused_forms, only_ok);
                            let mut rec_obs = if want_rec {
                                let mut ro = Observation::new();
                                observe::encode(b, s_u8, &game.names, &extra, &mut ro);
                                Some(ro)
                            } else {
                                None
                            };
                            if let Some(dec) = search::decide_custom_screen(
                                b,
                                s_u8,
                                &extra,
                                knobs,
                                *search_temp,
                                srng.next_u64(),
                                &game.names,
                                net,
                                obs_buf,
                                scratch,
                            ) {
                                // Shadow DAgger teacher on custom screen: label up to and including the
                                // first divergence point on each screen visit so planner queues never go stale.
                                let teacher_screen = if let Some(tf) = &mut shadow_teacher[side] {
                                    if !shadow_screen_diverged[side] {
                                        let tc = tf.screen_tick(b, s_u8);
                                        if tc != Some(dec.choice) {
                                            shadow_screen_diverged[side] = true;
                                        }
                                        tc.and_then(|c| custom_screen_choice_to_action(c, screen)).filter(|&a| legal[a])
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                };
                                if let Some(ro) = rec_obs.take() {
                                    let own_hp = sim::navi_hp(b, s_u8) as f32 / sim::navi_max_hp(b, s_u8).max(1) as f32;
                                    let opp_hp = sim::navi_hp(b, s_u8 ^ 1) as f32 / sim::navi_max_hp(b, s_u8 ^ 1).max(1) as f32;
                                    if shadow_teacher[side].is_some() {
                                        if let Some(ta) = teacher_screen {
                                            let mut pi_screen = [0.0f32; spec::SCREEN_ACTIONS];
                                            pi_screen[ta] = 1.0;
                                            pending[side].push(PendingSample {
                                                obs: ro,
                                                phase: 2,
                                                legal_screen: legal,
                                                pi_fight: [0.0; spec::FIGHT_ACTIONS],
                                                pi_screen,
                                                opp_action: -1,
                                                search_value: f32::NAN,
                                                safe_fight_mask: 0,
                                                draw: search::FightDraw::default(),
                                        fight_tick_idx: Some(hp_timeline.len()),
                                                own_hp_frac: own_hp,
                                                opp_hp_frac: opp_hp,
                                            });
                                        }
                                    } else {
                                        let top_pi = dec
                                            .pi_search
                                            .iter()
                                            .enumerate()
                                            .max_by(|(_, a), (_, b)| a.total_cmp(b))
                                            .map(|(i, _)| i)
                                            .unwrap_or(dec.action);
                                        let pi_screen = if dec.action != top_pi {
                                            let mut oh = [0.0f32; spec::SCREEN_ACTIONS];
                                            oh[dec.action] = 1.0;
                                            oh
                                        } else {
                                            dec.pi_search
                                        };
                                        pending[side].push(PendingSample {
                                            obs: ro,
                                            phase: 2,
                                            legal_screen: legal,
                                            pi_fight: [0.0; spec::FIGHT_ACTIONS],
                                            pi_screen,
                                            opp_action: -1,
                                            search_value: dec.v_search,
                                            safe_fight_mask: 0,
                                            draw: search::FightDraw::default(),
                                        fight_tick_idx: Some(hp_timeline.len()),
                                            own_hp_frac: own_hp,
                                            opp_hp_frac: opp_hp,
                                        });
                                    }
                                }
                                *screen_decisions = screen_decisions.saturating_add(1);
                                if let Some(slot) = dec.switch_to {
                                    switched_this_screen[side] = true;
                                    let mut tk = PlayerTick::default();
                                    tk.switch_to = Some(slot);
                                    ticks[side] = tk;
                                } else {
                                    *last_screen_sent = Some((dec.choice, screen.selected, screen.form, screen.trade.is_some(), cur_att));
                                    ticks[side] = PlayerTick::default().with_choice(Some(dec.choice));
                                }
                            }
                        }
                    } else {
                        *in_screen = false;
                        if let Some(hf) = screen_override.as_mut() {
                            hf.notify_fight();
                        }
                        if let Some(hf) = fight_override.as_mut() {
                            if fighting {
                                let mut k = hf.fight_tick(b, s_u8);
                                fight_keys_raw[side] = k & !(Keys::L | Keys::R);
                                if opener_l[side] {
                                    k.insert(Keys::L);
                                }
                                ticks[side] = PlayerTick::buttons(k);
                            }
                            continue;
                        }
                        let teacher_fight_keys = shadow_teacher[side].as_mut().map(|tf| tf.fight_tick(b, s_u8) & !(Keys::L | Keys::R));
                        if fighting {
                            if !b.is_dimmed() {
                                let op = sim::navi_panel(b, s_u8);
                                match (op, *own_last_panel) {
                                    (Some(cur), Some(prev)) if cur == prev => *own_stationary_ticks = own_stationary_ticks.saturating_add(1),
                                    (Some(cur), _) => {
                                        *own_last_panel = Some(cur);
                                        *own_stationary_ticks = 0;
                                    }
                                    (None, _) => {}
                                }
                            }
                            let cur_ft = *ft;
                            let k = knobs.k;
                            ring.record(cur_ft, b, attack_log, memories[side]);
                            if !cmd_queue.is_empty() {
                                let flinched = sim::navi_ref(b, s_u8)
                                    .and_then(|nr| b.objects.get(nr).actor)
                                    .is_some_and(|a| b.actors.get(a).navi_action == nettai_battle::kinds::player::NaviAction::Flinch);
                                if (*cmd_dimmed_only && !b.is_dimmed()) || (!*cmd_dimmed_only && (b.is_dimmed() || flinched)) {
                                    cmd_queue.clear();
                                }
                            }
                            if cmd_queue.is_empty() && cur_ft.is_multiple_of(k)
                                && let Some((snap_tick, snap, log0, mem0)) = ring.take(cur_ft)
                            {
                                let ep = if snap.sees(s_u8, s_u8 ^ 1) { sim::enemy_seen_panel(&snap, s_u8) } else { None };
                                match (ep, *enemy_last_panel) {
                                    (Some(cur), Some(prev)) if cur == prev => *enemy_stationary_ticks = enemy_stationary_ticks.saturating_add(k),
                                    (Some(cur), _) => {
                                        *enemy_last_panel = Some(cur);
                                        *enemy_stationary_ticks = 0;
                                    }
                                    (None, _) => *enemy_stationary_ticks = enemy_stationary_ticks.saturating_add(k),
                                }
                                let mut past_inputs = Vec::with_capacity(cur_ft.saturating_sub(snap_tick) as usize);
                                for t in snap_tick..cur_ft {
                                    past_inputs.push(my_inputs[(t as usize) % INPUT_RING]);
                                }
                                let luck = srng.next_u64();
                                // Build the exact root obs if recording this fight decision.
                                let record_now = want_rec && !b.is_dimmed() && (((srng.next_u64() >> 11) as f64 / ((1u64 << 53) as f64)) as f32) < fight_sample_rate;
                                let mut rec_obs = record_now.then(Observation::new);
                                let ctx = FightContext {
                                    snap,
                                    side: s_u8,
                                    past_inputs,
                                    luck,
                                    knobs: knobs.clone(),
                                    attack_log: log0,
                                    enemy_stationary_ticks: *enemy_stationary_ticks,
                                    own_stationary_ticks: *own_stationary_ticks,
                                    memory: mem0,
                                    protocol_cache: protocol_cache.clone(),
                                    search_temp: *search_temp,
                                    telemetry: None,
                                };
                                let mut draw = search::FightDraw::default();
                                let dec = search::decide_fight_recording(
                                    ctx, &game.names, net, obs_buf, scratch, rec_obs.as_mut(),
                                    (record_now && teacher_fight_keys.is_none()).then_some(&mut draw),
                                );
                                *held_first = dec.first;
                                *held_after = dec.after;
                                *held_first_ticks = dec.first_ticks;
                                *decision_age = 0;
                                pending_switch_to[side] = dec.switch_to;
                                pending_mic[side] = dec.mic;
                                if !dec.cmd_queue.is_empty() {
                                    *cmd_queue = dec.cmd_queue;
                                    *cmd_dimmed_only = dec.cmd_dimmed_only;
                                }
                                *protocol_cache = dec.protocol_cache;
                                if let Some(ro) = rec_obs {
                                    let own_hp = sim::navi_hp(b, s_u8) as f32 / sim::navi_max_hp(b, s_u8) as f32;
                                    let opp_hp = sim::navi_hp(b, s_u8 ^ 1) as f32 / sim::navi_max_hp(b, s_u8 ^ 1) as f32;
                                    let (pi_fight, sv) = if let Some(tk) = teacher_fight_keys {
                                        let mut oh = [0.0f32; spec::FIGHT_ACTIONS];
                                        oh[act::fight_action(tk) as usize] = 1.0;
                                        (oh, f32::NAN)
                                    } else {
                                        let top_pi = dec
                                            .pi_search
                                            .iter()
                                            .enumerate()
                                            .max_by(|(_, a), (_, b)| a.total_cmp(b))
                                            .map(|(i, _)| i)
                                            .unwrap_or(dec.action);
                                        let pf = if dec.action != top_pi {
                                            let mut oh = [0.0f32; spec::FIGHT_ACTIONS];
                                            oh[dec.action] = 1.0;
                                            oh
                                        } else {
                                            dec.pi_search
                                        };
                                        (pf, dec.v_search)
                                    };
                                    fight_recorded_this_tick[side] = Some(PendingSample {
                                        obs: ro,
                                        phase: 1,
                                        legal_screen: [false; spec::SCREEN_ACTIONS],
                                        pi_fight,
                                        pi_screen: [0.0; spec::SCREEN_ACTIONS],
                                        opp_action: -1,
                                        search_value: sv,
                                        draw,
                                        safe_fight_mask: if teacher_fight_keys.is_some() { 0 } else { dec.onpolicy_safe_mask },
                                        fight_tick_idx: Some(hp_timeline.len().saturating_sub(1)),
                                        own_hp_frac: own_hp,
                                        opp_hp_frac: opp_hp,
                                    });
                                }
                            }
                            let mut out = if !cmd_queue.is_empty() {
                                let keys = cmd_queue[0].0;
                                if cmd_queue[0].1 <= 1 {
                                    cmd_queue.remove(0);
                                } else {
                                    cmd_queue[0].1 -= 1;
                                }
                                keys
                            } else if *decision_age < *held_first_ticks as u32 {
                                *held_first
                            } else {
                                *held_after
                            };
                            fight_keys_raw[side] = out & !(Keys::L | Keys::R);
                            my_inputs[(cur_ft as usize) % INPUT_RING] = fight_keys_raw[side];
                            if let Some(tf) = &mut shadow_teacher[side] {
                                tf.override_last_fight_input(fight_keys_raw[side]);
                            }
                            *decision_age = decision_age.saturating_add(1);
                            *ft = ft.wrapping_add(1);
                            if opener_l[side] {
                                out.insert(Keys::L);
                            }
                            let mut tk = PlayerTick::buttons(out);
                            tk.switch_to = pending_switch_to[side].take();
                            tk.mic = std::mem::take(&mut pending_mic[side]);
                            ticks[side] = tk;
                        }
                    }
                }
            }
        }

        // Fill realized opponent fight action onto any fight sample recorded this tick!
        for side in 0..2usize {
            if let Some(mut sample) = fight_recorded_this_tick[side].take() {
                sample.opp_action = act::fight_action(fight_keys_raw[side ^ 1]) as i8;
                pending[side].push(sample);
            }
        }

        if !sim::step_ticks(b, ticks) {
            truncated = true;
            break;
        }
        // A finishing hit can end the fight (including during a freeze)
        // before there is another active tick to record the resulting HP.
        if out_batch.is_some() && fighting && b.is_battle_over() {
            hp_timeline.push(hp_lead(b));
        }
        attack_log.push(b);
        memories[0].push(b, 0);
        memories[1].push(b, 1);
        total_ticks += 1;
    }

    let end_hp = [sim::navi_hp(b, 0) as u32, sim::navi_hp(b, 1) as u32];
    let init_hp = init_hp.unwrap_or(end_hp);
    let hp_lost = [init_hp[0].saturating_sub(end_hp[0]), init_hp[1].saturating_sub(end_hp[1])];

    // Commit completed round's samples with backfilled outcome and discounted HP delta.
    if !truncated
        && let Some(batch) = out_batch.as_mut()
    {
        let values = discounted_leads(&hp_timeline);
        for side in 0..2usize {
            let outcome = if by_limit {
                -1.0
            } else {
                let raw = result[side] as f32;
                if by_judge && raw >= 0.0 { raw - judged_cost } else { raw }
            };
            for rec in &pending[side] {
                // Exact exponentially discounted future HP-fraction return over the next 300 fight ticks
                // (gamma = 0.992/tick, half-life ~1.4s): pure RL game-score return (zero heuristics) with
                // ~100x lower variance than raw end-of-round outcome, teaching V(leaf) to close distance
                // for melee/swords, dodge slow attacks, conserve chips, and value buffs/panels/forms.
                let hp_delta = if let Some(ti) = rec.fight_tick_idx {
                    let start = if rec.phase == 2 { ti } else { ti + 1 };
                    values.get(start).map_or(0.0, |&lead| {
                        let forward = if side == 0 { lead } else { -lead };
                        forward - (rec.own_hp_frac - rec.opp_hp_frac)
                    })
                } else {
                    f32::NAN
                };
                if rec.phase == 1 {
                    batch.stats.fight_decisions += 1;
                } else {
                    batch.stats.screen_decisions += 1;
                }
                batch.push_sample(&rec.obs, rec, outcome, hp_delta, game_idx);
            }
        }
    }

    RoundSummary { result, by_limit, truncated, fight_ticks, hp_lost, memories }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::content;

    #[test]
    fn duel_limits_are_not_draws_and_batched_seeds_match_individual_runs() {
        let cfg = CollectorConfig {
            games: vec!["exe6".into()],
            threads: 2,
            max_fight_ticks: 1,
            ..CollectorConfig::default()
        };
        let mut pool = Collector::with_contents(cfg, vec![("exe6".into(), content("exe6"))]).unwrap();
        let a = SeatAgent::Bot(BotKind::Shooter);
        let b = SeatAgent::Bot(BotKind::Masher);
        let seeds = [17421, 7818];
        let brief = pool.duel_seeds(1, a.clone(), b.clone(), &seeds, true).unwrap();
        assert_eq!(brief[0].truncated, 4);
        assert_eq!(brief[0].a_wins + brief[0].b_wins + brief[0].draws, 0);

        // Training can opt into a bounded redraw. Even after exhausting
        // the retries neither leg of an incomplete pair is returned.
        let opts = PairedSelfPlayOpts {
            deals: 1,
            learner: a.clone(),
            opponent: b.clone(),
            seed: seeds[0],
            delay: (8, 8),
            k: 4,
            fight_sample_rate: 1.0,
            judged_cost: 0.0,
            mirror: true,
        };
        let failed = pool.collect_paired_league(opts.clone(), &[], 2).unwrap();
        assert_eq!(failed.stats.rounds, 6);
        assert_eq!(failed.stats.truncated, 6);
        assert_eq!(failed.stats.completed, 0);
        assert_eq!(failed.n, 0);
        assert!(failed.leg_lengths.is_empty());

        pool.cfg.max_fight_ticks = 72_000;
        // Bots don't record decisions, but a completed pair still has two legs.
        let paired = pool.collect_paired_selfplay(opts).unwrap();
        assert_eq!(paired.leg_lengths, [0, 0]);
        let run = |seeds: &[u64]| pool.duel_seeds(1, a.clone(), b.clone(), seeds, true).unwrap().remove(0);
        let both = run(&seeds);
        let first = run(&seeds[..1]);
        let second = run(&seeds[1..]);
        let groups = pool.duel_groups(1, a.clone(), b.clone(), &[(&seeds, false), (&seeds[..1], true)], true).unwrap();
        assert_eq!(groups[0], [both.clone()]);
        assert_eq!(groups[1], pool.duel(1, b.clone(), a.clone(), seeds[0], true).unwrap());
        assert!(pool.duel_groups(1, a.clone(), b.clone(), &[(&[], false)], true).is_err());
        assert_eq!(both.truncated + first.truncated + second.truncated, 0);
        assert_eq!(both.a_wins, first.a_wins + second.a_wins);
        assert_eq!(both.b_wins, first.b_wins + second.b_wins);
        assert_eq!(both.a_hp_dealt, first.a_hp_dealt + second.a_hp_dealt);
        assert_eq!(both.b_hp_dealt, first.b_hp_dealt + second.b_hp_dealt);
        assert!(both.a_hp_dealt + both.b_hp_dealt > 0.0);
        assert_eq!(both.avg_fight_ticks, (first.avg_fight_ticks + second.avg_fight_ticks) / 2.0);
    }

    #[test]
    fn discounted_hp_matches_each_window_including_a_finishing_hit() {
        assert!(discounted_leads(&[]).is_empty());
        let mut hp: Vec<_> = (0..720).map(|i| (i % 29) as f32 / 100.0).collect();
        hp.push(0.71);
        let values = discounted_leads(&hp);
        for (i, &value) in values.iter().enumerate() {
            let mut expected = hp[i];
            let mut weight = 1.0;
            for pair in hp[i..].windows(2).take(HP_DELTA_HORIZON - 1) {
                weight *= 0.992;
                expected += weight * (pair[1] - pair[0]);
            }
            assert!((value - expected).abs() < 1e-6, "tick {i}: {value} vs {expected}");
        }
        assert_eq!(values.last(), hp.last());
    }

    #[test]
    fn opening_uses_the_banner_until_fight_observations_are_old_enough() {
        let game = content("exe6");
        let maker = Maker::new(&game).unwrap();
        let side = maker.default_build().unwrap();
        let m = maker.round_with([side.clone(), side], None, 7).unwrap();
        let mut b = Set::of(&game, &m, 7).start();
        let ok = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
        let mut ring = search::FightHistory::new(8, 4);
        let log = AttackHistory::default();
        let memory = MatchMemory::default();
        let rng = SplitMix64::new(17);
        for _ in 0..1200 {
            if sim::fight_runs(&b) {
                break;
            }
            ring.banner(&b, 0, &rng, log, memory);
            assert!(sim::step_ticks(&mut b, [ok, ok]));
        }
        assert!(sim::fight_runs(&b));
        let other = b.player(1).unwrap();
        let original = b.objects.get(other).hp;
        for t in 0..=12 {
            b.objects.get_mut(other).hp = original - 1 - t as u16;
            ring.record(t, &b, log, memory);
            if t.is_multiple_of(4) {
                let (start, snapshot, _, _) = ring.take(t).expect("banner or delayed fight frame");
                assert_eq!(start, t.saturating_sub(8));
                let expected = if t < 8 { original } else { original - 1 - start as u16 };
                assert_eq!(sim::navi_hp(&snapshot, 1), expected);
            }
        }
        ring.clear();
        ring.record(0, &b, log, memory);
        assert!(ring.take(0).is_none());
        assert!(ring.take(4).is_none());
        assert!(ring.take(12).is_none());
        assert!(ring.take(8).is_some());
        assert!(ring.take(8).is_none());

        for dimmed in [false, true] {
            b.round.flags.set(nettai_battle::battle::BattleFlags::DIMMED, dimmed);
            b.inputs[1].update(Keys::A);
            let a = b.objects.get(other).actor.unwrap();
            b.actors.get_mut(a).pad.update(Keys::B);
            b.actors.get_mut(a).dimmed_pad.update(Keys::A);
            b.hands[1].ids[0] = Some(nettai_content_api::ChipHandle(1));
            let safe = sim::sanitize_battle(&b, 0, 42);
            assert!(safe.hands[1].ids.iter().all(Option::is_none));
            assert!(safe.inputs[1].held.is_empty());
            assert!(safe.actors.get(a).pad.held.is_empty());
            assert!(safe.actors.get(a).dimmed_pad.held.is_empty());
        }
    }

    #[test]
    fn screen_preview_waits_for_our_form_and_hides_opponent_choice() {
        let game = content("exe6");
        let maker = Maker::new(&game).unwrap();
        let side = maker.default_build().unwrap();
        let m = maker.round_with([side.clone(), side], None, 7).unwrap();
        let mut b = Set::of(&game, &m, 7).start();
        for _ in 0..600 {
            if b.round.mode == mode::CUSTOM && b.custom.sides[0].screen.is_some_and(|s| s.phase == Phase::Choosing) {
                break;
            }
            assert!(sim::step_ticks(&mut b, [PlayerTick::default(); 2]));
        }
        let before = b.clone();
        let requested = b.form_list(0).unwrap().forms[0].unwrap();
        assert_ne!(requested, b.stats[0].form);
        let ok = PlayerTick::default().with_choice(Some(CustomScreenChoice::Ok));
        for _ in 0..420 {
            assert!(sim::step_ticks(&mut b, [ok, ok]));
            if b.round.mode != mode::CUSTOM {
                break;
            }
        }
        assert_eq!(b.round.mode, mode::FIGHTING);
        b.transform_requests[0].form = Some(requested);
        b.transform_requests[1].form = Some(requested);
        let preview = screen_training_preview(&before, &b, 42).unwrap();
        assert_eq!(preview.stats[0].form, requested);
        assert_eq!(preview.stats[1].form, before.stats[1].form);
        assert_eq!(b.transform_requests[1].form, Some(requested));
        assert_eq!(b.stats[0].form, before.stats[0].form);
    }

    #[test]
    fn collector_runs_heuristic_bootstrap_round() {
        let cfg = CollectorConfig { games: vec!["exe6".into()], threads: 1, max_fight_ticks: 3600, ..CollectorConfig::default() };
        let col = Collector::with_contents(cfg, vec![("exe6".into(), content("exe6"))]).unwrap();
        let batch = col
            .collect(CollectOpts {
                rounds: 1,
                seat0: SeatAgent::Heuristic(heuristic::Level::Normal),
                seat1: SeatAgent::Bot(BotKind::Masher),
                seed: 7,
                delay: (8, 12),
                k: 4,
                record_seats: [true, false],
                fight_sample_rate: 0.5,
                judged_cost: 0.75,
                teacher: None,
            })
            .unwrap();
        assert_eq!(batch.stats.rounds, 1);
        assert!(batch.n > 0, "expected recorded decisions from heuristic round");
        assert!(batch.phase.contains(&1), "expected fight decisions");
        assert!(batch.phase.contains(&2), "expected custom-screen decisions");
    }
}
