//! Pure data-driven DAG neural network runtime for `nettai-ai`.
//!
//! Zero hardcoded neural architectures live in Rust: every model graph
//! (`fight_root`, `custom_screen_root`, `leaf_eval`, `fight_rerank`, `custom_screen_rerank`,
//! `opp_predict`, `fight_prior`, `screen_prior`, `value_root`, `hp_delta`) is
//! compiled directly from `.safetensors` metadata (`"graphs"`) via [`crate::dag`].
//!
//! Future architecture changes (Transformers, ResNets, NNUEs, FiLM, DeepSets,
//! Cross-Action Attention, Temporal Delay Predictors, MoE) ship as pure
//! weight-only `.safetensors` releases without rebuilding `nettai`.

use crate::dag::{DagScratch, Graph, GraphBundle, GraphBundleDef, IdView, TensorView};
use crate::observe::{Observation, TEMPORAL_FEAT, TEMPORAL_FLOATS, TEMPORAL_FRAMES};
use crate::safetensors;
use crate::spec;
use nettai_netplay::rng::SplitMix64;
use std::cell::RefCell;
use std::collections::HashMap;

/// Pure-DAG weights format version.
pub const FORMAT_VERSION: u32 = 2;

/// Superset fight & custom-screen sensor dimensions exposed to DAG rerankers.
/// Columns `0..20` (fight) and `0..16` (screen) match the legacy `0.37` sensor layouts.
pub const EXT_FIGHT_SENSOR_DIM: usize = 32;
pub const EXT_FIGHT_SENSOR_FLOATS: usize = spec::FIGHT_ACTIONS * EXT_FIGHT_SENSOR_DIM;
pub const EXT_SCREEN_SENSOR_DIM: usize = 24;
pub const EXT_SCREEN_SENSOR_FLOATS: usize = spec::SCREEN_ACTIONS * EXT_SCREEN_SENSOR_DIM;

thread_local! {
    static DAG_SCRATCH: RefCell<(DagScratch, DagScratch)> = RefCell::new((DagScratch::default(), DagScratch::default()));
}

/// Which heads [`Network::forward`] should compute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heads {
    Value,
    FightRoot,
    CustomScreen,
    All,
}

/// Opaque output of a fight root evaluation (prior logits, opponent predictor, root value).
#[derive(Clone, Debug)]
pub struct FightRootOut {
    pub fight: [f32; spec::FIGHT_ACTIONS],
    pub opp: [f32; spec::FIGHT_ACTIONS],
    pub value: f32,
}

/// Opaque output of a custom-screen root evaluation (prior logits, root value).
#[derive(Clone, Debug)]
pub struct CustomScreenRootOut {
    pub screen: [f32; spec::SCREEN_ACTIONS],
    pub value: f32,
}

/// Opaque output of a rollout leaf evaluation (`screen`, `fight_win`, `fight`, optional long-term values).
#[derive(Clone, Copy, Debug, Default)]
pub struct LeafOut {
    pub screen: f32,
    pub fight_win: f32,
    pub fight: f32,
    pub lt_screen: f32,
    pub lt_fight: f32,
    pub has_lt: bool,
}

/// Output of [`Network::forward`].
#[derive(Clone, Debug, Default)]
pub struct Output {
    pub value: f32,
    pub hp_delta: Option<f32>,
    pub v_hand: Option<f32>,
    pub fight: Option<[f32; spec::FIGHT_ACTIONS]>,
    pub opp: Option<[f32; spec::FIGHT_ACTIONS]>,
    pub screen: Option<[f32; spec::SCREEN_ACTIONS]>,
}

/// Reusable per-thread scratch workspace for [`Network::forward`].
#[derive(Clone, Debug, Default)]
pub struct Scratch {
    dag: DagScratch,
    last_summary: Vec<f32>,
}

impl Scratch {
    /// Latest root summary vector produced by [`Network::forward`] (empty if graph omits summary).
    #[inline]
    pub fn summary(&self) -> &[f32] {
        &self.last_summary
    }
}

/// Pure data-driven neural network loaded from a `format_version = 2` `.safetensors` file.
///
/// Owns only compiled DAG graphs and opaque file metadata (per-difficulty search configs
/// and hyperparameters remain completely opaque to `net.rs`).
pub struct Network {
    graphs: GraphBundle,
    leaf_has_lt: bool,
    metadata: HashMap<String, String>,
}

fn need(ok: bool, why: impl FnOnce() -> String) -> Result<(), String> {
    if ok { Ok(()) } else { Err(why()) }
}

