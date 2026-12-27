//! `nettai_gym`: Python bridge to `nettai-training`'s AI collector/evaluator and `nettai-ai`'s Rust forward pass.

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use nettai_ai::names;
use nettai_ai::net::{Heads, Network};
use nettai_ai::search::SearchConfig;
use nettai_ai::observe::Observation;
use nettai_ai::spec as hspec;
use nettai_training::collector::{
    CollectOpts, CollectedBatch, Collector, CollectorConfig, CustomScreenCfOpts, FightCfOpts, GameDuelStats, HeuristicLevel, PairedSelfPlayOpts, SeatAgent,
};
use numpy::ndarray::{Array1, Array2};
use numpy::{IntoPyArray, PyReadonlyArrayDyn, PyUntypedArrayMethods};
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

fn err(e: String) -> PyErr {
    PyRuntimeError::new_err(e)
}

/// is below the fraction (§6.6).
#[pyfunction]
fn holdout_unit(seed: u64, key: &str) -> f64 {
    names::unit(seed, key)
}

/// A name's two ids (§3), as the observation carries them: for checking the
/// trainer's own hash against the pool's.
#[pyfunction]
fn name_ids(name: &str) -> (i32, i32) {
    let [a, b] = names::ids(name);
    (a, b)
}

/// Observation spec dictionary for `nettai-ai`.
#[pyfunction]
fn hybrid_spec<'py>(py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("hash", hspec::hash())?;
    d.set_item("buckets", names::BUCKETS)?;
    d.set_item("fight_actions", hspec::FIGHT_ACTIONS)?;
    d.set_item("opp_actions", hspec::FIGHT_ACTIONS)?;
    d.set_item("screen_actions", hspec::SCREEN_ACTIONS)?;
    d.set_item("form_entries", hspec::FORM_ENTRIES)?;
    let chips = PyDict::new(py);
    chips.set_item("hand", (0, hspec::HAND_TOKENS))?;
    chips.set_item("used", (hspec::USED_TOKEN, 1))?;
    d.set_item("chip_tokens", chips)?;
    let sets = PyDict::new(py);
    for s in hspec::SETS {
        let set = PyDict::new(py);
        set.set_item("count", s.count)?;
        set.set_item("width", s.width)?;
        set.set_item("ids", s.ids)?;
        set.set_item("id_names", s.id_names.to_vec())?;
        set.set_item("features", s.fields.to_vec())?;
        sets.set_item(s.name, set)?;
    }
    d.set_item("sets", sets)?;
    Ok(d)
}

/// Multi-threaded self-play collector and duplicate-deal evaluator.
#[pyclass(name = "HybridPool", module = "nettai_gym")]
struct PyPool {
    collector: Collector,
    net_cache: Mutex<HashMap<String, (std::time::SystemTime, Arc<Network>)>>,
}

impl PyPool {
    fn load_net(&self, path: &str) -> PyResult<Arc<Network>> {
        let meta = std::fs::metadata(path).map_err(|e| PyValueError::new_err(format!("{path}: {e}")))?;
        let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        let mut cache = self.net_cache.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((cached_t, net)) = cache.get(path)
            && *cached_t == mtime
        {
            return Ok(net.clone());
        }
        let bytes = std::fs::read(path).map_err(|e| PyValueError::new_err(format!("{path}: {e}")))?;
        let net = Arc::new(Network::from_safetensors(&bytes).map_err(PyValueError::new_err)?);
        cache.insert(path.to_string(), (mtime, net.clone()));
        Ok(net)
    }

