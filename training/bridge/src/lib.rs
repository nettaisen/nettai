//! `nettai_gym`: the Python trainer's view of nettai-training's pool
//! (docs/design/training-ai.md §6.6).
//!
//! ```python
//! import nettai_gym
//! pool = nettai_gym.Pool(games=["exe6", "exe5", "exe4"], envs=256, threads=8, seed=1)
//! spec = pool.spec()        # sets in order, their counts, widths and features; the spec's hash
//! buf = pool.buffers()      # numpy views of the pool's own memory, refilled by every step
//! pool.step(actions)        # int32 [E, 2], read where buf["phase"] != 0
//! ```
//!
//! The arrays `buffers()` gives are views of memory the pool owns (each
//! keeps the pool alive): no copy is made, and a step changes what they
//! show. `step` lets go of the GIL while the workers run.

use nettai_training::builds::{Holdout, HoldoutMode};
use nettai_training::env::{Config, Controller};
use nettai_training::hybrid::collector::{
    CollectOpts, CollectedBatch, CollectorConfig, HeuristicLevel, HybridCollector, PairedSelfPlayOpts, ScreenCfOpts, SeatAgent,
};
use nettai_training::hybrid::net::{HybridKnobs, HybridNet};
use nettai_training::hybrid::spec as hspec;
use nettai_training::pool::{Pool, PoolConfig};
use nettai_training::{names, spec};
use numpy::ndarray::{Array1, Array2, ArrayView, IxDyn};
use numpy::{Element, IntoPyArray, PyArrayDyn, PyReadonlyArrayDyn};
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

fn err(e: String) -> PyErr {
    PyRuntimeError::new_err(e)
}

/// The pool, as Python holds it.
#[pyclass(name = "Pool", module = "nettai_gym")]
struct PyPool {
    pool: Mutex<Pool>,
}

impl PyPool {
    fn pool(&self) -> std::sync::MutexGuard<'_, Pool> {
        self.pool.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// A numpy view of `len` elements at `ptr`, shaped `shape`, kept alive by
/// `owner`.
///
/// SAFETY: `ptr` is `len` elements of the pool's buffers, which `owner`
/// (the pool) keeps where they are for its life.
unsafe fn view<'py, T: Element>(owner: &Bound<'py, PyPool>, ptr: *const T, len: usize, shape: &[usize]) -> Bound<'py, PyArrayDyn<T>> {
    assert_eq!(shape.iter().product::<usize>(), len, "a buffer's shape");
    unsafe {
        let a = ArrayView::from_shape_ptr(IxDyn(shape), ptr);
        PyArrayDyn::borrow_from_array(&a, owner.clone().into_any())
    }
}

