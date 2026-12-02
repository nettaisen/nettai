//! Multi-threaded Rust self-play data collector and duplicate-deal evaluator
//! for `nettai-hybrid-ai` (Stage 0 heuristic bootstrap & Stage 1..N Expert Iteration).
//!
//! Runs complete battles across persistent worker threads (each caching its
//! Luau runtimes per game), packs present observation tokens into compact
//! CSR arrays for zero-overhead transfer to Python, and backfills exact round
//! outcomes and realized 40-tick HP deltas onto every recorded decision.

use crate::act;
use crate::bots::{Bot, BotKind};
use crate::builds::{Combos, Holdout, Maker};
use crate::env;
use crate::hybrid::net::{HybridKnobs, HybridNet, HybridScratch};
use crate::hybrid::observe::{self, HybridExtra, HybridNames, HybridObs, legal_screen_actions, probe_screen_buttons};
use crate::hybrid::search::{self, HybridFightCtx, ProtocolCache, screen_choice_to_action};
use crate::hybrid::spec;
use crate::observe::AttackHistory;
use crate::pool::load_game;
use nettai_ai::protocol::ButtonEffect;
use nettai_ai::sim;
use nettai_battle::battle::{fight, mode};
use nettai_battle::custom::screen::{FORM_LIST_ENTRIES, Phase, SLOTS, SlotKind, SlotState};
use nettai_battle::hud::CustomGauge;
use nettai_battle::input::{Keys, ScreenChoice};
use nettai_battle::{Battle, Content, PlayerTick};
use nettai_content_api::PanelPos;
use nettai_match::{Picks, Set};
use nettai_netplay::rng::SplitMix64;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

const INPUT_RING: usize = 64;
const HP_DELTA_HORIZON: u32 = 300;
const MAX_SCREEN_TICKS: u32 = 3600;

/// Re-exported heuristic AI difficulty level for Stage 0 bootstrap & benchmarking.
pub use nettai_ai::Level as HeuristicLevel;

/// Controller specification for one seat of a collected or evaluated round.
#[derive(Clone)]
pub enum SeatAgent {
    Heuristic(nettai_ai::Level),
    Bot(BotKind),
    Hybrid {
        net: Arc<HybridNet>,
        knobs: HybridKnobs,
        search_temp: f32,
    },
}

/// Configuration for [`HybridCollector`].
#[derive(Clone, Debug)]
pub struct CollectorConfig {
    pub games: Vec<String>,
    pub threads: usize,
    pub content: Option<PathBuf>,
    pub randomize: f64,
    pub full_lists: f64,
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
            max_fight_ticks: 18_000,
            practice: 0.25,
        }
    }
}

/// Options for one [`HybridCollector::collect`] batch.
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
    /// Optional shadow teacher for on-policy DAgger labeling on [`SeatAgent::Hybrid`] seats:
    /// Hybrid still executes its own actions (visiting its own state distribution), while
    /// the shadow teacher records what it would have pressed on those exact delayed states.
    pub teacher: Option<nettai_ai::Level>,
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
    pub search_value: Vec<f32>,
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
            search_value: Vec::new(),
            game: Vec::new(),
            stats: CollectStats::default(),
        }
    }

    fn push_sample(&mut self, obs: &HybridObs, rec: &PendingSample, outcome: f32, hp_delta: f32, game: i8) {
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
        self.search_value.push(rec.search_value);
        self.game.push(game);
    }

    fn extend_from(&mut self, other: CollectedBatch) {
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
        self.search_value.extend_from_slice(&other.search_value);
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
#[derive(Clone, Debug, Default)]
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
    names: HybridNames,
}

/// Multi-threaded game runner holding loaded game contents & build makers.
pub struct HybridCollector {
    cfg: CollectorConfig,
    games: Arc<Vec<LoadedGame>>,
}

impl HybridCollector {
    pub fn new(cfg: CollectorConfig) -> Result<HybridCollector, String> {
        env::quiet_engine_panics();
        let mut games = Vec::with_capacity(cfg.games.len());
        for name in &cfg.games {
            let content = load_game(cfg.content.as_deref(), name)?;
            let maker = Maker::new(&content)?;
            let names = HybridNames::of(&content);
            games.push(LoadedGame { name: name.clone(), content, maker, names });
        }
        Ok(HybridCollector { cfg, games: Arc::new(games) })
    }