    fn parse_agent(&self, spec: &Bound<'_, PyDict>) -> PyResult<SeatAgent> {
        let kind: String = spec
            .get_item("kind")?
            .ok_or_else(|| PyValueError::new_err("agent dict missing 'kind'"))?
            .extract()?;
        match kind.as_str() {
            "heuristic" => {
                let lvl: String = spec
                    .get_item("level")?
                    .map(|v| v.extract())
                    .transpose()?
                    .unwrap_or_else(|| "hard".into());
                let level = match lvl.as_str() {
                    "easy" => HeuristicLevel::Easy,
                    "normal" => HeuristicLevel::Normal,
                    "hard" => HeuristicLevel::Hard,
                    _ => return Err(PyValueError::new_err(format!("unknown heuristic level {lvl:?}"))),
                };
                Ok(SeatAgent::Heuristic(level))
            }
            "bot" => {
                let name: String = spec
                    .get_item("name")?
                    .ok_or_else(|| PyValueError::new_err("bot agent missing 'name'"))?
                    .extract()?;
                let bk = nettai_training::bots::BotKind::named(&name)
                    .ok_or_else(|| PyValueError::new_err(format!("unknown bot {name:?}")))?;
                Ok(SeatAgent::Bot(bk))
            }
            "hybrid" => {
                let path: String = spec
                    .get_item("weights")?
                    .ok_or_else(|| PyValueError::new_err("neural agent missing 'weights'"))?
                    .extract()?;
                let lvl: String = spec
                    .get_item("level")?
                    .map(|v| v.extract())
                    .transpose()?
                    .unwrap_or_else(|| "hard".into());
                let search_temp: f32 = spec
                    .get_item("search_temp")?
                    .map(|v| v.extract())
                    .transpose()?
                    .unwrap_or(0.15);
                let net = self.load_net(&path)?;
                let mut knobs: SearchConfig = SearchConfig::from_network(&net, &lvl)
                    .map_err(|e| PyValueError::new_err(format!("{path}: {e}")))?;
                if let Some(ov) = spec.get_item("overrides")? {
                    let ov = ov.cast::<PyDict>()?;
                    if let Some(v) = ov.get_item("delay")? { knobs.delay = v.extract()?; }
                    if let Some(v) = ov.get_item("k")? { knobs.k = v.extract()?; }
                    if let Some(v) = ov.get_item("temperature")? { knobs.temperature = v.extract()?; }
                    if let Some(v) = ov.get_item("epsilon")? { knobs.epsilon = v.extract()?; }
                    if let Some(v) = ov.get_item("greedy")? { knobs.greedy = v.extract()?; }
                    if let Some(v) = ov.get_item("candidates")? { knobs.candidates = v.extract()?; }
                    if let Some(v) = ov.get_item("horizon")? { knobs.horizon = v.extract()?; }
                    if let Some(v) = ov.get_item("cap")? { knobs.cap = v.extract()?; }
                    if let Some(v) = ov.get_item("prior")? { knobs.prior = v.extract()?; }
                    if let Some(v) = ov.get_item("two_ply")? { knobs.two_ply = v.extract()?; }
                    if let Some(v) = ov.get_item("custom_screen_lookahead")? { knobs.custom_screen_lookahead = v.extract()?; }
                    if let Some(v) = ov.get_item("evade_weight")? { knobs.evade_weight = v.extract()?; }
                    if let Some(v) = ov.get_item("leaf_v_weight")? { knobs.leaf_v_weight = v.extract()?; }
                    if let Some(v) = ov.get_item("threat_weight")? { knobs.threat_weight = v.extract()?; }
                    if let Some(v) = ov.get_item("custom_screen_sim_k")? { knobs.custom_screen_sim_k = v.extract()?; }
                    if let Some(v) = ov.get_item("custom_screen_sim_ticks")? { knobs.custom_screen_sim_ticks = v.extract()?; }
                    if let Some(v) = ov.get_item("custom_screen_sim_weight")? { knobs.custom_screen_sim_weight = v.extract()?; }
                    if let Some(v) = ov.get_item("custom_screen_sim_2step")? { knobs.custom_screen_sim_2step = v.extract()?; }
                    if let Some(v) = ov.get_item("custom_screen_sim_lt_weight")? { knobs.custom_screen_sim_lt_weight = v.extract()?; }
                    if let Some(v) = ov.get_item("sim_2p_weight")? { knobs.sim_2p_weight = v.extract()?; }
                    if let Some(v) = ov.get_item("screen_decisions")? { knobs.screen_decisions = v.extract()?; }
                }
                let parse_h = |key: &str| -> PyResult<Option<HeuristicLevel>> {
                    let Some(v) = spec.get_item(key)? else { return Ok(None) };
                    if v.is_none() {
                        return Ok(None);
                    }
                    let s: String = v.extract()?;
                    match s.as_str() {
                        "easy" => Ok(Some(HeuristicLevel::Easy)),
                        "normal" => Ok(Some(HeuristicLevel::Normal)),
                        "hard" => Ok(Some(HeuristicLevel::Hard)),
                        _ => Err(PyValueError::new_err(format!("unknown heuristic level {s:?}"))),
                    }
                };
                let screen_override = parse_h("screen_heuristic")?;
                let fight_override = parse_h("fight_heuristic")?;
                Ok(SeatAgent::Neural { net, knobs, search_temp, screen_override, fight_override })
            }
            _ => Err(PyValueError::new_err(format!("unknown agent kind {kind:?}"))),
        }
    }
}