#[pymethods]
impl PyPool {
    #[new]
    #[pyo3(signature = (games, envs=256, threads=8, seed=1, content=None, k=4, delay=(6, 30), max_fight_ticks=18000, hp=None, chip_holdout=(0.0, 0, "exclude".to_string()), practice=0.25, randomize=0.75, full_lists=0.5, combos=0.3, cache=None, builders=0, mirror=false, fixed_builds=0, landed_bonus=0.0, teacher_rate=0.0, teacher_margin=0.02, searcher=None))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        py: Python<'_>,
        games: Vec<String>,
        envs: usize,
        threads: usize,
        seed: u64,
        content: Option<std::path::PathBuf>,
        k: u32,
        delay: (u16, u16),
        max_fight_ticks: u32,
        hp: Option<(u16, u16)>,
        chip_holdout: (f64, u64, String),
        practice: f64,
        randomize: f64,
        full_lists: f64,
        combos: f64,
        cache: Option<std::path::PathBuf>,
        builders: usize,
        mirror: bool,
        fixed_builds: u32,
        landed_bonus: f32,
        teacher_rate: f32,
        teacher_margin: f32,
        searcher: Option<std::path::PathBuf>,
    ) -> PyResult<PyPool> {
        if k == 0 || delay.0 > delay.1 || hp.is_some_and(|(lo, hi)| lo == 0 || lo > hi) {
            return Err(PyValueError::new_err(format!("k {k}, delay {delay:?}, hp {hp:?}: k is at least 1, each range low to high, HP above 0")));
        }
        // (The lookahead's player's network, from an exported weights file.)
        let searcher = match searcher {
            Some(path) => {
                let bytes = std::fs::read(&path).map_err(|e| PyValueError::new_err(format!("{}: {e}", path.display())))?;
                let net = nettai_training::net::Net::from_safetensors(&bytes).map_err(PyValueError::new_err)?;
                Some(nettai_training::env::SearcherNet { net: std::sync::Arc::new(net), search: Default::default() })
            }
            None => None,
        };
        let env = Config { k, delay, max_fight_ticks, hp, holdout: holdout(chip_holdout)?, practice, randomize, full_lists, combos, mirror, fixed_builds, landed_bonus, teacher_rate, teacher_margin, searcher, ..Config::default() };
        let cfg = PoolConfig { games, envs, threads, seed, content, env, cache, builders };
        let pool = py.detach(|| Pool::new(cfg)).map_err(err)?;
        Ok(PyPool { pool: Mutex::new(pool) })
    }

    /// The observation's layout (§6.6): the spec's hash, the names'
    /// buckets, the actions, and each set's count, width, ids and features,
    /// in the sets' order.
    fn spec<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let d = PyDict::new(py);
        d.set_item("hash", spec::hash())?;
        d.set_item("buckets", names::BUCKETS)?;
        d.set_item("fight_actions", spec::FIGHT_ACTIONS)?;
        d.set_item("screen_actions", spec::SCREEN_ACTIONS)?;
        d.set_item("form_entries", spec::FORM_ENTRIES)?;
        d.set_item("probed_keys", spec::PROBED_KEYS.to_vec())?;
        let chips = PyDict::new(py);
        chips.set_item("hand", (0, spec::HAND_TOKENS))?;
        chips.set_item("used", (spec::USED_TOKEN, 1))?;
        d.set_item("chip_tokens", chips)?;
        d.set_item("fingerprint", spec::FINGERPRINT)?;
        d.set_item("fingerprint_features", spec::fingerprint::FIELDS.to_vec())?;
        d.set_item("games", self.pool().games().to_vec())?;
        // (What the envs use, which the weights record: the ticks a fight
        // decision holds, the decisions on a custom screen before only OK.)
        let cfg = self.pool().config().clone();
        d.set_item("k", cfg.k)?;
        d.set_item("screen_decisions", cfg.screen_decisions)?;
        let sets = PyDict::new(py);
        for s in spec::SETS {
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

    /// The buffers (§6.6), as numpy views of the pool's memory.
    fn buffers<'py>(this: &Bound<'py, Self>) -> PyResult<Bound<'py, PyDict>> {
        let py = this.py();
        let d = PyDict::new(py);
        let me = this.borrow();
        let mut pool = me.pool();
        let b = pool.buffers_mut();
        let e = b.envs;
        let (x, ids, mask) = (PyDict::new(py), PyDict::new(py), PyDict::new(py));
        // SAFETY: each view is of a buffer of the pool's, whole, which the
        // pool keeps where it is while it lives (the view keeps it alive).
        unsafe {
            for (k, s) in spec::SETS.iter().enumerate() {
                x.set_item(s.name, view(this, b.x[k].as_ptr(), b.x[k].len(), &[e, 2, s.count, s.width]))?;
                ids.set_item(s.name, view(this, b.ids[k].as_ptr(), b.ids[k].len(), &[e, 2, s.count, s.ids]))?;
                mask.set_item(s.name, view(this, b.mask[k].as_ptr(), b.mask[k].len(), &[e, 2, s.count]))?;
            }
            d.set_item("x", x)?;
            d.set_item("ids", ids)?;
            d.set_item("mask", mask)?;
            d.set_item("phase", view(this, b.phase.as_ptr(), b.phase.len(), &[e, 2]))?;
            d.set_item("legal_fight", view(this, b.legal_fight.as_ptr(), b.legal_fight.len(), &[e, 2, spec::FIGHT_ACTIONS]))?;
            d.set_item("legal_screen", view(this, b.legal_screen.as_ptr(), b.legal_screen.len(), &[e, 2, spec::SCREEN_ACTIONS]))?;
            d.set_item("teacher", view(this, b.teacher.as_ptr(), b.teacher.len(), &[e, 2]))?;
            d.set_item("hp_gain", view(this, b.hp_gain.as_ptr(), b.hp_gain.len(), &[e, 2]))?;
            d.set_item("done", view(this, b.done.as_ptr(), b.done.len(), &[e]))?;
            d.set_item("truncated", view(this, b.truncated.as_ptr(), b.truncated.len(), &[e]))?;
            d.set_item("ending", view(this, b.ending.as_ptr(), b.ending.len(), &[e]))?;
            d.set_item("result", view(this, b.result.as_ptr(), b.result.len(), &[e, 2]))?;
            d.set_item("game", view(this, b.game.as_ptr(), b.game.len(), &[e]))?;
            d.set_item("delay", view(this, b.delay.as_ptr(), b.delay.len(), &[e, 2]))?;
        }
        Ok(d)
    }

    /// Apply `actions` (int32 `[E, 2]`, read where the last step asked a
    /// seat) and step every env to its next decision, the GIL let go.
    fn step(&self, py: Python<'_>, actions: PyReadonlyArrayDyn<'_, i32>) -> PyResult<()> {
        let actions: Vec<i32> = actions.as_array().iter().copied().collect();
        py.detach(|| self.pool().step(&actions)).map_err(err)
    }

    /// Who plays seat `seat` of envs `envs` from their next round:
    /// "policy", "still", "mover", "masher", "shooter" or "dodger".
    fn set_seat(&self, envs: Vec<usize>, seat: usize, controller: &str) -> PyResult<()> {
        let c: Controller = nettai_training::pool::controller(controller).map_err(|e| PyValueError::new_err(e))?;
        self.pool().set_seat(&envs, seat, c).map_err(err)
    }

    /// The reaction delay seat `seat` of envs `envs` plays at from their
    /// next round, in ticks (None: drawn again).
    #[pyo3(signature = (envs, seat, ticks=None))]
    fn set_delay(&self, envs: Vec<usize>, seat: usize, ticks: Option<u16>) -> PyResult<()> {
        self.pool().set_delay(&envs, seat, ticks).map_err(err)
    }

    /// Envs `envs` dealt the same rounds from `key` from their next round
    /// (None: each from its own draws): evaluation's duplicate matches.
    #[pyo3(signature = (envs, key=None))]
    fn set_deal(&self, envs: Vec<usize>, key: Option<u64>) -> PyResult<()> {
        self.pool().set_deal(&envs, key).map_err(err)
    }

    /// The ticks seat `seat` of envs `envs` holds a fight decision from
    /// their next round (None: the env's k): a network meets another
    /// trained at another k each at its own.
    #[pyo3(signature = (envs, seat, k=None))]
    fn set_k(&self, envs: Vec<usize>, seat: usize, k: Option<u32>) -> PyResult<()> {
        self.pool().set_k(&envs, seat, k).map_err(err)
    }

    /// Both sides' base HP drawn from `lo` to `hi` each round (where the
    /// navi takes one), from the next rounds; `set_hp(None)`: each side's as
    /// its build has it (the creator's, the default).
    #[pyo3(signature = (lo, hi=None))]
    fn set_hp(&self, lo: Option<u16>, hi: Option<u16>) -> PyResult<()> {
        let hp = lo.map(|lo| (lo, hi.unwrap_or(lo)));
        self.pool().set_hp(hp).map_err(err)
    }

    /// The chips held out of training from the next rounds: those a folder
    /// may hold whose key's number with `seed` is below `fraction`
    /// (`nettai_gym.holdout_unit`); `mode` "exclude" (random builds never
    /// use them) or "favor" (folders lean toward them: about half a
    /// folder's draws).
    fn set_chip_holdout(&self, fraction: f64, seed: u64, mode: String) -> PyResult<()> {
        let h = holdout((fraction, seed, mode))?;
        self.pool().set_chip_holdout(h).map_err(err)
    }

    /// The rounds ended since the last call (§9's measures): each
    /// `{"env", "ticks", "seats": [dict, dict], ...}`, a seat's dict its
    /// "result" (+1, -1, 0) and its measures.
    fn round_stats<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyList>> {
        let stats = self.pool().round_stats().map_err(err)?;
        let out = PyList::empty(py);
        for r in stats {
            let d = PyDict::new(py);
            d.set_item("env", r.env)?;
            d.set_item("ticks", r.ticks)?;
            d.set_item("game", &r.game)?;
            d.set_item("fight_ticks", r.fight_ticks)?;
            d.set_item("screens", r.screens)?;
            d.set_item("truncated", r.truncated)?;
            d.set_item("ending", r.ending)?;
            d.set_item("error", r.error.clone())?;
            d.set_item("full_gauge", r.full_gauge)?;
            d.set_item("folder_order", r.folder_order)?;
            let seats = PyList::empty(py);
            for s in 0..2 {
                let seat = PyDict::new(py);
                seat.set_item("result", r.result[s])?;
                seat.set_item("controller", &r.controllers[s])?;
                seat.set_item("navi", &r.navis[s])?;
                seat.set_item("delay", r.delay[s])?;
                seat.set_item("max_hp", r.max_hp[s])?;
                seat.set_item("hp_lost", r.hp_lost[s])?;
                seat.set_item("hits_taken", r.hits_taken[s])?;
                seat.set_item("chips_used", r.chips_used[s])?;
                seat.set_item("attack_chips", r.attack_chips[s])?;
                seat.set_item("attacks_landed", r.attacks_landed[s])?;
                seat.set_item("chips_picked", r.chips_picked[s])?;
                seat.set_item("steps", r.steps[s])?;
                seat.set_item("steps_back", r.steps_back[s])?;
                seat.set_item("forms_taken", r.forms_taken[s])?;
                seat.set_item("forms_entered", r.forms_entered[s])?;
                seat.set_item("form_ticks", r.form_ticks[s])?;
                // (A folder seeded with a pair: the pair, and what came of it.)
                seat.set_item("pair", r.pair[s].clone())?;
                seat.set_item("pair_picked", r.pair_picked[s])?;
                seat.set_item("pair_ordered", r.pair_ordered[s])?;
                seat.set_item("pair_used", r.pair_used[s])?;
                seat.set_item("payoff_damage", r.payoff_damage[s])?;
                seats.append(seat)?;
            }
            d.set_item("seats", seats)?;
            out.append(d)?;
        }
        Ok(out)
    }

    /// Where the envs' time went (nanoseconds) and what they did, summed.
    fn profile<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let p = self.pool().profile();
        let d = PyDict::new(py);
        d.set_item("encode_ns", p.encode)?;
        d.set_item("reset_ns", p.reset)?;
        d.set_item("probe_ns", p.probe)?;
        d.set_item("prepare_ns", p.prepare)?;
        d.set_item("ticks", p.ticks)?;
        d.set_item("decisions", p.decisions)?;
        d.set_item("rounds", p.rounds)?;
        d.set_item("teach_ns", p.teach)?;
        Ok(d)
    }

    /// The pairs of chips each game's fingerprints found (a setup, a
    /// payoff, the condition, the ratio), by game.
    fn pairs<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let pool = self.pool();
        let d = PyDict::new(py);
        for (name, pairs) in pool.pairs() {
            let list = PyList::empty(py);
            for (setup, payoff, condition, ratio) in pairs {
                list.append((setup, payoff, condition, ratio))?;
            }
            d.set_item(name, list)?;
        }
        Ok(d)
    }
}