impl Network {
    pub fn from_safetensors(bytes: &[u8]) -> Result<Network, String> {
        let mut file = safetensors::parse(bytes).map_err(|e| format!("the weights: {e}"))?;
        let meta = file.metadata;
        let get = |k: &str| meta.get(k).map(String::as_str).ok_or_else(|| format!("the weights have no metadata {k}"));
        need(get("format_version")? == FORMAT_VERSION.to_string(), || {
            format!("weights format_version is {}, expected {FORMAT_VERSION}", meta["format_version"])
        })?;
        let ours = spec::hash();
        need(get("spec_hash")? == ours, || format!("weights spec_hash {} != encoder {ours}", meta["spec_hash"]))?;

        let mut defs: GraphBundleDef =
            serde_json::from_str(get("graphs")?).map_err(|e| format!("graphs JSON: {e}"))?;
        // Backward-compatible aliases for already-published 0.38-r1..r4 weights.
        if !defs.contains_key("custom_screen_root")
            && let Some(g) = defs.remove("screen_root")
        {
            defs.insert("custom_screen_root".into(), g);
        }
        if !defs.contains_key("custom_screen_rerank")
            && let Some(g) = defs.remove("screen_rerank")
        {
            defs.insert("custom_screen_rerank".into(), g);
        }
        let (graphs, used) = GraphBundle::load(&defs, &file.tensors)?;
        for name in used {
            file.tensors.remove(&name);
        }
        if let Some(extra) = file.tensors.keys().next() {
            return Err(format!("unread tensor in weights: {extra}"));
        }
        need(graphs.has("fight_root"), || "weights graphs missing required 'fight_root'".into())?;
        need(graphs.has("custom_screen_root"), || "weights graphs missing required 'custom_screen_root'".into())?;

        let leaf_has_lt = meta
            .get("leaf_has_lt")
            .map(|s| s == "1" || s.eq_ignore_ascii_case("true"))
            .unwrap_or_else(|| graphs.has("leaf_eval"));

        Ok(Network {
            graphs,
            leaf_has_lt,
            metadata: meta,
        })
    }

    pub fn scratch(&self) -> Scratch {
        Scratch::default()
    }

    /// Opaque metadata value lookup (e.g. embedded per-difficulty configs under `"levels"`).
    pub fn meta(&self, key: &str) -> Option<&str> {
        self.metadata.get(key).map(String::as_str)
    }

    /// Full opaque safetensors metadata map.
    pub fn metadata(&self) -> &HashMap<String, String> {
        &self.metadata
    }

    pub fn has_graph(&self, name: &str) -> bool {
        self.graphs.has(name)
    }

    pub fn has_leaf_eval(&self) -> bool {
        self.graphs.has("leaf_eval")
    }

    pub fn has_fight_rerank(&self) -> bool {
        self.graphs.has("fight_rerank")
    }

    pub fn has_custom_screen_rerank(&self) -> bool {
        self.graphs.has("custom_screen_rerank")
    }

    /// Opaque fight-root evaluation: internally runs `"fight_root"` and applies any embedded
    /// `"fight_prior"` / `"opp_predict"` overrides without exposing graph structure to search.
    pub fn fight_root(
        &self,
        obs: &Observation,
        temporal: &[f32; TEMPORAL_FLOATS],
        scratch: &mut Scratch,
    ) -> FightRootOut {
        let out = self.forward(obs, Heads::FightRoot, scratch);
        let mut fight = out.fight.unwrap_or([0.0; spec::FIGHT_ACTIONS]);
        let mut opp = out.opp.unwrap_or([0.0; spec::FIGHT_ACTIONS]);
        if self.graphs.has("fight_prior")
            && let Some(fp) = self.eval_fight_prior_dag(obs, temporal, Some(scratch.summary()))
        {
            fight = fp;
        }
        if self.graphs.has("opp_predict")
            && let Some(op) = self.eval_opp_dag(obs, temporal, Some(scratch.summary()))
        {
            opp = op;
        }
        FightRootOut { fight, opp, value: out.value }
    }

    /// Opaque custom-screen root evaluation: internally runs `"custom_screen_root"` and any embedded
    /// `"screen_prior"` override without exposing graph structure to search.
    pub fn custom_screen_root(
        &self,
        obs: &Observation,
        temporal: &[f32; TEMPORAL_FLOATS],
        scratch: &mut Scratch,
    ) -> CustomScreenRootOut {
        let out = self.forward(obs, Heads::CustomScreen, scratch);
        let mut screen = out.screen.unwrap_or([0.0; spec::SCREEN_ACTIONS]);
        if self.graphs.has("screen_prior")
            && let Some(sp) = self.eval_screen_prior_dag(obs, temporal, Some(scratch.summary()))
        {
            screen = sp;
        }
        CustomScreenRootOut { screen, value: out.value }
    }

    /// Opaque rollout leaf evaluation.
    pub fn eval_leaf(&self, obs: &Observation, temporal: &[f32; TEMPORAL_FLOATS]) -> Option<LeafOut> {
        let v = self.eval_leaf_with_temporal(obs, temporal)?;
        Some(LeafOut {
            screen: v[0],
            fight_win: v[1],
            fight: v[2],
            lt_screen: v[3],
            lt_fight: v[4],
            has_lt: self.leaf_has_lt,
        })
    }