fn batch_to_pydict<'py>(py: Python<'py>, batch: CollectedBatch) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    let n = batch.n;
    d.set_item("n", n)?;
    let (offsets, pos, x, ids) = (PyDict::new(py), PyDict::new(py), PyDict::new(py), PyDict::new(py));
    for (set, ps) in hspec::SETS.iter().zip(batch.sets) {
        let m = ps.pos.len();
        offsets.set_item(set.name, Array1::from_vec(ps.offsets).into_pyarray(py))?;
        pos.set_item(set.name, Array1::from_vec(ps.pos).into_pyarray(py))?;
        x.set_item(set.name, Array2::from_shape_vec((m, set.width), ps.x).map_err(|e| err(e.to_string()))?.into_pyarray(py))?;
        ids.set_item(set.name, Array2::from_shape_vec((m, set.ids), ps.ids).map_err(|e| err(e.to_string()))?.into_pyarray(py))?;
    }
    d.set_item("offsets", offsets)?;
    d.set_item("pos", pos)?;
    d.set_item("x", x)?;
    d.set_item("ids", ids)?;
    d.set_item("phase", Array1::from_vec(batch.phase).into_pyarray(py))?;
    d.set_item("legal_screen", Array2::from_shape_vec((n, hspec::SCREEN_ACTIONS), batch.legal_screen).map_err(|e| err(e.to_string()))?.into_pyarray(py))?;
    d.set_item("pi_fight", Array2::from_shape_vec((n, hspec::FIGHT_ACTIONS), batch.pi_fight).map_err(|e| err(e.to_string()))?.into_pyarray(py))?;
    d.set_item("pi_screen", Array2::from_shape_vec((n, hspec::SCREEN_ACTIONS), batch.pi_screen).map_err(|e| err(e.to_string()))?.into_pyarray(py))?;
    d.set_item("opp_action", Array1::from_vec(batch.opp_action).into_pyarray(py))?;
    d.set_item("hp_delta", Array1::from_vec(batch.hp_delta).into_pyarray(py))?;
    d.set_item("outcome", Array1::from_vec(batch.outcome).into_pyarray(py))?;
    d.set_item("search_value", Array1::from_vec(batch.search_value).into_pyarray(py))?;
    d.set_item("shard", Array1::from_vec(batch.shard).into_pyarray(py))?;
    d.set_item("leg_result", Array1::from_vec(batch.leg_result).into_pyarray(py))?;
    d.set_item("leg_lengths", Array1::from_vec(batch.leg_lengths).into_pyarray(py))?;
    d.set_item("draw_action", Array1::from_vec(batch.draw_action).into_pyarray(py))?;
    d.set_item("draw_scale", Array1::from_vec(batch.draw_scale).into_pyarray(py))?;
    d.set_item("draw_logits", Array2::from_shape_vec((n, hspec::FIGHT_ACTIONS), batch.draw_logits).map_err(|e| err(e.to_string()))?.into_pyarray(py))?;
    d.set_item("safe_fight_mask", Array1::from_vec(batch.safe_fight_mask).into_pyarray(py))?;
    d.set_item("game", Array1::from_vec(batch.game).into_pyarray(py))?;

    let st = PyDict::new(py);
    st.set_item("rounds", batch.stats.rounds)?;
    st.set_item("completed", batch.stats.completed)?;
    st.set_item("truncated", batch.stats.truncated)?;
    st.set_item("seat0_wins", batch.stats.seat0_wins)?;
    st.set_item("seat1_wins", batch.stats.seat1_wins)?;
    st.set_item("draws", batch.stats.draws)?;
    st.set_item("fight_decisions", batch.stats.fight_decisions)?;
    st.set_item("screen_decisions", batch.stats.screen_decisions)?;
    st.set_item("avg_fight_ticks", batch.stats.avg_fight_ticks)?;
    st.set_item("seconds", batch.stats.seconds)?;
    d.set_item("stats", st)?;
    Ok(d)
}