/// A chip holdout from Python's `(fraction, seed, mode)`.
fn holdout((fraction, seed, mode): (f64, u64, String)) -> PyResult<Holdout> {
    let mode = HoldoutMode::named(&mode).ok_or_else(|| PyValueError::new_err(format!("chip holdout mode {mode:?}: \"exclude\" or \"favor\"")))?;
    if !(0.0..=1.0).contains(&fraction) {
        return Err(PyValueError::new_err(format!("a fraction held out of {fraction}: 0 to 1")));
    }
    Ok(Holdout { fraction, seed, mode })
}

/// A chip key's number in [0, 1) with `seed`: the chip is held out where it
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

/// Observation spec dictionary for the stateless Hybrid AI (`nettai-hybrid-ai`).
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

/// Multi-threaded Hybrid self-play collector and duplicate-deal evaluator.
#[pyclass(name = "HybridPool", module = "nettai_gym")]
struct PyHybridPool {
    collector: HybridCollector,
    net_cache: Mutex<HashMap<String, (std::time::SystemTime, Arc<HybridNet>)>>,
}

impl PyHybridPool {
    fn load_net(&self, path: &str) -> PyResult<Arc<HybridNet>> {
        let meta = std::fs::metadata(path).map_err(|e| PyValueError::new_err(format!("{path}: {e}")))?;
        let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        let mut cache = self.net_cache.lock().unwrap_or_else(|p| p.into_inner());
        if let Some((cached_t, net)) = cache.get(path)
            && *cached_t == mtime
        {
            return Ok(net.clone());
        }
        let bytes = std::fs::read(path).map_err(|e| PyValueError::new_err(format!("{path}: {e}")))?;
        let net = Arc::new(HybridNet::from_safetensors(&bytes).map_err(PyValueError::new_err)?);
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
                    .ok_or_else(|| PyValueError::new_err("hybrid agent missing 'weights'"))?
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
                let mut knobs: HybridKnobs = net
                    .level(&lvl)
                    .ok_or_else(|| PyValueError::new_err(format!("weights {path} have no level {lvl:?}")))?
                    .clone();
                if let Some(ov) = spec.get_item("overrides")? {
                    let ov = ov.cast::<PyDict>()?;
                    if let Some(v) = ov.get_item("delay")? { knobs.delay = v.extract()?; }
                    if let Some(v) = ov.get_item("k")? { knobs.k = v.extract()?; }
                    if let Some(v) = ov.get_item("temperature")? { knobs.temperature = v.extract()?; }
                    if let Some(v) = ov.get_item("epsilon")? { knobs.epsilon = v.extract()?; }
                    if let Some(v) = ov.get_item("greedy")? { knobs.greedy = v.extract()?; }
                    if let Some(v) = ov.get_item("candidates")? { knobs.candidates = v.extract()?; }
                    if let Some(v) = ov.get_item("opp_branches")? { knobs.opp_branches = v.extract()?; }
                    if let Some(v) = ov.get_item("horizon")? { knobs.horizon = v.extract()?; }
                    if let Some(v) = ov.get_item("cap")? { knobs.cap = v.extract()?; }
                    if let Some(v) = ov.get_item("prior")? { knobs.prior = v.extract()?; }
                    if let Some(v) = ov.get_item("two_ply")? { knobs.two_ply = v.extract()?; }
                    if let Some(v) = ov.get_item("screen_lookahead")? { knobs.screen_lookahead = v.extract()?; }
                    if let Some(v) = ov.get_item("evade_weight")? { knobs.evade_weight = v.extract()?; }
                    if let Some(v) = ov.get_item("combo_4way")? { knobs.combo_4way = v.extract()?; }
                    if let Some(v) = ov.get_item("leaf_v_weight")? { knobs.leaf_v_weight = v.extract()?; }
                    if let Some(v) = ov.get_item("leaf_v_clamp")? { knobs.leaf_v_clamp = v.extract()?; }
                }
                Ok(SeatAgent::Hybrid { net, knobs, search_temp })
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
    for (si, set) in hspec::SETS.iter().enumerate() {
        let ps = &batch.sets[si];
        let m = ps.pos.len();
        offsets.set_item(set.name, Array1::from_vec(ps.offsets.clone()).into_pyarray(py))?;
        pos.set_item(set.name, Array1::from_vec(ps.pos.clone()).into_pyarray(py))?;
        x.set_item(set.name, Array2::from_shape_vec((m, set.width), ps.x.clone()).map_err(|e| err(e.to_string()))?.into_pyarray(py))?;
        ids.set_item(set.name, Array2::from_shape_vec((m, set.ids), ps.ids.clone()).map_err(|e| err(e.to_string()))?.into_pyarray(py))?;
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
impl PyHybridPool {
    #[new]
    #[pyo3(signature = (games, threads=8, content=None, randomize=0.75, full_lists=0.5, max_fight_ticks=18000, practice=0.25))]
    fn new(
        py: Python<'_>,
        games: Vec<String>,
        threads: usize,
        content: Option<std::path::PathBuf>,
        randomize: f64,
        full_lists: f64,
        max_fight_ticks: u32,
        practice: f64,
    ) -> PyResult<PyHybridPool> {
        let cfg = CollectorConfig { games, threads, content, randomize, full_lists, max_fight_ticks, practice };
        let collector = py.detach(|| HybridCollector::new(cfg)).map_err(err)?;
        Ok(PyHybridPool { collector, net_cache: Mutex::new(HashMap::new()) })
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
    fn collect_screen_cf<'py>(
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
        let opts = ScreenCfOpts { rounds, agent: ag, opponent: opp, seed, max_candidates, rollout_ticks, cf_temp };
        let batch = py.detach(|| self.collector.collect_screen_cf(opts)).map_err(err)?;
        batch_to_pydict(py, batch)
    }

    #[pyo3(signature = (deals, learner, opponent, seed=1, delay=(8, 8), k=4, fight_sample_rate=0.25, judged_cost=0.75, mirror=false))]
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
    ) -> PyResult<Bound<'py, PyDict>> {
        let lrn = self.parse_agent(learner)?;
        let opp = self.parse_agent(opponent)?;
        let opts = PairedSelfPlayOpts { deals, learner: lrn, opponent: opp, seed, delay, k, fight_sample_rate, judged_cost, mirror };
        let batch = py.detach(|| self.collector.collect_paired_selfplay(opts)).map_err(err)?;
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
        let pa = self.parse_agent(player_a)?;
        let pb = self.parse_agent(player_b)?;
        let stats = py.detach(|| self.collector.duel(deals_per_game, pa, pb, seed, mirror)).map_err(err)?;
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
}

/// Run the Rust `HybridNet::forward` on one sample from a CSR batch (for PyTorch <-> Rust parity tests).
#[pyfunction]
fn hybrid_rust_forward<'py>(
    py: Python<'py>,
    weights_path: &str,
    batch: &Bound<'py, PyDict>,
    index: usize,
) -> PyResult<Bound<'py, PyDict>> {
    let bytes = std::fs::read(weights_path).map_err(|e| PyValueError::new_err(format!("{weights_path}: {e}")))?;
    let net = HybridNet::from_safetensors(&bytes).map_err(PyValueError::new_err)?;
    let mut obs = nettai_training::hybrid::observe::HybridObs::new();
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
    let out = net.forward(&obs, nettai_training::hybrid::net::HybridHeads::All, &mut scratch);
    let res = PyDict::new(py);
    res.set_item("value", out.value)?;
    res.set_item("hp_delta", out.hp_delta.unwrap())?;
    if let Some(vh) = out.v_hand {
        res.set_item("v_hand", vh)?;
    }
    if let Some((fl_hp, fl_win)) = net.eval_fast_leaf(&obs) {
        res.set_item("fast_leaf", Array1::from_vec(vec![fl_hp, fl_win]).into_pyarray(py))?;
    }
    res.set_item("fight", Array1::from_vec(out.fight.unwrap().to_vec()).into_pyarray(py))?;
    res.set_item("opp", Array1::from_vec(out.opp.unwrap().to_vec()).into_pyarray(py))?;
    res.set_item("screen", Array1::from_vec(out.screen.unwrap().to_vec()).into_pyarray(py))?;
    Ok(res)
}

#[pymodule]
fn nettai_gym(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<PyPool>()?;
    m.add_class::<PyHybridPool>()?;
    m.add_function(wrap_pyfunction!(hybrid_spec, m)?)?;
    m.add_function(wrap_pyfunction!(hybrid_rust_forward, m)?)?;
    m.add_function(wrap_pyfunction!(name_ids, m)?)?;
    m.add_function(wrap_pyfunction!(holdout_unit, m)?)?;
    Ok(())
}