    pub fn with_contents(cfg: CollectorConfig, contents: Vec<(String, Arc<Content>)>) -> Result<HybridCollector, String> {
        env::quiet_engine_panics();
        let mut games = Vec::with_capacity(contents.len());
        for (name, content) in contents {
            let maker = Maker::new(&content)?;
            let names = HybridNames::of(&content);
            games.push(LoadedGame { name, content, maker, names });
        }
        Ok(HybridCollector { cfg, games: Arc::new(games) })
    }

    pub fn games(&self) -> Vec<String> {
        self.games.iter().map(|g| g.name.clone()).collect()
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
    /// built by rolling out `agent`'s other candidate first clicks via `complete_screen_to_fight`).
    pub fn collect_screen_rankings(&self, rounds: usize, agent: SeatAgent, seed: u64, max_candidates: usize) -> Result<CollectedBatch, String> {
        let SeatAgent::Hybrid { net, knobs, .. } = agent else {
            return Err("collect_screen_rankings requires a Hybrid agent".into());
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

    /// Run `deals_per_game` mirrored duplicate deals per game (each leg parallelized across worker threads).
    pub fn duel(&self, deals_per_game: usize, player_a: SeatAgent, player_b: SeatAgent, seed: u64, mirror: bool) -> Result<Vec<GameDuelStats>, String> {
        let total_deals = self.games.len() * deals_per_game;
        let total_legs = total_deals * 2;
        let threads = self.cfg.threads.max(1).min(total_legs.max(1));
        let next = Arc::new(AtomicUsize::new(0));
        let results: Arc<Mutex<Vec<Result<(usize, usize, DuelLegOutcome), String>>>> = Arc::new(Mutex::new(Vec::with_capacity(total_legs)));

        std::thread::scope(|scope| {
            for _ in 0..threads {
                let games = self.games.clone();
                let cfg = self.cfg.clone();
                let pa = player_a.clone();
                let pb = player_b.clone();
                let next = next.clone();
                let results = results.clone();
                scope.spawn(move || {
                    let mut obs = HybridObs::new();
                    let mut s0 = match &pa {
                        SeatAgent::Hybrid { net, .. } => Some(net.scratch()),
                        _ => None,
                    };
                    let mut s1 = match &pb {
                        SeatAgent::Hybrid { net, .. } => Some(net.scratch()),
                        _ => None,
                    };
                    loop {
                        let leg_job = next.fetch_add(1, Ordering::Relaxed);
                        if leg_job >= total_legs {
                            break;
                        }
                        let deal_job = leg_job / 2;
                        let leg = leg_job % 2;
                        let g_idx = deal_job / deals_per_game;
                        let deal_idx = deal_job % deals_per_game;
                        let r = run_duplicate_leg(
                            &games[g_idx],
                            &cfg,
                            &pa,
                            &pb,
                            seed.wrapping_add((g_idx as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15)).wrapping_add(deal_idx as u64),
                            leg,
                            mirror,
                            &mut obs,
                            s0.as_mut(),
                            s1.as_mut(),
                        );
                        results.lock().unwrap().push(r.map(|o| (g_idx, deal_idx, o)));
                    }
                });
            }
        });

        let mut per_game: Vec<GameDuelStats> = self
            .games
            .iter()
            .map(|g| GameDuelStats { game: g.name.clone(), deals: deals_per_game, ..GameDuelStats::default() })
            .collect();
        let mut counts = vec![0usize; self.games.len()];
        let mut deal_scores: Vec<Vec<(usize, usize, usize)>> = vec![vec![(0, 0, 0); deals_per_game]; self.games.len()];
        for item in std::mem::take(&mut *results.lock().unwrap()) {
            let (gi, di, d) = item?;
            let st = &mut per_game[gi];
            st.a_wins += d.a_wins;
            st.b_wins += d.b_wins;
            st.draws += d.draws;
            st.truncated += d.truncated;
            st.a_hp_dealt += d.a_hp_dealt;
            st.b_hp_dealt += d.b_hp_dealt;
            st.avg_fight_ticks += d.fight_ticks as f64;
            counts[gi] += d.completed;
            let ds = &mut deal_scores[gi][di];
            ds.0 += d.a_wins;
            ds.1 += d.b_wins;
            ds.2 += d.truncated;
        }
        for (gi, st) in per_game.iter_mut().enumerate() {
            for &(aw, bw, tr) in &deal_scores[gi] {
                if tr == 0 {
                    if aw == 2 {
                        st.a_both += 1;
                    } else if bw == 2 {
                        st.b_both += 1;
                    } else if aw == 1 && bw == 1 {
                        st.split += 1;
                    }
                }
            }
            if counts[gi] > 0 {
                st.avg_fight_ticks /= counts[gi] as f64;
            }
        }
        Ok(per_game)
    }
}

struct DuelLegOutcome {
    a_wins: usize,
    b_wins: usize,
    draws: usize,
    truncated: usize,
    completed: usize,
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
    obs: &mut HybridObs,
    sa: Option<&mut HybridScratch>,
    sb: Option<&mut HybridScratch>,
) -> Result<DuelLegOutcome, String> {
    let mut picks = Picks::new(deal_seed as u32);
    let b0 = game.maker.random_with(&mut picks, &Holdout::default(), cfg.randomize, cfg.full_lists, Combos::NONE)?;
    let b1 = if mirror {
        b0.clone()
    } else {
        game.maker.random_with(&mut picks, &Holdout::default(), cfg.randomize, cfg.full_lists, Combos::NONE)?
    };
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
        completed: 0,
        a_hp_dealt: 0.0,
        b_hp_dealt: 0.0,
        fight_ticks: 0,
    };
    if res.truncated {
        out.truncated = 1;
    } else {
        out.completed = 1;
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
    let mut obs = HybridObs::new();
    let mut s0 = match &opts.seat0 {
        SeatAgent::Hybrid { net, .. } => Some(net.scratch()),
        _ => None,
    };
    let mut s1 = match &opts.seat1 {
        SeatAgent::Hybrid { net, .. } => Some(net.scratch()),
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
        let b0 = game.maker.random_with(&mut picks, &Holdout::default(), cfg.randomize, cfg.full_lists, Combos::NONE)?;
        let b1 = game.maker.random_with(&mut picks, &Holdout::default(), cfg.randomize, cfg.full_lists, Combos::NONE)?;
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
    net: &Arc<HybridNet>,
    knobs: &HybridKnobs,
    rounds: usize,
    seed: u64,
    max_candidates: usize,
    next: &AtomicUsize,
    next_gid: &AtomicUsize,
) -> Result<CollectedBatch, String> {
    let mut batch = CollectedBatch::new();
    let mut obs = HybridObs::new();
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
        let b0 = game.maker.random_with(&mut picks, &Holdout::default(), cfg.randomize, cfg.full_lists, Combos::NONE)?;
        let b1 = game.maker.random_with(&mut picks, &Holdout::default(), cfg.randomize, cfg.full_lists, Combos::NONE)?;
        let m_seed = picks.next() as u32;
        let m = game.maker.round_with([b0.side, b1.side], None, m_seed)?;
        let mut b = Set::of(&game.content, &m, m_seed).start();

        let mut fighters = [
            nettai_ai::Fighter::inline(nettai_ai::Level::Hard, rng.next_u64()).with_open_custom(false),
            nettai_ai::Fighter::inline(nettai_ai::Level::Hard, rng.next_u64()).with_open_custom(false),
        ];
        let mut attack_log = AttackHistory::default();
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
            // negatives (Hybrid's other candidate first clicks completed via `complete_screen_to_fight`).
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
                    let mut tf = nettai_ai::Fighter::inline(nettai_ai::Level::Hard, rng.next_u64()).with_open_custom(false);
                    let mut teacher_first: Option<usize> = None;
                    for _ in 0..24 {
                        if teacher_b.round.mode != mode::CUSTOM {
                            break;
                        }
                        if let Some(tscr) = teacher_b.custom.sides[side].screen.filter(|s| s.phase == Phase::Choosing) {
                            if let Some(ch) = tf.screen_tick(&teacher_b, s_u8) {
                                if teacher_first.is_none() {
                                    teacher_first = screen_choice_to_action(ch, &tscr);
                                }
                                teacher_b = search::preview_screen_choice(&teacher_b, s_u8, ch, rng.next_u64());
                                continue;
                            }
                        }
                        if !sim::step_ticks(&mut teacher_b, [PlayerTick::default(); 2]) {
                            break;
                        }
                    }
                    if teacher_b.round.mode == mode::CUSTOM {
                        teacher_b = search::preview_screen_choice(&teacher_b, s_u8, ScreenChoice::Ok, rng.next_u64());
                    }
                    if teacher_b.round.mode == mode::CUSTOM {
                        continue;
                    }
                    let pos_sig = hand_sig(&teacher_b, side);

                    // 2. Candidate negatives from Hybrid's legal openings completed via `complete_screen_to_fight`.
                    let legal = legal_screen_actions(&b, s_u8, 0, 0, false);
                    let root_extra = HybridExtra {
                        delay: knobs.delay,
                        log: attack_log,
                        button_effects: probe_screen_buttons(&b, s_u8),
                        ..HybridExtra::default()
                    };
                    observe::encode(&b, s_u8, &game.names, &root_extra, &mut obs);
                    let out = net.forward(&obs, crate::hybrid::net::HybridHeads::Screen, &mut scratch);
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
                        let ch = search::action_to_screen_choice(a, &scr);
                        let after_first = search::preview_screen_choice(&b, s_u8, ch, rng.next_u64());
                        let end_b = search::complete_screen_to_fight(after_first, s_u8, &root_extra, knobs, &mut rng, &game.names, net, &mut obs, &mut scratch);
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
                        let end_extra = HybridExtra { delay: knobs.delay, log: attack_log, ..HybridExtra::default() };
                        let dummy = PendingSample {
                            obs: HybridObs::new(),
                            phase: 1,
                            legal_screen: [false; spec::SCREEN_ACTIONS],
                            pi_fight: [0.0; spec::FIGHT_ACTIONS],
                            pi_screen: [0.0; spec::SCREEN_ACTIONS],
                            opp_action: -1,
                            search_value: gid,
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
                    total_ticks + env::opener_wait(rng.next_u64())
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
            }
            total_ticks += 1;
        }
        batch.stats.rounds += 1;
        batch.stats.completed += 1;
    }
    Ok(batch)
}

struct PendingSample {
    obs: HybridObs,
    phase: i8,
    legal_screen: [bool; spec::SCREEN_ACTIONS],
    pi_fight: [f32; spec::FIGHT_ACTIONS],
    pi_screen: [f32; spec::SCREEN_ACTIONS],
    opp_action: i8,
    search_value: f32,
    fight_tick_idx: Option<usize>,
    own_hp_frac: f32,
    opp_hp_frac: f32,
}

struct RoundSummary {
    result: [i8; 2],
    truncated: bool,
    fight_ticks: u32,
    hp_lost: [u32; 2],
}

enum RuntimeSeat {
    Heuristic(nettai_ai::Fighter),
    Bot(Bot),
    Hybrid {
        net: Arc<HybridNet>,
        knobs: HybridKnobs,
        search_temp: f32,
        ring: Vec<(Option<u32>, Option<Box<Battle>>, AttackHistory)>,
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
        last_screen_sent: Option<(ScreenChoice, u8, Option<nettai_content_api::FormHandle>, bool, u16)>,
        in_screen: bool,
        fight_ticks: u32,
        rng: SplitMix64,
    },
}

impl RuntimeSeat {
    fn from_spec(spec: SeatAgent, seed: u64, delay_override: Option<u16>) -> RuntimeSeat {
        match spec {
            SeatAgent::Heuristic(level) => RuntimeSeat::Heuristic(nettai_ai::Fighter::inline(level, seed).with_open_custom(false)),
            SeatAgent::Bot(kind) => RuntimeSeat::Bot(Bot::new(kind, seed)),
            SeatAgent::Hybrid { net, mut knobs, search_temp } => {
                if let Some(d) = delay_override {
                    knobs.delay = d;
                }
                let ring_len = (knobs.delay as u32 / knobs.k.max(1)) as usize + 3;
                RuntimeSeat::Hybrid {
                    net,
                    knobs,
                    search_temp,
                    ring: (0..ring_len).map(|_| (None, None, AttackHistory::default())).collect(),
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
                }
            }
        }
    }
}

/// Recording state for a Heuristic seat (tracks its own delayed ring so the recorded
/// observation matches the exact delayed view that HybridAi sees in live play!).
struct HeuristicRecorder {
    delay: u16,
    k: u32,
    ring: Vec<(Option<u32>, Option<Box<Battle>>, AttackHistory)>,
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
        let ring_len = (delay as u32 / k.max(1)) as usize + 3;
        HeuristicRecorder {
            delay,
            k,
            ring: (0..ring_len).map(|_| (None, None, AttackHistory::default())).collect(),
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
        for slot in &mut self.ring {
            slot.0 = None;
            slot.1 = None;
        }
        self.my_inputs = [Keys::empty(); INPUT_RING];
        self.fight_ticks = 0;
        self.enemy_last_panel = None;
        self.enemy_stationary_ticks = 0;
        self.own_last_panel = None;
        self.own_stationary_ticks = 0;
    }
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
    obs_buf: &mut HybridObs,
    mut scratches: [Option<&mut HybridScratch>; 2],
    mut out_batch: Option<&mut CollectedBatch>,
    game_idx: i8,
    teacher: Option<nettai_ai::Level>,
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
    let mut shadow_teacher: [Option<nettai_ai::Fighter>; 2] = [
        teacher.filter(|_| record[0] && matches!(specs[0], SeatAgent::Hybrid { .. })).map(|lvl| nettai_ai::Fighter::inline(lvl, rng.next_u64()).with_open_custom(false)),
        teacher.filter(|_| record[1] && matches!(specs[1], SeatAgent::Hybrid { .. })).map(|lvl| nettai_ai::Fighter::inline(lvl, rng.next_u64()).with_open_custom(false)),
    ];
    let mut shadow_screen_diverged = [false; 2];

    let mut attack_log = AttackHistory::default();
    let mut opener_at: Option<u32> = None;
    let mut opener_side: usize = 0;
    let mut fight_ticks = 0u32;
    let mut screen_ticks = 0u32;
    let mut total_ticks = 0u32;
    let max_total = cfg.max_fight_ticks * 4 + MAX_SCREEN_TICKS * 4;

    let init_hp = [sim::navi_hp(b, 0) as u32, sim::navi_hp(b, 1) as u32];
    let mut hp_timeline: Vec<[f32; 2]> = Vec::new();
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

        if in_custom {
            screen_ticks += 1;
            opener_at = None;
        } else {
            screen_ticks = 0;
            if fighting && !b.is_dimmed() {
                fight_ticks += 1;
                let hp0 = sim::navi_hp(b, 0) as f32 / sim::navi_max_hp(b, 0) as f32;
                let hp1 = sim::navi_hp(b, 1) as f32 / sim::navi_max_hp(b, 1) as f32;
                hp_timeline.push([hp0, hp1]);
            }
        }

        // Custom-screen opener (shared randomized opener, like env.rs).
        let mut opener_l = [false; 2];
        if sim::may_open(b) {
            let at = *opener_at.get_or_insert_with(|| {
                opener_side = (rng.next_u64() & 1) as usize;
                total_ticks + env::opener_wait(rng.next_u64())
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
                                    .map(|(i, _)| ScreenChoice::Pick(i as u8))
                                    .unwrap_or(ScreenChoice::Ok)
                            } else {
                                ScreenChoice::Ok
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
                    if in_custom {
                        if !hr.in_screen {
                            hr.reset_fight();
                            hr.in_screen = true;
                            hr.screen_decisions = 0;
                            hr.buttons_probed = false;
                            hr.last_sel = 0;
                        }
                        let screen_info = b.custom.sides[side].screen.filter(|s| s.phase == Phase::Choosing);
                        if let Some(screen) = screen_info {
                            if !hr.buttons_probed || screen.selected != hr.last_sel {
                                hr.button_effects = probe_screen_buttons(b, s_u8);
                                hr.buttons_probed = true;
                                hr.last_sel = screen.selected;
                            }
                            let choice = fighter.screen_tick(b, s_u8);
                            if want_rec
                                && let Some(ch) = choice
                                && let Some(a_idx) = screen_choice_to_action(ch, &screen)
                            {
                                let legal = legal_screen_actions(b, s_u8, 0, 0, false);
                                if legal[a_idx] {
                                    let extra = HybridExtra {
                                        delay: hr.delay,
                                        log: attack_log,
                                        screen_decisions: hr.screen_decisions,
                                        button_effects: hr.button_effects,
                                        enemy_stationary_ticks: hr.enemy_stationary_ticks,
                                        ..HybridExtra::default()
                                    };
                                    let mut rec_obs = HybridObs::new();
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
                            let d = hr.delay as u32;
                            if (ft + d).is_multiple_of(hr.k) {
                                let slot = (((ft + d) / hr.k) as usize) % hr.ring.len();
                                hr.ring[slot] = (Some(ft), Some(Box::new(b.clone())), attack_log);
                            }
                            if want_rec && ft.is_multiple_of(hr.k) && !b.is_dimmed() {
                                let u = ((rng.next_u64() >> 11) as f64 / ((1u64 << 53) as f64)) as f32;
                                if u < fight_sample_rate {
                                    let want = ft.checked_sub(d);
                                    let slot = ((ft / hr.k) as usize) % hr.ring.len();
                                    let (snap_tick, snap, log0) = match (&hr.ring[slot], want) {
                                        ((Some(st), Some(saved), lg), Some(w)) if *st == w => (*st, (**saved).clone(), *lg),
                                        _ => (ft, b.clone(), attack_log),
                                    };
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
                                    let extra = HybridExtra {
                                        delay: hr.delay,
                                        log: sim_log,
                                        enemy_stationary_ticks: hr.enemy_stationary_ticks,
                                        own_stationary_ticks: hr.own_stationary_ticks,
                                        ..HybridExtra::default()
                                    };
                                    let mut rec_obs = HybridObs::new();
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
                RuntimeSeat::Hybrid {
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
                } => {
                    let scratch = scratches[side].as_deref_mut().expect("hybrid scratch");
                    if in_custom {
                        if !*in_screen {
                            for sl in ring.iter_mut() {
                                sl.0 = None;
                                sl.1 = None;
                            }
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
                            *in_screen = true;
                            *screen_decisions = 0;
                            *refused_slots = 0;
                            *refused_forms = 0;
                            *button_effects = [ButtonEffect::None; SLOTS];
                            *buttons_probed = false;
                            *last_screen_sent = None;
                            shadow_screen_diverged[side] = false;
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
                                    ScreenChoice::Pick(sl) | ScreenChoice::Press(sl) if (sl as usize) < SLOTS => *refused_slots |= 1 << sl,
                                    ScreenChoice::ChooseForm(k) if (k as usize) < FORM_LIST_ENTRIES => *refused_forms |= 1 << k,
                                    _ => {}
                                }
                            } else {
                                *buttons_probed = false;
                            }
                            if !*buttons_probed {
                                *button_effects = probe_screen_buttons(b, s_u8);
                                *buttons_probed = true;
                            }
                            let only_ok = *screen_decisions >= net.screen_decisions();
                            let extra = HybridExtra {
                                delay: knobs.delay,
                                log: attack_log,
                                refused_slots: *refused_slots,
                                refused_forms: *refused_forms,
                                screen_decisions: *screen_decisions,
                                only_ok,
                                button_effects: *button_effects,
                                enemy_stationary_ticks: *enemy_stationary_ticks,
                                own_stationary_ticks: *own_stationary_ticks,
                            };
                            let legal = legal_screen_actions(b, s_u8, *refused_slots, *refused_forms, only_ok);
                            let mut rec_obs = if want_rec {
                                let mut ro = HybridObs::new();
                                observe::encode(b, s_u8, &game.names, &extra, &mut ro);
                                Some(ro)
                            } else {
                                None
                            };
                            if let Some(dec) = search::decide_screen(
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
                                        tc.and_then(|c| screen_choice_to_action(c, screen)).filter(|&a| legal[a])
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
                                            fight_tick_idx: Some(hp_timeline.len()),
                                            own_hp_frac: own_hp,
                                            opp_hp_frac: opp_hp,
                                        });
                                    }
                                }
                                *screen_decisions = screen_decisions.saturating_add(1);
                                *last_screen_sent = Some((dec.choice, screen.selected, screen.form, screen.trade.is_some(), cur_att));
                                ticks[side] = PlayerTick::default().with_choice(Some(dec.choice));
                            }
                        }
                    } else {
                        *in_screen = false;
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
                            let d = knobs.delay as u32;
                            if (cur_ft + d).is_multiple_of(k) {
                                let slot = (((cur_ft + d) / k) as usize) % ring.len();
                                ring[slot] = (Some(cur_ft), Some(Box::new(b.clone())), attack_log);
                            }
                            if !cmd_queue.is_empty() {
                                let flinched = sim::navi_ref(b, s_u8)
                                    .and_then(|nr| b.objects.get(nr).actor)
                                    .is_some_and(|a| b.actors.get(a).navi_action == nettai_battle::kinds::player::NaviAction::Flinch);
                                if (*cmd_dimmed_only && !b.is_dimmed()) || (!*cmd_dimmed_only && (b.is_dimmed() || flinched)) {
                                    cmd_queue.clear();
                                }
                            }
                            if cmd_queue.is_empty() && cur_ft.is_multiple_of(k) {
                                let want = cur_ft.checked_sub(d);
                                let slot = ((cur_ft / k) as usize) % ring.len();
                                let (snap_tick, snap, log0) = match (&ring[slot], want) {
                                    ((Some(st), Some(saved), lg), Some(w)) if *st == w => (*st, (**saved).clone(), *lg),
                                    _ => (cur_ft, b.clone(), attack_log),
                                };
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
                                let rec_obs = if record_now {
                                    let mut rsim = sim::sanitize_battle(&snap, s_u8, luck ^ 0x1234);
                                    let opp_hold = sim::opp_visible_hold(&rsim, s_u8);
                                    let mut rlog = log0;
                                    for &held in &past_inputs {
                                        let mut press = [Keys::empty(); 2];
                                        press[side] = held;
                                        press[side ^ 1] = opp_hold;
                                        if !sim::step_battle(&mut rsim, press) {
                                            break;
                                        }
                                        rlog.push(&rsim);
                                        if !sim::fight_runs(&rsim) {
                                            break;
                                        }
                                    }
                                    let extra = HybridExtra {
                                        delay: knobs.delay,
                                        log: rlog,
                                        enemy_stationary_ticks: *enemy_stationary_ticks,
                                        own_stationary_ticks: *own_stationary_ticks,
                                        ..HybridExtra::default()
                                    };
                                    let mut ro = HybridObs::new();
                                    observe::encode(&rsim, s_u8, &game.names, &extra, &mut ro);
                                    Some(ro)
                                } else {
                                    None
                                };
                                let ctx = HybridFightCtx {
                                    snap,
                                    side: s_u8,
                                    past_inputs,
                                    luck,
                                    knobs: knobs.clone(),
                                    attack_log: log0,
                                    enemy_stationary_ticks: *enemy_stationary_ticks,
                                    own_stationary_ticks: *own_stationary_ticks,
                                    protocol_cache: protocol_cache.clone(),
                                    search_temp: *search_temp,
                                };
                                let dec = search::decide_fight(ctx, &game.names, net, obs_buf, scratch);
                                *held_first = dec.first;
                                *held_after = dec.after;
                                *held_first_ticks = dec.first_ticks;
                                *decision_age = 0;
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
                            ticks[side] = PlayerTick::buttons(out);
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
        attack_log.push(b);
        total_ticks += 1;
    }

    let end_hp = [sim::navi_hp(b, 0) as u32, sim::navi_hp(b, 1) as u32];
    let hp_lost = [init_hp[0].saturating_sub(end_hp[0]), init_hp[1].saturating_sub(end_hp[1])];

    // Commit completed round's samples with backfilled outcome & 40-tick realized HP delta.
    if !truncated
        && let Some(batch) = out_batch.as_mut()
    {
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
                    let end = (start + HP_DELTA_HORIZON as usize).min(hp_timeline.len());
                    let mut g = 0.0f32;
                    let mut w = 1.0f32;
                    let mut prev_lead = rec.own_hp_frac - rec.opp_hp_frac;
                    for &[f0, f1] in &hp_timeline[start..end] {
                        let lead = if side == 0 { f0 - f1 } else { f1 - f0 };
                        g += w * (lead - prev_lead);
                        prev_lead = lead;
                        w *= 0.992;
                    }
                    g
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

    RoundSummary { result, truncated, fight_ticks, hp_lost }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::content;

    #[test]
    fn collector_runs_heuristic_bootstrap_round() {
        let cfg = CollectorConfig { games: vec!["exe6".into()], threads: 1, max_fight_ticks: 3600, ..CollectorConfig::default() };
        let col = HybridCollector::with_contents(cfg, vec![("exe6".into(), content("exe6"))]).unwrap();
        let batch = col
            .collect(CollectOpts {
                rounds: 1,
                seat0: SeatAgent::Heuristic(nettai_ai::Level::Normal),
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