#[pymethods]
impl PyPool {
    #[new]
    #[pyo3(signature = (games, threads=8, content=None, randomize=0.75, full_lists=0.5, max_fight_ticks=18000, practice=0.25, competitive_share=0.0, competitive_archive=None))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        py: Python<'_>,
        games: Vec<String>,
        threads: usize,
        content: Option<std::path::PathBuf>,
        randomize: f64,
        full_lists: f64,
        max_fight_ticks: u32,
        practice: f64,
        competitive_share: f64,
        competitive_archive: Option<std::path::PathBuf>,
    ) -> PyResult<PyPool> {
        let cfg = CollectorConfig {
            games,
            threads,
            content,
            randomize,
            full_lists,
            competitive_share,
            competitive_archive,
            max_fight_ticks,
            practice,
        };
        let collector = py.detach(|| Collector::new(cfg)).map_err(err)?;
        Ok(PyPool { collector, net_cache: Mutex::new(HashMap::new()) })
    }

    fn games(&self) -> Vec<String> {
        self.collector.games()
    }

    #[pyo3(signature = (rounds, seat0, seat1, seed=1, delay=(6, 24), k=4, record_seats=(true, true), fight_sample_rate=1.0, judged_cost=0.75, teacher=None))]
    #[allow(clippy::too_many_arguments)]
    fn collect<'py>(
        &self,
        py: Python<'py>,
        rounds: usize,
        seat0: &Bound<'py, PyDict>,
        seat1: &Bound<'py, PyDict>,
        seed: u64,
        delay: (u16, u16),
        k: u32,
        record_seats: (bool, bool),
        fight_sample_rate: f32,
        judged_cost: f32,
        teacher: Option<&str>,
    ) -> PyResult<Bound<'py, PyDict>> {
        let s0 = self.parse_agent(seat0)?;
        let s1 = self.parse_agent(seat1)?;
        let teacher_lvl = match teacher {
            None => None,
            Some("easy") => Some(HeuristicLevel::Easy),
            Some("normal") => Some(HeuristicLevel::Normal),
            Some("hard") => Some(HeuristicLevel::Hard),
            Some(other) => return Err(PyValueError::new_err(format!("unknown teacher level {other:?}"))),
        };
        let opts = CollectOpts {
            rounds,
            seat0: s0,
            seat1: s1,
            seed,
            delay,
            k,
            record_seats: [record_seats.0, record_seats.1],
            fight_sample_rate,
            judged_cost,
            teacher: teacher_lvl,
        };
        let batch = py.detach(|| self.collector.collect(opts)).map_err(err)?;
        batch_to_pydict(py, batch)
    }

    #[pyo3(signature = (rounds, agent, seed=1, max_candidates=8))]
    fn collect_screen_rankings<'py>(
        &self,
        py: Python<'py>,
        rounds: usize,
        agent: &Bound<'py, PyDict>,
        seed: u64,
        max_candidates: usize,
    ) -> PyResult<Bound<'py, PyDict>> {
        let ag = self.parse_agent(agent)?;
        let batch = py.detach(|| self.collector.collect_screen_rankings(rounds, ag, seed, max_candidates)).map_err(err)?;
        batch_to_pydict(py, batch)
    }

    #[pyo3(signature = (rounds, agent, opponent, seed=1, max_candidates=4, rollout_ticks=720, cf_temp=0.06))]
    #[allow(clippy::too_many_arguments)]
    fn collect_custom_screen_cf<'py>(
        &self,
        py: Python<'py>,
        rounds: usize,
        agent: &Bound<'py, PyDict>,
        opponent: &Bound<'py, PyDict>,
        seed: u64,
        max_candidates: usize,
        rollout_ticks: u32,
        cf_temp: f32,
    ) -> PyResult<Bound<'py, PyDict>> {
        let ag = self.parse_agent(agent)?;
        let opp = self.parse_agent(opponent)?;
        let opts = CustomScreenCfOpts { rounds, agent: ag, opponent: opp, seed, max_candidates, rollout_ticks, cf_temp };
        let batch = py.detach(|| self.collector.collect_custom_screen_cf(opts)).map_err(err)?;
        batch_to_pydict(py, batch)
    }

    #[pyo3(signature = (rounds, agent, opponent, seed=1, sample_every=72, leaf_horizon=44, rollout_ticks=360))]
    #[allow(clippy::too_many_arguments)]
    fn collect_fight_cf<'py>(
        &self,
        py: Python<'py>,
        rounds: usize,
        agent: &Bound<'py, PyDict>,
        opponent: &Bound<'py, PyDict>,
        seed: u64,
        sample_every: u32,
        leaf_horizon: u32,
        rollout_ticks: u32,
    ) -> PyResult<Bound<'py, PyDict>> {
        let ag = self.parse_agent(agent)?;
        let opp = self.parse_agent(opponent)?;
        let opts = FightCfOpts { rounds, agent: ag, opponent: opp, seed, sample_every, leaf_horizon, rollout_ticks };
        let batch = py.detach(|| self.collector.collect_fight_cf(opts)).map_err(err)?;
        batch_to_pydict(py, batch)
    }

    #[pyo3(signature = (rounds, agent, opponent, seed=1, sample_every=64, rollout_ticks=240))]
    #[allow(clippy::too_many_arguments)]
    fn collect_live_fight_cf<'py>(
        &self,
        py: Python<'py>,
        rounds: usize,
        agent: &Bound<'py, PyDict>,
        opponent: &Bound<'py, PyDict>,
        seed: u64,
        sample_every: u32,
        rollout_ticks: u32,
    ) -> PyResult<Bound<'py, PyDict>> {
        let ag = self.parse_agent(agent)?;
        let opp = self.parse_agent(opponent)?;
        let opts = FightCfOpts { rounds, agent: ag, opponent: opp, seed, sample_every, leaf_horizon: 0, rollout_ticks };
        let batch = py.detach(|| self.collector.collect_live_fight_cf(opts)).map_err(err)?;
        batch_to_pydict(py, batch)
    }

    /// Return `{ (id0, id1): [f32; PROBE_WIDTH] }` for every chip across all loaded games (for dataset backfilling & name-dropout tests).
    fn chip_profiles<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let out = PyDict::new(py);
        for (_game, pairs) in self.collector.chip_profiles_by_ids() {
            for ([a, b], prof) in pairs {
                out.set_item((a, b), prof.to_vec())?;
            }
        }
        Ok(out)
    }

    #[pyo3(signature = (deals, learner, opponent, seed=1, delay=(8, 8), k=4, fight_sample_rate=0.25, judged_cost=0.75, mirror=false, extra_opponents=None, retries=0))]
    #[allow(clippy::too_many_arguments)]
    fn collect_paired_selfplay<'py>(
        &self,
        py: Python<'py>,
        deals: usize,
        learner: &Bound<'py, PyDict>,
        opponent: &Bound<'py, PyDict>,
        seed: u64,
        delay: (u16, u16),
        k: u32,
        fight_sample_rate: f32,
        judged_cost: f32,
        mirror: bool,
        extra_opponents: Option<Vec<Bound<'py, PyDict>>>,
        retries: u8,
    ) -> PyResult<Bound<'py, PyDict>> {
        let lrn = self.parse_agent(learner)?;
        let opp = self.parse_agent(opponent)?;
        let opts = PairedSelfPlayOpts { deals, learner: lrn, opponent: opp, seed, delay, k, fight_sample_rate, judged_cost, mirror };
        let extra = extra_opponents.unwrap_or_default().iter().map(|o| self.parse_agent(o)).collect::<PyResult<Vec<_>>>()?;
        let batch = py.detach(|| self.collector.collect_paired_league(opts, &extra, retries)).map_err(err)?;
        batch_to_pydict(py, batch)
    }

    #[pyo3(signature = (deals_per_game, player_a, player_b, seed=1, mirror=true))]
    fn duel<'py>(
        &self,
        py: Python<'py>,
        deals_per_game: usize,
        player_a: &Bound<'py, PyDict>,
        player_b: &Bound<'py, PyDict>,
        seed: u64,
        mirror: bool,
    ) -> PyResult<Bound<'py, PyList>> {
        self.duel_seeds(py, deals_per_game, player_a, player_b, vec![seed], mirror)
    }

    #[pyo3(signature = (deals_per_seed, player_a, player_b, seeds, mirror=true))]
    fn duel_seeds<'py>(
        &self,
        py: Python<'py>,
        deals_per_seed: usize,
        player_a: &Bound<'py, PyDict>,
        player_b: &Bound<'py, PyDict>,
        seeds: Vec<u64>,
        mirror: bool,
    ) -> PyResult<Bound<'py, PyList>> {
        let pa = self.parse_agent(player_a)?;
        let pb = self.parse_agent(player_b)?;
        let stats = py.detach(|| self.collector.duel_seeds(deals_per_seed, pa, pb, &seeds, mirror)).map_err(err)?;
        duel_rows(py, stats)
    }

    #[pyo3(signature = (deals_per_seed, player_a, player_b, groups, mirror=true))]
    fn duel_groups<'py>(
        &self,
        py: Python<'py>,
        deals_per_seed: usize,
        player_a: &Bound<'py, PyDict>,
        player_b: &Bound<'py, PyDict>,
        groups: Vec<(Vec<u64>, bool)>,
        mirror: bool,
    ) -> PyResult<Bound<'py, PyList>> {
        let pa = self.parse_agent(player_a)?;
        let pb = self.parse_agent(player_b)?;
        let groups: Vec<_> = groups.iter().map(|(seeds, swap)| (seeds.as_slice(), *swap)).collect();
        let stats = py.detach(|| self.collector.duel_groups(deals_per_seed, pa, pb, &groups, mirror)).map_err(err)?;
        let out = PyList::empty(py);
        for rows in stats {
            out.append(duel_rows(py, rows)?)?;
        }
        Ok(out)
    }
}