    /// Opaque fight candidate reranking over `[20, 32]` extended sensors.
    pub fn rerank_fight(
        &self,
        obs: &Observation,
        temporal: &[f32; TEMPORAL_FLOATS],
        sensors: &[f32; EXT_FIGHT_SENSOR_FLOATS],
        valid_mask: u32,
        scratch: &Scratch,
    ) -> Option<[f32; spec::FIGHT_ACTIONS]> {
        self.eval_fight_rerank(obs, temporal, sensors, valid_mask, Some(scratch.summary()))
    }

    /// Opaque custom-screen candidate reranking over `[17, 24]` extended sensors.
    pub fn rerank_custom_screen(
        &self,
        obs: &Observation,
        temporal: &[f32; TEMPORAL_FLOATS],
        sensors: &[f32; EXT_SCREEN_SENSOR_FLOATS],
        valid_mask: u32,
    ) -> Option<[f32; spec::SCREEN_ACTIONS]> {
        self.eval_custom_screen_rerank(obs, temporal, sensors, valid_mask)
    }

    /// Execute a named DAG graph on `obs` + optional temporal history, sensors, summary, and leaf features.
    #[allow(clippy::too_many_arguments)]
    fn exec_graph<R>(
        &self,
        g: &Graph,
        obs: &Observation,
        temporal: &[f32; TEMPORAL_FLOATS],
        fight_sensors: Option<(&[f32; EXT_FIGHT_SENSOR_FLOATS], u32)>,
        screen_sensors: Option<(&[f32; EXT_SCREEN_SENSOR_FLOATS], u32)>,
        root_summary: Option<&[f32]>,
        leaf_features: Option<&[f32]>,
        scratch: &mut DagScratch,
        extract: impl FnOnce(&Graph, &DagScratch) -> Option<R>,
    ) -> Option<R> {
        let mut fight_mask_f = [0.0f32; spec::FIGHT_ACTIONS];
        if let Some((_, m)) = fight_sensors {
            for a in 0..spec::FIGHT_ACTIONS {
                if (m & (1u32 << a)) != 0 {
                    fight_mask_f[a] = 1.0;
                }
            }
        }
        let mut screen_mask_f = [0.0f32; spec::SCREEN_ACTIONS];
        if let Some((_, m)) = screen_sensors {
            for a in 0..spec::SCREEN_ACTIONS {
                if (m & (1u32 << a)) != 0 {
                    screen_mask_f[a] = 1.0;
                }
            }
        }
        let mut set_masks: [Vec<f32>; 9] = std::array::from_fn(|_| Vec::new());
        for (si, s) in spec::SETS.iter().enumerate() {
            let mname = format!("{}_mask", s.name);
            if g.input_names().iter().any(|n| n == &mname) {
                set_masks[si] = obs.sets[si].mask.iter().map(|&b| if b { 1.0 } else { 0.0 }).collect();
            }
        }
        let res = g.run(
            |inp| match inp {
                "temporal_hist" => Some(TensorView::new(TEMPORAL_FRAMES, TEMPORAL_FEAT, temporal)),
                "temporal_flat" => Some(TensorView::new(1, TEMPORAL_FLOATS, temporal)),
                "fight_sensors" => fight_sensors.map(|(s, _)| TensorView::new(spec::FIGHT_ACTIONS, EXT_FIGHT_SENSOR_DIM, s)),
                "fight_mask" => fight_sensors.map(|_| TensorView::new(spec::FIGHT_ACTIONS, 1, &fight_mask_f)),
                "screen_sensors" => screen_sensors.map(|(s, _)| TensorView::new(spec::SCREEN_ACTIONS, EXT_SCREEN_SENSOR_DIM, s)),
                "screen_mask" => screen_sensors.map(|_| TensorView::new(spec::SCREEN_ACTIONS, 1, &screen_mask_f)),
                "root_summary" => root_summary.map(|z| TensorView::new(1, z.len(), z)),
                "leaf_features" | "state_flat" => leaf_features.map(|f| TensorView::new(1, f.len(), f)),
                "general" => Some(TensorView::new(1, spec::SETS[spec::GENERAL].width, &obs.sets[spec::GENERAL].x)),
                "panels" => Some(TensorView::new(spec::SETS[spec::PANELS].count, spec::SETS[spec::PANELS].width, &obs.sets[spec::PANELS].x)),
                "objects" => Some(TensorView::new(spec::SETS[spec::OBJECTS].count, spec::SETS[spec::OBJECTS].width, &obs.sets[spec::OBJECTS].x)),
                "chips" => Some(TensorView::new(spec::SETS[spec::CHIPS].count, spec::SETS[spec::CHIPS].width, &obs.sets[spec::CHIPS].x)),
                "slots" => Some(TensorView::new(spec::SETS[spec::SLOTS].count, spec::SETS[spec::SLOTS].width, &obs.sets[spec::SLOTS].x)),
                "rules" => Some(TensorView::new(spec::SETS[spec::RULES].count, spec::SETS[spec::RULES].width, &obs.sets[spec::RULES].x)),
                "forms" => Some(TensorView::new(spec::SETS[spec::FORMS].count, spec::SETS[spec::FORMS].width, &obs.sets[spec::FORMS].x)),
                "opp_used" => Some(TensorView::new(spec::SETS[spec::OPP_USED].count, spec::SETS[spec::OPP_USED].width, &obs.sets[spec::OPP_USED].x)),
                "own_folder" => Some(TensorView::new(spec::SETS[spec::OWN_FOLDER].count, spec::SETS[spec::OWN_FOLDER].width, &obs.sets[spec::OWN_FOLDER].x)),
                "general_mask" => Some(TensorView::new(1, 1, &set_masks[spec::GENERAL])),
                "panels_mask" => Some(TensorView::new(spec::SETS[spec::PANELS].count, 1, &set_masks[spec::PANELS])),
                "objects_mask" => Some(TensorView::new(spec::SETS[spec::OBJECTS].count, 1, &set_masks[spec::OBJECTS])),
                "chips_mask" => Some(TensorView::new(spec::SETS[spec::CHIPS].count, 1, &set_masks[spec::CHIPS])),
                "slots_mask" => Some(TensorView::new(spec::SETS[spec::SLOTS].count, 1, &set_masks[spec::SLOTS])),
                "rules_mask" => Some(TensorView::new(spec::SETS[spec::RULES].count, 1, &set_masks[spec::RULES])),
                "forms_mask" => Some(TensorView::new(spec::SETS[spec::FORMS].count, 1, &set_masks[spec::FORMS])),
                "opp_used_mask" => Some(TensorView::new(spec::SETS[spec::OPP_USED].count, 1, &set_masks[spec::OPP_USED])),
                "own_folder_mask" => Some(TensorView::new(spec::SETS[spec::OWN_FOLDER].count, 1, &set_masks[spec::OWN_FOLDER])),
                _ => None,
            },
            |id_inp| match id_inp {
                "general_ids" => Some(IdView::new(1, spec::SETS[spec::GENERAL].ids, &obs.sets[spec::GENERAL].ids)),
                "panels_ids" => Some(IdView::new(spec::SETS[spec::PANELS].count, spec::SETS[spec::PANELS].ids, &obs.sets[spec::PANELS].ids)),
                "objects_ids" => Some(IdView::new(spec::SETS[spec::OBJECTS].count, spec::SETS[spec::OBJECTS].ids, &obs.sets[spec::OBJECTS].ids)),
                "chips_ids" => Some(IdView::new(spec::SETS[spec::CHIPS].count, spec::SETS[spec::CHIPS].ids, &obs.sets[spec::CHIPS].ids)),
                "slots_ids" => Some(IdView::new(spec::SETS[spec::SLOTS].count, spec::SETS[spec::SLOTS].ids, &obs.sets[spec::SLOTS].ids)),
                "rules_ids" => Some(IdView::new(spec::SETS[spec::RULES].count, spec::SETS[spec::RULES].ids, &obs.sets[spec::RULES].ids)),
                "forms_ids" => Some(IdView::new(spec::SETS[spec::FORMS].count, spec::SETS[spec::FORMS].ids, &obs.sets[spec::FORMS].ids)),
                "opp_used_ids" => Some(IdView::new(spec::SETS[spec::OPP_USED].count, spec::SETS[spec::OPP_USED].ids, &obs.sets[spec::OPP_USED].ids)),
                "own_folder_ids" => Some(IdView::new(spec::SETS[spec::OWN_FOLDER].count, spec::SETS[spec::OWN_FOLDER].ids, &obs.sets[spec::OWN_FOLDER].ids)),
                _ => None,
            },
            scratch,
        );
        if res.is_err() {
            return None;
        }
        extract(g, scratch)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_named_tls<R>(
        &self,
        name: &str,
        obs: &Observation,
        temporal: &[f32; TEMPORAL_FLOATS],
        fight_sensors: Option<(&[f32; EXT_FIGHT_SENSOR_FLOATS], u32)>,
        screen_sensors: Option<(&[f32; EXT_SCREEN_SENSOR_FLOATS], u32)>,
        root_summary: Option<&[f32]>,
        extract: impl FnOnce(&Graph, &DagScratch) -> Option<R>,
    ) -> Option<R> {
        let g = self.graphs.get(name)?;
        let need_leaf = g.input_names().iter().any(|n| n == "leaf_features" || n == "state_flat");
        DAG_SCRATCH.with(|cell| {
            let mut pair = cell.borrow_mut();
            let (main_sc, leaf_sc) = &mut *pair;
            let leaf_feat_slice: Option<&[f32]> = if need_leaf {
                if let Some(lg) = self.graphs.get("leaf_eval")
                    && lg.num_outputs() >= 2
                    && self
                        .exec_graph(lg, obs, temporal, None, None, None, None, leaf_sc, |_, _| Some(()))
                        .is_some()
                {
                    Some(lg.output(leaf_sc, 1).as_slice())
                } else {
                    None
                }
            } else {
                None
            };
            self.exec_graph(
                g,
                obs,
                temporal,
                fight_sensors,
                screen_sensors,
                root_summary,
                leaf_feat_slice,
                main_sc,
                extract,
            )
        })
    }

    /// Run root policy/value heads purely through the loaded DAG entrypoints.
    pub fn forward(&self, obs: &Observation, heads: Heads, scratch: &mut Scratch) -> Output {
        let zero_t = [0.0f32; TEMPORAL_FLOATS];
        let mut out = Output::default();
        scratch.last_summary.clear();

        if matches!(heads, Heads::Value) {
            if let Some(vg) = self.graphs.get("value_root") {
                if let Some(v) = self.exec_graph(vg, obs, &zero_t, None, None, None, None, &mut scratch.dag, |g, sc| {
                    g.output(sc, 0).as_slice().first().copied()
                }) {
                    out.value = v;
                    return out;
                }
            }
        }

        if matches!(heads, Heads::FightRoot | Heads::All | Heads::Value)
            && let Some(fg) = self.graphs.get("fight_root")
        {
            let res = self.exec_graph(fg, obs, &zero_t, None, None, None, None, &mut scratch.dag, |g, sc| {
                let mut f_arr = [0.0f32; spec::FIGHT_ACTIONS];
                let mut o_arr = [0.0f32; spec::FIGHT_ACTIONS];
                let fs = g.output(sc, 0).as_slice();
                if fs.len() < spec::FIGHT_ACTIONS {
                    return None;
                }
                f_arr.copy_from_slice(&fs[..spec::FIGHT_ACTIONS]);
                if g.num_outputs() >= 2 {
                    let os = g.output(sc, 1).as_slice();
                    if os.len() >= spec::FIGHT_ACTIONS {
                        o_arr.copy_from_slice(&os[..spec::FIGHT_ACTIONS]);
                    }
                }
                let val = if g.num_outputs() >= 3 {
                    g.output(sc, 2).as_slice().first().copied().unwrap_or(0.0)
                } else {
                    0.0
                };
                let sum = if g.num_outputs() >= 4 {
                    Some(g.output(sc, 3).as_slice().to_vec())
                } else {
                    None
                };
                Some((f_arr, o_arr, val, sum))
            });
            if let Some((f_arr, o_arr, val, sum)) = res {
                out.value = val;
                out.fight = Some(f_arr);
                out.opp = Some(o_arr);
                if let Some(z) = sum {
                    scratch.last_summary = z;
                }
            }
        }

        if matches!(heads, Heads::CustomScreen | Heads::All)
            && let Some(sg) = self.graphs.get("custom_screen_root")
        {
            let res = self.exec_graph(sg, obs, &zero_t, None, None, None, None, &mut scratch.dag, |g, sc| {
                let mut s_arr = [0.0f32; spec::SCREEN_ACTIONS];
                let ss = g.output(sc, 0).as_slice();
                if ss.len() < spec::SCREEN_ACTIONS {
                    return None;
                }
                s_arr.copy_from_slice(&ss[..spec::SCREEN_ACTIONS]);
                let val = if g.num_outputs() >= 2 {
                    g.output(sc, 1).as_slice().first().copied().unwrap_or(0.0)
                } else {
                    0.0
                };
                let sum = if g.num_outputs() >= 3 {
                    Some(g.output(sc, 2).as_slice().to_vec())
                } else {
                    None
                };
                Some((s_arr, val, sum))
            });
            if let Some((s_arr, val, sum)) = res {
                out.screen = Some(s_arr);
                if matches!(heads, Heads::CustomScreen) {
                    out.value = val;
                    if let Some(z) = sum {
                        scratch.last_summary = z;
                    }
                }
            }
        }

        if matches!(heads, Heads::All) {
            if let Some(hg) = self.graphs.get("hp_delta") {
                out.hp_delta = self.exec_graph(hg, obs, &zero_t, None, None, Some(&scratch.last_summary), None, &mut scratch.dag, |g, sc| {
                    g.output(sc, 0).as_slice().first().copied()
                });
            }
            if let Some(vhg) = self.graphs.get("v_hand") {
                out.v_hand = self.exec_graph(vhg, obs, &zero_t, None, None, Some(&scratch.last_summary), None, &mut scratch.dag, |g, sc| {
                    g.output(sc, 0).as_slice().first().copied()
                });
            }
            if out.hp_delta.is_none() {
                out.hp_delta = Some(out.value);
            }
        }

        out
    }

    /// Keep legacy `has_state_eval_lt` helper for Python bridge parity checks.
    pub fn has_state_eval_lt(&self) -> bool {
        self.graphs.has("leaf_eval") && self.leaf_has_lt
    }

    /// Evaluate `"leaf_eval"` DAG (`[v_screen, v_fight_win, v_fight_cf, lt_screen, lt_fight]`).
    pub fn eval_leaf_with_temporal(&self, obs: &Observation, temporal: &[f32; TEMPORAL_FLOATS]) -> Option<[f32; 5]> {
        self.run_named_tls("leaf_eval", obs, temporal, None, None, None, |g, sc| {
            let s = g.output(sc, 0).as_slice();
            if s.len() < 3 {
                return None;
            }
            let mut out = [0.0f32; 5];
            let n = s.len().min(5);
            out[..n].copy_from_slice(&s[..n]);
            Some(out)
        })
    }

    /// Evaluate `"leaf_eval"` DAG with zeroed temporal history (`[v_screen, v_fight_win, v_fight_cf]`).
    pub fn eval_state_eval(&self, obs: &Observation) -> Option<[f32; 3]> {
        let full = self.eval_leaf_with_temporal(obs, &[0.0; TEMPORAL_FLOATS])?;
        Some([full[0], full[1], full[2]])
    }

    /// Evaluate `"leaf_eval"` DAG with zeroed temporal history (`[v_screen, v_fight_win, v_fight_cf, lt_screen, lt_fight]`).
    pub fn eval_state_eval_full(&self, obs: &Observation) -> Option<[f32; 5]> {
        self.eval_leaf_with_temporal(obs, &[0.0; TEMPORAL_FLOATS])
    }

    /// Legacy fast-leaf adapter mapping `"leaf_eval"` `[v_screen, v_fight_cf]`.
    pub fn eval_fast_leaf(&self, obs: &Observation) -> Option<(f32, f32)> {
        let full = self.eval_state_eval_full(obs)?;
        Some((full[0], 1.0))
    }

    /// Evaluate `"fight_rerank"` DAG on `[20, 32]` extended sensors + temporal history + optional summary/leaf features.
    pub fn eval_fight_rerank(
        &self,
        obs: &Observation,
        temporal: &[f32; TEMPORAL_FLOATS],
        sensors: &[f32; EXT_FIGHT_SENSOR_FLOATS],
        valid_mask: u32,
        root_summary: Option<&[f32]>,
    ) -> Option<[f32; spec::FIGHT_ACTIONS]> {
        self.run_named_tls("fight_rerank", obs, temporal, Some((sensors, valid_mask)), None, root_summary, |g, sc| {
            let s = g.output(sc, 0).as_slice();
            if s.len() < spec::FIGHT_ACTIONS {
                return None;
            }
            let mut out = [0.0f32; spec::FIGHT_ACTIONS];
            out.copy_from_slice(&s[..spec::FIGHT_ACTIONS]);
            Some(out)
        })
    }

    /// Evaluate `"custom_screen_rerank"` DAG on `[17, 24]` extended sensors + temporal history + optional leaf features.
    pub fn eval_custom_screen_rerank(
        &self,
        obs: &Observation,
        temporal: &[f32; TEMPORAL_FLOATS],
        sensors: &[f32; EXT_SCREEN_SENSOR_FLOATS],
        valid_mask: u32,
    ) -> Option<[f32; spec::SCREEN_ACTIONS]> {
        self.run_named_tls("custom_screen_rerank", obs, temporal, None, Some((sensors, valid_mask)), None, |g, sc| {
            let s = g.output(sc, 0).as_slice();
            if s.len() < spec::SCREEN_ACTIONS {
                return None;
            }
            let mut out = [0.0f32; spec::SCREEN_ACTIONS];
            out.copy_from_slice(&s[..spec::SCREEN_ACTIONS]);
            Some(out)
        })
    }

    /// Optional `"opp_predict"` DAG entrypoint returning `[20]` opponent action/movement logits.
    pub fn eval_opp_dag(
        &self,
        obs: &Observation,
        temporal: &[f32; TEMPORAL_FLOATS],
        root_summary: Option<&[f32]>,
    ) -> Option<[f32; spec::FIGHT_ACTIONS]> {
        self.run_named_tls("opp_predict", obs, temporal, None, None, root_summary, |g, sc| {
            let s = g.output(sc, 0).as_slice();
            if s.len() < spec::FIGHT_ACTIONS {
                return None;
            }
            let mut out = [0.0f32; spec::FIGHT_ACTIONS];
            out.copy_from_slice(&s[..spec::FIGHT_ACTIONS]);
            Some(out)
        })
    }

    /// Optional `"fight_prior"` DAG entrypoint returning `[20]` fight policy prior logits.
    pub fn eval_fight_prior_dag(
        &self,
        obs: &Observation,
        temporal: &[f32; TEMPORAL_FLOATS],
        root_summary: Option<&[f32]>,
    ) -> Option<[f32; spec::FIGHT_ACTIONS]> {
        self.run_named_tls("fight_prior", obs, temporal, None, None, root_summary, |g, sc| {
            let s = g.output(sc, 0).as_slice();
            if s.len() < spec::FIGHT_ACTIONS {
                return None;
            }
            let mut out = [0.0f32; spec::FIGHT_ACTIONS];
            out.copy_from_slice(&s[..spec::FIGHT_ACTIONS]);
            Some(out)
        })
    }

    /// Optional `"screen_prior"` DAG entrypoint returning `[17]` custom-screen policy prior logits.
    pub fn eval_screen_prior_dag(
        &self,
        obs: &Observation,
        temporal: &[f32; TEMPORAL_FLOATS],
        root_summary: Option<&[f32]>,
    ) -> Option<[f32; spec::SCREEN_ACTIONS]> {
        self.run_named_tls("screen_prior", obs, temporal, None, None, root_summary, |g, sc| {
            let s = g.output(sc, 0).as_slice();
            if s.len() < spec::SCREEN_ACTIONS {
                return None;
            }
            let mut out = [0.0f32; spec::SCREEN_ACTIONS];
            out.copy_from_slice(&s[..spec::SCREEN_ACTIONS]);
            Some(out)
        })
    }

    /// Extract live telemetry panel-attention and activation bars from the latest forward summary.
    pub fn extract_viz(&self, obs: &Observation, side: u8, s: &Scratch) -> ([f32; 18], [f32; 32]) {
        let mut pa = [0.0f32; 18];
        let pbuf = &obs.sets[spec::PANELS];
        let pw = spec::SETS[spec::PANELS].width;
        for i in 0..18 {
            if !pbuf.mask[i] {
                continue;
            }
            let row = i / 6;
            let col = i % 6;
            let disp_col = if (side & 1) == 1 { 5 - col } else { col };
            let hl = pbuf.x[i * pw + spec::panels::highlight].abs();
            let atk = pbuf.x[i * pw + spec::panels::attacked].abs();
            pa[row * 6 + disp_col] = (0.15 + 0.5 * hl + 0.5 * atk).clamp(0.0, 1.0);
        }
        let mut act = [0.0f32; 32];
        if !s.last_summary.is_empty() {
            let mx = s
                .last_summary
                .iter()
                .take(32)
                .map(|v| v.abs())
                .fold(1e-6f32, f32::max);
            for (dst, &v) in act.iter_mut().zip(s.last_summary.iter().take(32)) {
                *dst = (v.abs() / mx).clamp(0.0, 1.0);
            }
        }
        (pa, act)
    }
}

/// Sample or greedily choose a finite action index from `logits`.
pub fn choose(logits: &[f32], temperature: f32, epsilon: f32, greedy: bool, rng: &mut SplitMix64) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    let mut legal_count = 0usize;
    for (i, &l) in logits.iter().enumerate() {
        if l.is_finite() {
            legal_count += 1;
            if best.is_none_or(|(_, b)| l > b) {
                best = Some((i, l));
            }
        }
    }
    let (best_i, max_l) = best?;
    if legal_count == 1 {
        return Some(best_i);
    }
    let u = ((rng.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64));
    if epsilon > 0.0 && (u as f32) < epsilon {
        let pick = (rng.next_u64() as usize) % legal_count;
        return logits.iter().enumerate().filter(|(_, l)| l.is_finite()).nth(pick).map(|(i, _)| i);
    }
    if greedy {
        return Some(best_i);
    }
    let inv_t = 1.0 / temperature.max(1e-4);
    let mut sum = 0.0f64;
    for &l in logits {
        if l.is_finite() {
            sum += (((l - max_l) * inv_t) as f64).exp();
        }
    }
    let mut target = (((rng.next_u64() >> 11) as f64) * (1.0 / ((1u64 << 53) as f64))) * sum;
    let mut last = best_i;
    for (i, &l) in logits.iter().enumerate() {
        if l.is_finite() {
            last = i;
            target -= (((l - max_l) * inv_t) as f64).exp();
            if target <= 0.0 {
                return Some(i);
            }
        }
    }
    Some(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pure_dag_network_loads_and_runs_all_heads() {
        let gw = spec::SETS[spec::GENERAL].width;
        let fight_w = vec![0.01f32; spec::FIGHT_ACTIONS * gw];
        let opp_w = vec![-0.01f32; spec::FIGHT_ACTIONS * gw];
        let scr_w = vec![0.02f32; spec::SCREEN_ACTIONS * gw];
        let leaf_w = vec![0.005f32; 5 * gw];

        let mut header_map = serde_json::Map::new();
        let mut data_bytes: Vec<u8> = Vec::new();
        let mut add_t = |name: &str, shape: &[usize], vals: &[f32]| {
            let start = data_bytes.len();
            for &v in vals {
                data_bytes.extend_from_slice(&v.to_le_bytes());
            }
            let end = data_bytes.len();
            header_map.insert(
                name.to_string(),
                serde_json::json!({ "dtype": "F32", "shape": shape, "data_offsets": [start, end] }),
            );
        };
        add_t("f_w", &[spec::FIGHT_ACTIONS, gw], &fight_w);
        add_t("o_w", &[spec::FIGHT_ACTIONS, gw], &opp_w);
        add_t("s_w", &[spec::SCREEN_ACTIONS, gw], &scr_w);
        add_t("l_w", &[5, gw], &leaf_w);

        let graphs = serde_json::json!({
            "fight_root": {
                "inputs": ["general"],
                "nodes": [
                    { "op": "linear", "src": 0, "weight": "f_w" },
                    { "op": "linear", "src": 0, "weight": "o_w" }
                ],
                "outputs": [1, 2]
            },
            "custom_screen_root": {
                "inputs": ["general"],
                "nodes": [
                    { "op": "linear", "src": 0, "weight": "s_w" }
                ],
                "outputs": [1]
            },
            "leaf_eval": {
                "inputs": ["general"],
                "nodes": [
                    { "op": "linear", "src": 0, "weight": "l_w" }
                ],
                "outputs": [1]
            }
        });
        let level_json = serde_json::json!({
            "name": "hard", "delay": 8, "k": 4, "temperature": 0.01, "epsilon": 0.0,
            "greedy": true, "candidates": 8, "horizon": 52, "cap": 540, "prior": 0.01,
            "two_ply": true, "custom_screen_lookahead": 6
        });
        let levels = serde_json::json!({
            "easy": level_json, "normal": level_json, "hard": level_json
        });
        header_map.insert(
            "__metadata__".to_string(),
            serde_json::json!({
                "format_version": "2",
                "spec_hash": spec::hash(),
                "k": "4",
                "screen_decisions": "24",
                "pure_hp_value_scale": "2.0",
                "levels": levels.to_string(),
                "graphs": graphs.to_string(),
            }),
        );
        let h_str = serde_json::to_string(&serde_json::Value::Object(header_map)).unwrap();
        let hb = h_str.as_bytes();
        let mut bytes = Vec::with_capacity(8 + hb.len() + data_bytes.len());
        bytes.extend_from_slice(&(hb.len() as u64).to_le_bytes());
        bytes.extend_from_slice(hb);
        bytes.extend_from_slice(&data_bytes);

        let net = Network::from_safetensors(&bytes).expect("load pure-DAG network");
        assert!(net.has_leaf_eval());
        assert_eq!(net.meta("pure_hp_value_scale"), Some("2.0"));
        let mut obs = Observation::new();
        obs.sets[spec::GENERAL].mask[0] = true;
        obs.sets[spec::GENERAL].x[0] = 1.0;
        let mut sc = net.scratch();
        let out = net.forward(&obs, Heads::All, &mut sc);
        assert!(out.fight.unwrap().iter().all(|v| v.is_finite()));
        assert!(out.opp.unwrap().iter().all(|v| v.is_finite()));
        assert!(out.screen.unwrap().iter().all(|v| v.is_finite()));
        assert!(net.eval_state_eval_full(&obs).unwrap().iter().all(|v| v.is_finite()));
    }

    /// Verifies a `NETTAI_AI_WEIGHTS` safetensors file loads cleanly and has Easy/Normal/Hard.
    #[test]
    #[ignore]
    fn weights_to_publish_play_at_three_levels() {
        let path = std::env::var("NETTAI_AI_WEIGHTS").expect("NETTAI_AI_WEIGHTS must be set");
        let bytes = std::fs::read(&path).expect("read weights");
        let net = Network::from_safetensors(&bytes).expect("parse weights");
        for lvl in ["easy", "normal", "hard"] {
            assert!(crate::search::SearchConfig::from_network(&net, lvl).is_ok(), "missing level {lvl}");
        }
        let obs = Observation::new();
        let mut scratch = net.scratch();
        let out = net.forward(&obs, Heads::All, &mut scratch);
        assert!(out.value.is_finite());
        assert!(out.fight.unwrap().iter().all(|v| v.is_finite()));
        assert!(out.opp.unwrap().iter().all(|v| v.is_finite()));
    }
}