fn duel_rows(py: Python<'_>, stats: Vec<GameDuelStats>) -> PyResult<Bound<'_, PyList>> {
    let out = PyList::empty(py);
    for s in stats {
        let d = PyDict::new(py);
        d.set_item("game", s.game)?;
        d.set_item("deals", s.deals)?;
        d.set_item("a_both", s.a_both)?;
        d.set_item("b_both", s.b_both)?;
        d.set_item("split", s.split)?;
        d.set_item("draws", s.draws)?;
        d.set_item("a_wins", s.a_wins)?;
        d.set_item("b_wins", s.b_wins)?;
        d.set_item("truncated", s.truncated)?;
        d.set_item("a_hp_dealt", s.a_hp_dealt)?;
        d.set_item("b_hp_dealt", s.b_hp_dealt)?;
        d.set_item("avg_fight_ticks", s.avg_fight_ticks)?;
        out.append(d)?;
    }
    Ok(out)
}

/// Run the Rust `Network::forward` on one sample from a CSR batch (for PyTorch <-> Rust parity tests).
#[pyfunction]
fn hybrid_rust_forward<'py>(
    py: Python<'py>,
    weights_path: &str,
    batch: &Bound<'py, PyDict>,
    index: usize,
) -> PyResult<Bound<'py, PyDict>> {
    let bytes = std::fs::read(weights_path).map_err(|e| PyValueError::new_err(format!("{weights_path}: {e}")))?;
    let net = Network::from_safetensors(&bytes).map_err(PyValueError::new_err)?;
    let mut obs = Observation::new();
    let offsets = batch.get_item("offsets")?.unwrap().cast_into::<PyDict>()?;
    let pos = batch.get_item("pos")?.unwrap().cast_into::<PyDict>()?;
    let x = batch.get_item("x")?.unwrap().cast_into::<PyDict>()?;
    let ids = batch.get_item("ids")?.unwrap().cast_into::<PyDict>()?;
    for (si, set) in hspec::SETS.iter().enumerate() {
        let off_arr: PyReadonlyArrayDyn<'_, i32> = offsets.get_item(set.name)?.unwrap().extract()?;
        let pos_arr: PyReadonlyArrayDyn<'_, u8> = pos.get_item(set.name)?.unwrap().extract()?;
        let x_arr: PyReadonlyArrayDyn<'_, f32> = x.get_item(set.name)?.unwrap().extract()?;
        let ids_arr: PyReadonlyArrayDyn<'_, i32> = ids.get_item(set.name)?.unwrap().extract()?;
        let off = off_arr.as_slice()?;
        let p = pos_arr.as_slice()?;
        let xv = x_arr.as_slice()?;
        let iv = ids_arr.as_slice()?;
        let a = off[index] as usize;
        let b = off[index + 1] as usize;
        let dst = &mut obs.sets[si];
        for tok in a..b {
            let slot = p[tok] as usize;
            dst.mask[slot] = true;
            dst.x[slot * set.width..(slot + 1) * set.width].copy_from_slice(&xv[tok * set.width..(tok + 1) * set.width]);
            dst.ids[slot * set.ids..(slot + 1) * set.ids].copy_from_slice(&iv[tok * set.ids..(tok + 1) * set.ids]);
        }
    }
    let mut scratch = net.scratch();
    let out = net.forward(&obs, Heads::All, &mut scratch);
    let res = PyDict::new(py);
    res.set_item("value", out.value)?;
    res.set_item("hp_delta", out.hp_delta.unwrap())?;
    if let Some(vh) = out.v_hand {
        res.set_item("v_hand", vh)?;
    }
    if let Some((fl_hp, fl_win)) = net.eval_fast_leaf(&obs) {
        res.set_item("fast_leaf", Array1::from_vec(vec![fl_hp, fl_win]).into_pyarray(py))?;
    }
    if let Some(se) = net.eval_state_eval_full(&obs) {
        res.set_item("state_eval", Array1::from_vec(se[..3].to_vec()).into_pyarray(py))?;
        if net.has_state_eval_lt() {
            res.set_item("state_eval_lt", Array1::from_vec(se[3..5].to_vec()).into_pyarray(py))?;
        }
    }
    res.set_item("fight", Array1::from_vec(out.fight.unwrap().to_vec()).into_pyarray(py))?;
    res.set_item("opp", Array1::from_vec(out.opp.unwrap().to_vec()).into_pyarray(py))?;
    res.set_item("screen", Array1::from_vec(out.screen.unwrap().to_vec()).into_pyarray(py))?;
    Ok(res)
}

/// Run a named DAG graph directly from a `format_version=2` safetensors file on explicit
/// float and integer-ID numpy inputs (for exact PyTorch <-> Rust DAG parity tests).
#[pyfunction]
#[pyo3(signature = (weights_path, graph_name, inputs, id_inputs=None))]
fn dag_rust_eval<'py>(
    py: Python<'py>,
    weights_path: &str,
    graph_name: &str,
    inputs: &Bound<'py, PyDict>,
    id_inputs: Option<&Bound<'py, PyDict>>,
) -> PyResult<Bound<'py, PyList>> {
    use nettai_ai::dag::{DagScratch, GraphBundle, IdView, TensorView};
    let bytes = std::fs::read(weights_path).map_err(|e| PyValueError::new_err(format!("{weights_path}: {e}")))?;
    let bundle = GraphBundle::from_safetensors_bytes(&bytes).map_err(PyValueError::new_err)?;
    let g = bundle
        .get(graph_name)
        .ok_or_else(|| PyValueError::new_err(format!("no graph named {graph_name:?}")))?;

    let mut f_owned: Vec<(String, usize, usize, Vec<f32>)> = Vec::new();
    for (k, v) in inputs.iter() {
        let name: String = k.extract()?;
        let arr: PyReadonlyArrayDyn<'_, f32> = v.extract()?;
        let shape = arr.shape();
        let (rows, cols) = match shape {
            [c] => (1, *c),
            [r, c] => (*r, *c),
            _ => return Err(PyValueError::new_err(format!("input {name:?}: expected 1D or 2D array, got {shape:?}"))),
        };
        let data: Vec<f32> = arr.as_array().iter().copied().collect();
        f_owned.push((name, rows, cols, data));
    }
    let mut id_owned: Vec<(String, usize, usize, Vec<i32>)> = Vec::new();
    if let Some(idd) = id_inputs {
        for (k, v) in idd.iter() {
            let name: String = k.extract()?;
            let arr: PyReadonlyArrayDyn<'_, i32> = v.extract()?;
            let shape = arr.shape();
            let (rows, cols) = match shape {
                [c] => (1, *c),
                [r, c] => (*r, *c),
                _ => return Err(PyValueError::new_err(format!("id input {name:?}: expected 1D or 2D array, got {shape:?}"))),
            };
            let data: Vec<i32> = arr.as_array().iter().copied().collect();
            id_owned.push((name, rows, cols, data));
        }
    }

    let mut scratch = DagScratch::default();
    g.run(
        |name| {
            f_owned
                .iter()
                .find(|(n, _, _, _)| n == name)
                .map(|(_, r, c, d)| TensorView::new(*r, *c, d))
        },
        |name| {
            id_owned
                .iter()
                .find(|(n, _, _, _)| n == name)
                .map(|(_, r, c, d)| IdView::new(*r, *c, d))
        },
        &mut scratch,
    )
    .map_err(PyRuntimeError::new_err)?;

    let out = PyList::empty(py);
    for oi in 0..g.num_outputs() {
        let tb = g.output(&scratch, oi);
        let arr = Array2::from_shape_vec((tb.rows, tb.cols), tb.as_slice().to_vec())
            .map_err(|e| err(e.to_string()))?
            .into_pyarray(py);
        out.append(arr)?;
    }
    Ok(out)
}

#[pymodule]
fn nettai_gym(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<PyPool>()?;
    m.add_function(wrap_pyfunction!(hybrid_spec, m)?)?;
    m.add_function(wrap_pyfunction!(hybrid_rust_forward, m)?)?;
    m.add_function(wrap_pyfunction!(dag_rust_eval, m)?)?;
    m.add_function(wrap_pyfunction!(name_ids, m)?)?;
    m.add_function(wrap_pyfunction!(holdout_unit, m)?)?;
    Ok(())
}
