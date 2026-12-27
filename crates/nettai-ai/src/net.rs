//! Stateless multi-head forward pass for `nettai-ai`:
//! - Per-set normalized MLP + type embedding + summed dual-hash name embeddings
//! - `L` pre-LayerNorm Transformer blocks over non-`pool_only` present tokens
//! - Final LayerNorm + multi-head attention pool + direct single-token reads -> `z`
//! - Five heads from `z` (and `slot_tok` for screen pointer):
//!   1. `value` (`tanh` in `[-1, 1]`) — fast leaf-only path [`Heads::Value`]
//!   2. `hp_delta` (auxiliary short-horizon HP delta, training signal)
//!   3. `fight` (`[20]` fight policy prior logits)
//!   4. `opp` (`[20]` opponent action prediction logits)
//!   5. `screen` (`[17]` = 12 slot pointer logits + 5 form-list entry logits)
//!
//! Plain f32 loops with 8-lane chunked dot products (auto-vectorized on NEON,
//! AVX, and Wasm). Matches `training/nettai_ai/hybrid_model.py` within `1e-4`.

use crate::observe::Observation;
use crate::spec;
use crate::safetensors;
use crate::names;
use nettai_netplay::rng::SplitMix64;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const FORMAT_VERSION: u32 = 1;

/// Per-difficulty inference & search parameters stored in weights metadata.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SearchConfig {
    pub name: String,
    pub delay: u16,
    pub k: u32,
    pub temperature: f32,
    pub epsilon: f32,
    pub greedy: bool,
    /// Top-K fight candidates rolled out (`0` = pure policy, no lookahead).
    pub candidates: usize,
    /// Undimmed ticks per rollout.
    pub horizon: u32,
    /// Hard total tick cap per rollout (allows dimming sequences to complete).
    pub cap: u32,
    /// Weight of `log pi(a)` added to leaf `V(leaf)` when scoring candidates.
    pub prior: f32,
    /// Whether to run 2-ply follow-up checks on top pure-movement candidates.
    pub two_ply: bool,
    /// Top-M legal custom-screen choices to evaluate with 1-step lookahead (`0` = pure screen head).
    pub custom_screen_lookahead: usize,
    /// Adversarial evasion-check weight in `[0, 1]` (`0` = stationary-opponent rollouts only).
    #[serde(default)]
    pub evade_weight: f32,
    /// Weight on `StateEval` / `FastLeaf` strategic leaf residual (`0` = off).
    #[serde(default)]
    pub leaf_v_weight: f32,
    /// Defensive threat minimax weight in `[0, 1]` on publicly visible opponent B-charge / held-buster threat (`0` = off).
    #[serde(default)]
    pub threat_weight: f32,
    /// Number of top static custom-screen candidate hands to preview with a pure-engine micro-rollout (`0` = off).
    #[serde(default)]
    pub custom_screen_sim_k: usize,
    /// Undimmed fight ticks for each custom-screen micro-rollout preview (default `160` when `custom_screen_sim_k > 0`).
    #[serde(default)]
    pub custom_screen_sim_ticks: u32,
    /// Blend weight on custom-screen micro-rollout net HP/KO return added to static hand value (`0` = off).
    #[serde(default)]
    pub custom_screen_sim_weight: f32,
    /// Enable pure-simulator 2-step align inside `custom_screen_micro_rollout` when 0/1-step align finds no hit.
    #[serde(default)]
    pub custom_screen_sim_2step: bool,
    /// Bellman TD-T long-term continuation weight (`eval_lt_out[1]`, `tanh(x/2)`) at the end of `custom_screen_micro_rollout`.
    #[serde(default)]
    pub custom_screen_sim_lt_weight: f32,
    /// Weight on lean simultaneous 2-player quantal-minimax fight search over top-5 actions x top-3 opp moves (`0` = off).
    #[serde(default)]
    pub sim_2p_weight: f32,
}

#[derive(Deserialize)]
struct Architecture {
    format_version: u32,
    model: ModelArch,
    spec: SpecArch,
    activation: String,
    layer_norm_eps: f64,
    slots: usize,
    entries: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelArch {
    d: usize,
    heads: usize,
    layers: usize,
    ffn: usize,
    token_hidden: usize,
    summary: usize,
    head_hidden: usize,
    pointer_hidden: usize,
    pool_heads: usize,
    norm_clip: f32,
    pointer_set: String,
    pool_only: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SpecArch {
    hash: String,
    buckets: usize,
    fight_actions: usize,
    opp_actions: usize,
    screen_actions: usize,
    sets: Vec<SetArch>,
    #[serde(default)]
    split: HashMap<String, Vec<(String, usize, usize)>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetArch {
    name: String,
    count: usize,
    width: usize,
    ids: usize,
}

struct Linear {
    w: Vec<f32>,
    b: Vec<f32>,
    rows: usize,
    cols: usize,
}

struct Norm {
    w: Vec<f32>,
    b: Vec<f32>,
    eps: f32,
}

struct SetNet {
    name: String,
    source: usize,
    first: usize,
    count: usize,
    width: usize,
    ids: usize,
    pool_only: bool,
    mean: Vec<f32>,
    inv_std: Vec<f32>,
    fc1: Linear,
    fc2: Linear,
    type_emb: Vec<f32>,
}

struct Block {
    ln1: Norm,
    q: Linear,
    k: Linear,
    v: Linear,
    o: Linear,
    ln2: Norm,
    ff1: Linear,
    ff2: Linear,
}

/// Which heads [`Network::forward`] should compute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Heads {
    /// Leaf evaluation during lookahead: computes `value` only (fastest).
    Value,
    /// Fight decision root: computes `value`, `fight`, and `opp`.
    FightRoot,
    /// Custom screen decision: computes `value` and `screen`.
    Screen,
    /// Custom screen hand evaluation: computes `value` and `v_hand` only.
    ScreenValue,
    /// All five heads (parity tests & debugging).
    All,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Output {
    pub value: f32,
    pub hp_delta: Option<f32>,
    pub v_hand: Option<f32>,
    pub fight: Option<[f32; spec::FIGHT_ACTIONS]>,
    pub opp: Option<[f32; spec::FIGHT_ACTIONS]>,
    pub screen: Option<[f32; spec::SCREEN_ACTIONS]>,
}

/// Reusable scratch buffers for zero-allocation inference.
#[derive(Default)]
pub struct Scratch {
    t: Vec<f32>,
    at: Vec<(usize, usize)>,
    slot_at: Vec<Option<usize>>,
    single_at: Vec<Option<usize>>,
    xn: Vec<f32>,
    th: Vec<f32>,
    a: Vec<f32>,
    q: Vec<f32>,
    k: Vec<f32>,
    v: Vec<f32>,
    o: Vec<f32>,
    w: Vec<f32>,
    ff: Vec<f32>,
    row: Vec<f32>,
    scores: Vec<f32>,
    pool_in: Vec<f32>,
    z: Vec<f32>,
    hh: Vec<f32>,
    pc: Vec<f32>,
    pu: Vec<f32>,
}

/// Column-major FastLeaf weights. Walk the input once and update independent outputs
/// in parallel, preserving the original bias-first accumulation order in each lane.
struct LeafLinear<const N: usize> {
    columns: Vec<[f32; N]>,
    bias: [f32; N],
}

impl<const N: usize> LeafLinear<N> {
    fn pack(l: Linear) -> Self {
        assert_eq!(l.rows, N);
        let mut columns = vec![[0.0; N]; l.cols];
        for (i, row) in l.w.chunks_exact(l.cols).enumerate() {
            for (column, &w) in columns.iter_mut().zip(row) {
                column[i] = w;
            }
        }
        Self { columns, bias: l.b.try_into().unwrap() }
    }

    #[inline]
    fn relu(&self, x: &[f32], embedding: &[f32], out: &mut [f32]) {
        debug_assert_eq!(x.len(), self.columns.len());
        debug_assert_eq!(out.len(), N);
        let mut acc = self.bias;
        for (a, &e) in acc.iter_mut().zip(embedding) {
            *a += e;
        }
        for (column, &v) in self.columns.iter().zip(x) {
            if v == 0.0 {
                continue;
            }
            // Only token projections (including their zero name embedding) clamp raw inputs.
            let v = if embedding.is_empty() { v } else { v.clamp(-5.0, 5.0) };
            for j in 0..N {
                acc[j] += column[j] * v;
            }
        }
        for (y, a) in out.iter_mut().zip(acc) {
            *y = a.max(0.0);
        }
    }

    #[inline]
    fn relu_add(&self, x: &[f32], residual: &[f32], out: &mut [f32]) {
        debug_assert_eq!(x.len(), self.columns.len());
        debug_assert_eq!(out.len(), N);
        debug_assert_eq!(residual.len(), N);
        let mut acc = self.bias;
        for (column, &v) in self.columns.iter().zip(x) {
            if v == 0.0 {
                continue;
            }
            for j in 0..N {
                acc[j] += column[j] * v;
            }
        }
        for j in 0..N {
            out[j] = (acc[j] + residual[j]).max(0.0);
        }
    }
}

/// Ultra-fast HP-blind, name-embedded NNUE-style strategic leaf critic (`<0.06ms` on 1 CPU core).
struct FastLeaf {
    names: Vec<f32>,
    panel: LeafLinear<24>,
    obj: LeafLinear<32>,
    hand: LeafLinear<32>,
    form: LeafLinear<16>,
    opp: LeafLinear<16>,
    fc1: LeafLinear<256>,
    fc2: LeafLinear<128>,
    out: Linear,
}

/// Spatial-Interaction NNUE strategic leaf critic (`~0.07ms` on 1 CPU core):
/// preserves exact 3×6 spatial panel grid (`18×16` + mean/max), top-3 individual hand chips + sum + enemy used chip,
/// separate `own_form` / `enemy_form` slots, wider object/opp encoders, and residual `512→256→256→2` MLP.
struct FastLeafV2 {
    names: Vec<f32>,
    panel: Linear,
    obj: Linear,
    hand: Linear,
    form: Linear,
    opp: Linear,
    fc1: Linear,
    fc2: Linear,
    fc3: Linear,
    out: Linear,
}

/// Decoupled long-term strategic trunk (`eval_lt_*`): trained strictly on full-game outcomes so
/// long-horizon planning (Cross conservation, bug fixes, late-game survival) never pollutes the
/// tactical CRN trunk (`eval_fc1..3`). Supports standard (`256->128`) and scaled (`384->192`, `512->256`).
enum StateEvalLt {
    W256 { fc1: LeafLinear<256>, fc2: LeafLinear<128>, out: Linear },
    W384 { fc1: LeafLinear<384>, fc2: LeafLinear<192>, out: Linear },
    W512 { fc1: LeafLinear<512>, fc2: LeafLinear<256>, out: Linear },
}

/// Residual MLP trunk for `StateEval` (`eval_fc1..3`, `eval_out`), supporting standard `512->256->256`
/// and scaled `768->384->384` / `1024->512->512` widths with full const-generic SIMD auto-vectorization.
enum StateEvalMlp {
    W512 { fc1: LeafLinear<512>, fc2: LeafLinear<256>, fc3: LeafLinear<256>, out: Linear },
    W768 { fc1: LeafLinear<768>, fc2: LeafLinear<384>, fc3: LeafLinear<384>, out: Linear },
    W1024 { fc1: LeafLinear<1024>, fc2: LeafLinear<512>, fc3: LeafLinear<512>, out: Linear },
}

/// Board/status/form/hand-conditioned FiLM modulation (`eval_film_*`) for `StateEval v3/v4/v5`:
/// multiplicatively gates every individual hand slot, form embedding, and (v4) own-folder token
/// against the current board, statuses/auras, panels, forms, hand summary, and (v5) undiluted
/// own/enemy Navi embeddings (`~6us` per leaf).
struct StateEvalFilm {
    ctx: LeafLinear<64>,
    hand: Linear,
    form: Linear,
    folder: Option<Linear>,
    navi: Option<Linear>,
}

/// HP-aware Spatial + 5-chip-order NNUE state evaluator (`eval_*`):
/// unmasked HP on general & player objects, 3x6 panel grid, all 5 ordered hand chips + sum + used,
/// separate own/enemy + reserve available forms, (v5) explicit separated own/enemy Navi + non-Navi
/// object embeddings, column-major `LeafLinear` residual `512->256->256->3` MLP plus optional
/// decoupled long-term strategic trunk (`eval_lt_*` -> `[v_lt_screen, v_lt_fight]`)
/// and optional v3/v4/v5 hand/form/folder FiLM cross-interaction (`eval_film_*`).
pub const SENSOR_DIM: usize = 16;
pub const SCREEN_SENSOR_FLOATS: usize = spec::SCREEN_ACTIONS * SENSOR_DIM;
pub const DUAL_FIGHT_SENSOR_DIM: usize = 20;
pub const DUAL_FIGHT_SENSOR_FLOATS: usize = spec::FIGHT_ACTIONS * DUAL_FIGHT_SENSOR_DIM;

/// Compact Dual-Branch Residual Sensor-RL head (`dsrl_*` / `dscr_*`):
///   Branch A (Pure-Physics): act1(64) -> act2(64) -> phys1(64) -> phys2(1)
///   Branch B (64-dim State Bottleneck): state1(64)+LN -> ctx1(128) -> ctx2(1)
///   delta[a] = delta_phys[a] + delta_ctx[a]
struct DualSensorRlHead {
    s_dim: usize,
    n_act: usize,
    act1: Linear,
    act2: Linear,
    phys1: Linear,
    phys2: Linear,
    state1: Linear,
    state1_ln: Norm,
    ctx1: Linear,
    ctx2: Linear,
}

struct StateEval {
    names: Vec<f32>,
    panel: LeafLinear<16>,
    obj: LeafLinear<48>,
    hand: LeafLinear<32>,
    form: LeafLinear<24>,
    opp: LeafLinear<24>,
    folder: LeafLinear<24>,
    has_avail_forms: bool,
    has_folder_max: bool,
    has_navi_split: bool,
    mlp: StateEvalMlp,
    lt: Option<StateEvalLt>,
    film: Option<StateEvalFilm>,
}

/// Loaded stateless network.
pub struct Network {
    d: usize,
    heads: usize,
    clip: f32,
    pool_heads: usize,
    summary: usize,
    sets: Vec<SetNet>,
    names: Vec<f32>,
    blocks: Vec<Block>,
    ln_f: Norm,
    pool_score: Linear,
    pool_out: Linear,
    singles: Vec<usize>,
    pointer: usize,
    value1: Linear,
    value2: Linear,
    hp_scale: f32,
    pure_hp_value: bool,
    hp1: Linear,
    hp2: Linear,
    vhand: Option<(Linear, Linear)>,
    fast_leaf: Option<FastLeaf>,
    fast_leaf_v2: Option<FastLeafV2>,
    state_eval: Option<StateEval>,
    dual_fight_rl: Option<DualSensorRlHead>,
    dual_screen_rl: Option<DualSensorRlHead>,
    fight1: Linear,
    fight2: Linear,
    opp1: Linear,
    opp2: Linear,
    entry1: Linear,
    entry2: Linear,
    ptr1: Linear,
    ptr2: Linear,
    levels: Vec<SearchConfig>,
    k: u32,
    screen_decisions: u16,
    tokens: usize,
    transformer_tokens: usize,
    metadata: HashMap<String, String>,
}

struct Weights<'a>(HashMap<String, safetensors::Tensor<'a>>);

impl Weights<'_> {
    fn take(&mut self, name: &str, shape: &[usize]) -> Result<Vec<f32>, String> {
        let t = self.0.remove(name).ok_or_else(|| format!("the weights have no {name}"))?;
        if t.shape != shape {
            return Err(format!("{name} is {:?}, architecture says {shape:?}", t.shape));
        }
        t.f32s().map_err(|e| format!("{name}: {e}"))
    }

    fn linear(&mut self, prefix: &str, rows: usize, cols: usize) -> Result<Linear, String> {
        Ok(Linear {
            w: self.take(&format!("{prefix}.weight"), &[rows, cols])?,
            b: self.take(&format!("{prefix}.bias"), &[rows])?,
            rows,
            cols,
        })
    }

    fn norm(&mut self, prefix: &str, d: usize, eps: f32) -> Result<Norm, String> {
        Ok(Norm {
            w: self.take(&format!("{prefix}.weight"), &[d])?,
            b: self.take(&format!("{prefix}.bias"), &[d])?,
            eps,
        })
    }
}

fn need(ok: bool, why: impl FnOnce() -> String) -> Result<(), String> {
    if ok { Ok(()) } else { Err(why()) }
}

impl Network {
    pub fn from_safetensors(bytes: &[u8]) -> Result<Network, String> {
        let file = safetensors::parse(bytes).map_err(|e| format!("the weights: {e}"))?;
        let meta = file.metadata;
        let get = |k: &str| meta.get(k).map(String::as_str).ok_or_else(|| format!("the weights have no metadata {k}"));
        need(get("format_version")? == FORMAT_VERSION.to_string(), || {
            format!("weights format_version is {}, expected {FORMAT_VERSION}", meta["format_version"])
        })?;
        let ours = spec::hash();
        need(get("spec_hash")? == ours, || format!("weights spec_hash {} != encoder {ours}", meta["spec_hash"]))?;
        let arch: Architecture = serde_json::from_str(get("architecture")?).map_err(|e| format!("architecture JSON: {e}"))?;
        need(arch.format_version == FORMAT_VERSION, || "architecture format_version mismatch".into())?;
        need(arch.spec.hash == ours, || "architecture spec_hash mismatch".into())?;
        need(arch.activation == "relu", || format!("unsupported activation {}", arch.activation))?;
        need(arch.spec.buckets == names::BUCKETS as usize, || "bucket count mismatch".into())?;
        need(
            arch.spec.fight_actions == spec::FIGHT_ACTIONS
                && arch.spec.opp_actions == spec::FIGHT_ACTIONS
                && arch.spec.screen_actions == spec::SCREEN_ACTIONS,
            || "action counts mismatch".into(),
        )?;

        let levels_map: HashMap<String, SearchConfig> = serde_json::from_str(get("levels")?).map_err(|e| format!("levels JSON: {e}"))?;
        let mut levels: Vec<SearchConfig> = levels_map.into_values().collect();
        levels.sort_by(|a, b| a.name.cmp(&b.name));
        for l in &levels {
            need(l.temperature > 0.0 && (0.0..=1.0).contains(&l.epsilon) && l.k > 0, || format!("invalid knobs for level {}", l.name))?;
        }
        let k: u32 = get("k")?.parse().map_err(|e| format!("weights k: {e}"))?;
        let screen_decisions: u16 = get("screen_decisions")?.parse().map_err(|e| format!("weights screen_decisions: {e}"))?;
        need(k > 0, || "weights k is 0".into())?;

        let m = &arch.model;
        let (d, eps) = (m.d, arch.layer_norm_eps as f32);
        need(d > 0 && m.heads > 0 && d % m.heads == 0, || format!("d {d} not divisible by {} heads", m.heads))?;

        let mut covered: Vec<Vec<bool>> = spec::SETS.iter().map(|s| vec![false; s.count]).collect();
        let mut w = Weights(file.tensors);
        let mut sets = Vec::new();
        for s in &arch.spec.sets {
            let part = arch.spec.split.iter().find_map(|(source, parts)| parts.iter().find(|p| p.0 == s.name).map(|p| (source.as_str(), p.1, p.2)));
            let (source, first, count) = part.unwrap_or((s.name.as_str(), 0, s.count));
            let src = spec::SETS.iter().position(|e| e.name == source).ok_or_else(|| format!("unknown set source {source}"))?;
            let e = spec::SETS[src];
            need(count == s.count && first + count <= e.count && s.width == e.width && s.ids == e.ids, || {
                format!("set {} shape mismatch against {source}", s.name)
            })?;
            for c in &mut covered[src][first..first + count] {
                need(!*c, || format!("duplicate coverage of set {source}"))?;
                *c = true;
            }
            let p = format!("enc.{}", s.name);
            sets.push(SetNet {
                name: s.name.clone(),
                source: src,
                first,
                count,
                width: s.width,
                ids: s.ids,
                pool_only: m.pool_only.contains(&s.name),
                mean: w.take(&format!("{p}.norm_mean"), &[s.width])?,
                inv_std: w.take(&format!("{p}.norm_inv_std"), &[s.width])?,
                fc1: w.linear(&format!("{p}.fc1"), m.token_hidden, s.width)?,
                fc2: w.linear(&format!("{p}.fc2"), d, m.token_hidden)?,
                type_emb: w.take(&format!("{p}.type_emb"), &[d])?,
            });
        }
        for (i, c) in covered.iter().enumerate() {
            need(c.iter().all(|&c| c), || format!("uncovered tokens in {}", spec::SETS[i].name))?;
        }
        for name in &m.pool_only {
            need(sets.iter().any(|s| &s.name == name), || format!("unknown pool_only set {name}"))?;
        }
        let pointer = sets.iter().position(|s| s.name == m.pointer_set).ok_or_else(|| format!("no pointer set {}", m.pointer_set))?;
        need(!sets[pointer].pool_only, || "pointer set cannot be pool_only".into())?;
        need(sets[pointer].count == spec::SLOT_TOKENS && arch.slots == spec::SLOT_TOKENS && arch.entries == spec::FORM_ENTRIES, || {
            "pointer set slot/entry mismatch".into()
        })?;
        let singles: Vec<usize> = (0..sets.len()).filter(|&i| sets[i].count == 1).collect();
        let names_w = w.take("names.weight", &[arch.spec.buckets, d])?;
        let mut blocks = Vec::new();
        for layer in 0..m.layers {
            let p = format!("blocks.{layer}");
            blocks.push(Block {
                ln1: w.norm(&format!("{p}.ln1"), d, eps)?,
                q: w.linear(&format!("{p}.q"), d, d)?,
                k: w.linear(&format!("{p}.k"), d, d)?,
                v: w.linear(&format!("{p}.v"), d, d)?,
                o: w.linear(&format!("{p}.o"), d, d)?,
                ln2: w.norm(&format!("{p}.ln2"), d, eps)?,
                ff1: w.linear(&format!("{p}.ff1"), m.ffn, d)?,
                ff2: w.linear(&format!("{p}.ff2"), d, m.ffn)?,
            });
        }

        let summary = m.summary;
        let tokens: usize = sets.iter().map(|s| s.count).sum();
        let transformer_tokens: usize = sets.iter().filter(|s| !s.pool_only).map(|s| s.count).sum();
        let net = Network {
            d,
            heads: m.heads,
            clip: m.norm_clip,
            pool_heads: m.pool_heads,
            summary,
            sets,
            names: names_w,
            blocks,
            ln_f: w.norm("ln_f", d, eps)?,
            pool_score: w.linear("pool_score", m.pool_heads, d)?,
            pool_out: w.linear("pool_out", summary, (m.pool_heads + singles.len()) * d)?,
            singles,
            pointer,
            value1: w.linear("value1", m.head_hidden, summary)?,
            value2: w.linear("value2", 1, m.head_hidden)?,
            hp_scale: w.take("hp_scale", &[1])?[0],
            pure_hp_value: false,
            hp1: w.linear("hp1", m.head_hidden, summary)?,
            hp2: w.linear("hp2", 1, m.head_hidden)?,
            vhand: if w.0.contains_key("vhand1.weight") {
                Some((w.linear("vhand1", m.head_hidden, summary)?, w.linear("vhand2", 1, m.head_hidden)?))
            } else {
                None
            },
            fast_leaf: if w.0.contains_key("fl_names.weight") {
                let gw = spec::SETS[spec::GENERAL].width;
                let pw = spec::SETS[spec::PANELS].width;
                let ow = spec::SETS[spec::OBJECTS].width;
                let hw = spec::SETS[spec::CHIPS].width;
                let fw = spec::SETS[spec::FORMS].width;
                let uw = spec::SETS[spec::OPP_USED].width;
                let fl_in = gw + 48 + 64 + 64 + 16 + 16;
                Some(FastLeaf {
                    names: w.take("fl_names.weight", &[arch.spec.buckets + 1, 8])?,
                    panel: LeafLinear::pack(w.linear("fl_panel", 24, pw)?),
                    obj: LeafLinear::pack(w.linear("fl_obj", 32, ow)?),
                    hand: LeafLinear::pack(w.linear("fl_hand", 32, hw)?),
                    form: LeafLinear::pack(w.linear("fl_form", 16, fw)?),
                    opp: LeafLinear::pack(w.linear("fl_opp", 16, uw)?),
                    fc1: LeafLinear::pack(w.linear("fl_fc1", 256, fl_in)?),
                    fc2: LeafLinear::pack(w.linear("fl_fc2", 128, 256)?),
                    out: w.linear("fl_out", 2, 128)?,
                })
            } else {
                None
            },
            fast_leaf_v2: if w.0.contains_key("fl2_names.weight") {
                let gw = spec::SETS[spec::GENERAL].width;
                let pw = spec::SETS[spec::PANELS].width;
                let ow = spec::SETS[spec::OBJECTS].width;
                let hw = spec::SETS[spec::CHIPS].width;
                let fw = spec::SETS[spec::FORMS].width;
                let uw = spec::SETS[spec::OPP_USED].width;
                // general(gw) + panels_grid(18*16=288) + panels_mm(32) + obj_mm(96) + hand(3*32+32+32=160) + forms(own24+opp24=48) + opp(24)
                let fl2_in = gw + 320 + 96 + 160 + 48 + 24;
                Some(FastLeafV2 {
                    names: w.take("fl2_names.weight", &[arch.spec.buckets + 1, 12])?,
                    panel: w.linear("fl2_panel", 16, pw)?,
                    obj: w.linear("fl2_obj", 48, ow)?,
                    hand: w.linear("fl2_hand", 32, hw)?,
                    form: w.linear("fl2_form", 24, fw)?,
                    opp: w.linear("fl2_opp", 24, uw)?,
                    fc1: w.linear("fl2_fc1", 512, fl2_in)?,
                    fc2: w.linear("fl2_fc2", 256, 512)?,
                    fc3: w.linear("fl2_fc3", 256, 256)?,
                    out: w.linear("fl2_out", 2, 256)?,
                })
            } else {
                None
            },
            state_eval: if w.0.contains_key("eval_names.weight") {
                let gw = spec::SETS[spec::GENERAL].width;
                let pw = spec::SETS[spec::PANELS].width;
                let ow = spec::SETS[spec::OBJECTS].width;
                let hw = spec::SETS[spec::CHIPS].width;
                let fw = spec::SETS[spec::FORMS].width;
                let uw = spec::SETS[spec::OPP_USED].width;
                let dw = spec::SETS[spec::OWN_FOLDER].width;
                // v1: general(gw) + panels(320) + obj(96) + hand(224) + forms(48) + opp(24) + folder_sum(24)
                // v2/v3: + avail_forms(24) (sum/5.0 over unmarked reserve form_list entries)
                // v4: + folder_max(24) (max over FiLM-modulated own_folder tokens)
                // v5: + own_navi(48) + opp_navi(48) + other_obj_max(48) (+144, total +192 over v1)
                let eval_in_v1 = gw + 320 + 96 + 224 + 48 + 24 + 24;
                let fc1_cols = w.0.get("eval_fc1.weight").map_or(eval_in_v1, |t| {
                    if t.shape.len() == 2 { t.shape[1] } else { eval_in_v1 }
                });
                let has_navi_split = fc1_cols == eval_in_v1 + 192;
                let has_folder_max = fc1_cols == eval_in_v1 + 48 || has_navi_split;
                let has_avail_forms = fc1_cols == eval_in_v1 + 24 || has_folder_max;
                let eval_in = eval_in_v1
                    + if has_avail_forms { 24 } else { 0 }
                    + if has_folder_max { 24 } else { 0 }
                    + if has_navi_split { 144 } else { 0 };
                let fc1_rows = w.0.get("eval_fc1.weight").map_or(512, |t| {
                    if t.shape.len() == 2 { t.shape[0] } else { 512 }
                });
                let lt = if w.0.contains_key("eval_lt_fc1.weight") {
                    let lt_rows = w.0.get("eval_lt_fc1.weight").map_or(256, |t| {
                        if t.shape.len() == 2 { t.shape[0] } else { 256 }
                    });
                    Some(match lt_rows {
                        256 => StateEvalLt::W256 {
                            fc1: LeafLinear::pack(w.linear("eval_lt_fc1", 256, eval_in)?),
                            fc2: LeafLinear::pack(w.linear("eval_lt_fc2", 128, 256)?),
                            out: w.linear("eval_lt_out", 2, 128)?,
                        },
                        384 => StateEvalLt::W384 {
                            fc1: LeafLinear::pack(w.linear("eval_lt_fc1", 384, eval_in)?),
                            fc2: LeafLinear::pack(w.linear("eval_lt_fc2", 192, 384)?),
                            out: w.linear("eval_lt_out", 2, 192)?,
                        },
                        512 => StateEvalLt::W512 {
                            fc1: LeafLinear::pack(w.linear("eval_lt_fc1", 512, eval_in)?),
                            fc2: LeafLinear::pack(w.linear("eval_lt_fc2", 256, 512)?),
                            out: w.linear("eval_lt_out", 2, 256)?,
                        },
                        other => return Err(format!("unsupported eval_lt_fc1 width {other} (expected 256, 384, or 512)")),
                    })
                } else {
                    None
                };
                let mlp = match fc1_rows {
                    512 => StateEvalMlp::W512 {
                        fc1: LeafLinear::pack(w.linear("eval_fc1", 512, eval_in)?),
                        fc2: LeafLinear::pack(w.linear("eval_fc2", 256, 512)?),
                        fc3: LeafLinear::pack(w.linear("eval_fc3", 256, 256)?),
                        out: w.linear("eval_out", 3, 256)?,
                    },
                    768 => StateEvalMlp::W768 {
                        fc1: LeafLinear::pack(w.linear("eval_fc1", 768, eval_in)?),
                        fc2: LeafLinear::pack(w.linear("eval_fc2", 384, 768)?),
                        fc3: LeafLinear::pack(w.linear("eval_fc3", 384, 384)?),
                        out: w.linear("eval_out", 3, 384)?,
                    },
                    1024 => StateEvalMlp::W1024 {
                        fc1: LeafLinear::pack(w.linear("eval_fc1", 1024, eval_in)?),
                        fc2: LeafLinear::pack(w.linear("eval_fc2", 512, 1024)?),
                        fc3: LeafLinear::pack(w.linear("eval_fc3", 512, 512)?),
                        out: w.linear("eval_out", 3, 512)?,
                    },
                    other => return Err(format!("unsupported eval_fc1 width {other} (expected 512, 768, or 1024)")),
                };
                let film = if w.0.contains_key("eval_film_ctx.weight") {
                    let ctx_dim = gw + 32 + 96 + 48 + 32;
                    let folder = if w.0.contains_key("eval_film_folder.weight") {
                        Some(w.linear("eval_film_folder", 48, 64)?)
                    } else {
                        None
                    };
                    let navi = if w.0.contains_key("eval_film_navi.weight") {
                        Some(w.linear("eval_film_navi", 64, 96)?)
                    } else {
                        None
                    };
                    Some(StateEvalFilm {
                        ctx: LeafLinear::pack(w.linear("eval_film_ctx", 64, ctx_dim)?),
                        hand: w.linear("eval_film_hand", 64, 64)?,
                        form: w.linear("eval_film_form", 48, 64)?,
                        folder,
                        navi,
                    })
                } else {
                    None
                };
                Some(StateEval {
                    names: w.take("eval_names.weight", &[arch.spec.buckets + 1, 12])?,
                    panel: LeafLinear::pack(w.linear("eval_panel", 16, pw)?),
                    obj: LeafLinear::pack(w.linear("eval_obj", 48, ow)?),
                    hand: LeafLinear::pack(w.linear("eval_hand", 32, hw)?),
                    form: LeafLinear::pack(w.linear("eval_form", 24, fw)?),
                    opp: LeafLinear::pack(w.linear("eval_opp", 24, uw)?),
                    folder: LeafLinear::pack(w.linear("eval_folder", 24, dw)?),
                    has_avail_forms,
                    has_folder_max,
                    has_navi_split,
                    mlp,
                    lt,
                    film,
                })
            } else {
                None
            },
            dual_fight_rl: if w.0.contains_key("dsrl_act1.weight") {
                let s1_cols = w.0.get("dsrl_state1.weight").map_or(0, |t| if t.shape.len() == 2 { t.shape[1] } else { 0 });
                let act_in = DUAL_FIGHT_SENSOR_DIM + spec::FIGHT_ACTIONS;
                Some(DualSensorRlHead {
                    s_dim: DUAL_FIGHT_SENSOR_DIM,
                    n_act: spec::FIGHT_ACTIONS,
                    act1: w.linear("dsrl_act1", 64, act_in)?,
                    act2: w.linear("dsrl_act2", 64, 64)?,
                    phys1: w.linear("dsrl_phys1", 64, 64 * 3)?,
                    phys2: w.linear("dsrl_phys2", 1, 64)?,
                    state1: w.linear("dsrl_state1", 64, s1_cols)?,
                    state1_ln: w.norm("dsrl_state1_ln", 64, 1e-5)?,
                    ctx1: w.linear("dsrl_ctx1", 128, 64 + 64 * 3)?,
                    ctx2: w.linear("dsrl_ctx2", 1, 128)?,
                })
            } else {
                None
            },
            dual_screen_rl: if w.0.contains_key("dscr_act1.weight") {
                let s1_cols = w.0.get("dscr_state1.weight").map_or(0, |t| if t.shape.len() == 2 { t.shape[1] } else { 0 });
                let act_in = SENSOR_DIM + spec::SCREEN_ACTIONS;
                Some(DualSensorRlHead {
                    s_dim: SENSOR_DIM,
                    n_act: spec::SCREEN_ACTIONS,
                    act1: w.linear("dscr_act1", 64, act_in)?,
                    act2: w.linear("dscr_act2", 64, 64)?,
                    phys1: w.linear("dscr_phys1", 64, 64 * 3)?,
                    phys2: w.linear("dscr_phys2", 1, 64)?,
                    state1: w.linear("dscr_state1", 64, s1_cols)?,
                    state1_ln: w.norm("dscr_state1_ln", 64, 1e-5)?,
                    ctx1: w.linear("dscr_ctx1", 128, 64 + 64 * 3)?,
                    ctx2: w.linear("dscr_ctx2", 1, 128)?,
                })
            } else {
                None
            },
            fight1: w.linear("fight1", m.head_hidden, summary)?,
            fight2: w.linear("fight2", spec::FIGHT_ACTIONS, m.head_hidden)?,
            opp1: w.linear("opp1", m.head_hidden, summary)?,
            opp2: w.linear("opp2", spec::FIGHT_ACTIONS, m.head_hidden)?,
            entry1: w.linear("entry1", m.head_hidden, summary)?,
            entry2: w.linear("entry2", spec::FORM_ENTRIES, m.head_hidden)?,
            ptr1: w.linear("ptr1", m.pointer_hidden, d + summary)?,
            ptr2: w.linear("ptr2", 1, m.pointer_hidden)?,
            levels,
            k,
            screen_decisions,
            tokens,
            transformer_tokens,
            metadata: meta,
        };
        if let Some(extra) = w.0.keys().next() {
            return Err(format!("unread tensor in weights: {extra}"));
        }
        let mut net = net;
        net.pure_hp_value = net.value2.w.iter().all(|&x| x == 0.0) && net.value2.b.iter().all(|&x| x == 0.0);
        Ok(net)
    }

    pub fn scratch(&self) -> Scratch {
        let max_w = self.sets.iter().map(|s| s.width).max().unwrap_or(0);
        let th = self.sets.iter().map(|s| s.fc1.rows).max().unwrap_or(0);
        let ffn = self.blocks.first().map_or(0, |b| b.ff1.rows);
        let tt = self.transformer_tokens;
        let t = self.tokens;
        let d = self.d;
        Scratch {
            t: vec![0.0; t * d],
            at: Vec::with_capacity(t),
            slot_at: vec![None; spec::SLOT_TOKENS],
            single_at: vec![None; self.singles.len()],
            xn: vec![0.0; max_w],
            th: vec![0.0; th],
            a: vec![0.0; tt * d],
            q: vec![0.0; tt * d],
            k: vec![0.0; tt * d],
            v: vec![0.0; tt * d],
            o: vec![0.0; tt * d],
            w: vec![0.0; tt],
            ff: vec![0.0; ffn * tt],
            row: vec![0.0; d],
            scores: vec![0.0; t * self.pool_heads],
            pool_in: vec![0.0; (self.pool_heads + self.singles.len()) * d],
            z: vec![0.0; self.summary],
            hh: vec![0.0; self.fight1.rows.max(self.value1.rows).max(self.entry1.rows).max(self.opp1.rows).max(self.hp1.rows)],
            pc: vec![0.0; self.ptr1.rows],
            pu: vec![0.0; self.ptr1.rows],
        }
    }

    pub fn level(&self, name: &str) -> Option<&SearchConfig> {
        self.levels.iter().find(|l| l.name == name)
    }

    pub fn levels(&self) -> &[SearchConfig] {
        &self.levels
    }

    pub fn k(&self) -> u32 {
        self.k
    }

    pub fn screen_decisions(&self) -> u16 {
        self.screen_decisions
    }

    pub fn metadata(&self) -> &HashMap<String, String> {
        &self.metadata
    }

    /// If `value2` is identically zero, `V(s) == tanh(hp_scale * hp_diff)` is an exact algebraic
    /// identity; returns `Some(hp_scale)` so `Value`-only leaf evaluations skip the transformer.
    pub fn pure_hp_value_scale(&self) -> Option<f32> {
        self.pure_hp_value.then_some(self.hp_scale)
    }

    pub fn has_fast_leaf(&self) -> bool {
        self.state_eval.is_some() || self.fast_leaf_v2.is_some() || self.fast_leaf.is_some()
    }

    pub fn has_state_eval(&self) -> bool {
        self.state_eval.is_some()
    }

    pub fn has_state_eval_lt(&self) -> bool {
        self.state_eval.as_ref().is_some_and(|se| se.lt.is_some())
    }

    pub fn has_state_eval_v4(&self) -> bool {
        self.state_eval.as_ref().is_some_and(|se| se.has_folder_max)
    }

    pub fn has_vhand(&self) -> bool {
        self.vhand.is_some()
    }

    /// Evaluate HP-aware Spatial `StateEval`: `[v_screen, v_fight_win_logit, v_fight_cf]`.
    pub fn eval_state_eval(&self, obs: &Observation) -> Option<[f32; 3]> {
        self.state_eval.as_ref().map(|se| {
            let full = eval_state_eval_full(se, obs);
            [full[0], full[1], full[2]]
        })
    }

    /// Evaluate `StateEval` + decoupled long-term strategic trunk (`eval_lt_*`):
    /// returns `[v_custom_screen_cf, v_win_legacy, v_fight_cf, v_lt_screen_logit, v_lt_fight_logit]`.
    pub fn eval_state_eval_full(&self, obs: &Observation) -> Option<[f32; 5]> {
        self.state_eval.as_ref().map(|se| eval_state_eval_full(se, obs))
    }

    pub fn has_dual_fight_rl(&self) -> bool {
        self.dual_fight_rl.is_some() && self.state_eval.is_some()
    }

    pub fn eval_dual_fight_rl(&self, obs: &Observation, sensors: &[f32; DUAL_FIGHT_SENSOR_FLOATS]) -> Option<[f32; spec::FIGHT_ACTIONS]> {
        let se = self.state_eval.as_ref()?;
        let head = self.dual_fight_rl.as_ref()?;
        let mut out = [0.0f32; spec::FIGHT_ACTIONS];
        eval_dual_head(se, head, obs, sensors, &mut out);
        Some(out)
    }

    pub fn has_dual_screen_rl(&self) -> bool {
        self.dual_screen_rl.is_some() && self.state_eval.is_some()
    }

    pub fn eval_dual_screen_rl(&self, obs: &Observation, sensors: &[f32; SCREEN_SENSOR_FLOATS]) -> Option<[f32; spec::SCREEN_ACTIONS]> {
        let se = self.state_eval.as_ref()?;
        let head = self.dual_screen_rl.as_ref()?;
        let mut out = [0.0f32; spec::SCREEN_ACTIONS];
        eval_dual_head(se, head, obs, sensors, &mut out);
        Some(out)
    }

    /// Whether `fl_out[1]` / `fl2_out[1]` carries a calibrated fast non-HP fight leaf critic (`2.0 + V_strat`),
    /// distinguished from legacy screen-only `fl_*` weights (`b[1] == 1.0`).
    pub fn has_fast_leaf_fight(&self) -> bool {
        if let Some(fl2) = self.fast_leaf_v2.as_ref() {
            return fl2.out.b[1] > 1.5;
        }
        self.fast_leaf.as_ref().is_some_and(|fl| fl.out.b[1] > 1.5)
    }

    /// Evaluate the HP-blind, name-embedded NNUE strategic leaf critic `(v_screen, 2.0 + v_fight_strat)` on `obs`.
    /// Dispatches to `FastLeafV2` (Spatial-Interaction NNUE) when present, else legacy `FastLeaf`.
    pub fn eval_fast_leaf(&self, obs: &Observation) -> Option<(f32, f32)> {
        if let Some(fl2) = self.fast_leaf_v2.as_ref() {
            return Some(eval_fast_leaf_v2(fl2, obs));
        }
        let fl = self.fast_leaf.as_ref()?;
        let gw = spec::SETS[spec::GENERAL].width;
        let fl_in = gw + 48 + 64 + 64 + 16 + 16;
        let mut feat = [0.0f32; 384];
        debug_assert!(fl_in <= feat.len());
        let mut at = 0usize;

        // 1. general (clamped to [-5, 5], with both players' HP features zeroed out!)
        let gbuf = &obs.sets[spec::GENERAL];
        if gbuf.mask[0] {
            for j in 0..gw {
                feat[j] = gbuf.x[j].clamp(-5.0, 5.0);
            }
            for j in spec::general::own_hp..(spec::general::own_hp + 3) {
                feat[j] = 0.0;
            }
            for j in spec::general::other_hp..(spec::general::other_hp + 4) {
                feat[j] = 0.0;
            }
        }
        at += gw;

        // Helper: project one token with [-5, 5] clamp + 8-dim dual-hash name embeddings + ReLU
        #[inline]
        fn proj_ids_relu<const N: usize>(lin: &LeafLinear<N>, names: &[f32], x: &[f32], ids: &[i32], out: &mut [f32]) {
            let mut emb = [0.0f32; 8];
            for &id in ids {
                if id > 0 {
                    let e = &names[id as usize * 8..(id as usize + 1) * 8];
                    for k in 0..8 {
                        emb[k] += e[k];
                    }
                }
            }
            lin.relu(x, &emb, out);
        }

        let mut tmp = [0.0f32; 32];

        // 2. panels: mean(24) + max(24)
        {
            let buf = &obs.sets[spec::PANELS];
            let w = spec::SETS[spec::PANELS].width;
            let nid = spec::SETS[spec::PANELS].ids;
            let mut sum = [0.0f32; 24];
            let mut mx = [f32::NEG_INFINITY; 24];
            let mut cnt = 0usize;
            for i in 0..buf.mask.len() {
                if !buf.mask[i] {
                    continue;
                }
                proj_ids_relu(&fl.panel, &fl.names, &buf.x[i * w..(i + 1) * w], &buf.ids[i * nid..(i + 1) * nid], &mut tmp[..24]);
                for j in 0..24 {
                    sum[j] += tmp[j];
                    if tmp[j] > mx[j] {
                        mx[j] = tmp[j];
                    }
                }
                cnt += 1;
            }
            if cnt > 0 {
                let inv = 1.0 / cnt as f32;
                for j in 0..24 {
                    feat[at + j] = sum[j] * inv;
                    feat[at + 24 + j] = mx[j];
                }
            }
            at += 48;
        }

        // 3. objects: mean(32) + max(32), masking HP on player objects only (keeps obstacle HP visible!)
        {
            let buf = &obs.sets[spec::OBJECTS];
            let w = spec::SETS[spec::OBJECTS].width;
            let nid = spec::SETS[spec::OBJECTS].ids;
            let mut sum = [0.0f32; 32];
            let mut mx = [f32::NEG_INFINITY; 32];
            let mut cnt = 0usize;
            let mut ox = [0.0f32; 160];
            debug_assert!(w <= ox.len());
            for i in 0..buf.mask.len() {
                if !buf.mask[i] {
                    continue;
                }
                let src = &buf.x[i * w..(i + 1) * w];
                let is_player = src[spec::objects::player] > 0.5 || src[spec::objects::player + 1] > 0.5;
                if is_player {
                    ox[..w].copy_from_slice(src);
                    for j in spec::objects::hp..(spec::objects::hp + 4) {
                        ox[j] = 0.0;
                    }
                    proj_ids_relu(&fl.obj, &fl.names, &ox[..w], &buf.ids[i * nid..(i + 1) * nid], &mut tmp[..32]);
                } else {
                    proj_ids_relu(&fl.obj, &fl.names, src, &buf.ids[i * nid..(i + 1) * nid], &mut tmp[..32]);
                }
                for j in 0..32 {
                    sum[j] += tmp[j];
                    if tmp[j] > mx[j] {
                        mx[j] = tmp[j];
                    }
                }
                cnt += 1;
            }
            if cnt > 0 {
                let inv = 1.0 / cnt as f32;
                for j in 0..32 {
                    feat[at + j] = sum[j] * inv;
                    feat[at + 32 + j] = mx[j];
                }
            }
            at += 64;
        }

        // 4. hand (CHIPS[0..6]): tok0(32) + sum/5.0(32)
        {
            let buf = &obs.sets[spec::CHIPS];
            let w = spec::SETS[spec::CHIPS].width;
            let nid = spec::SETS[spec::CHIPS].ids;
            let mut sum = [0.0f32; 32];
            let mut first = [0.0f32; 32];
            let mut got_first = false;
            for i in 0..spec::HAND_TOKENS {
                if !buf.mask[i] {
                    continue;
                }
                proj_ids_relu(&fl.hand, &fl.names, &buf.x[i * w..(i + 1) * w], &buf.ids[i * nid..(i + 1) * nid], &mut tmp[..32]);
                if !got_first {
                    first.copy_from_slice(&tmp[..32]);
                    got_first = true;
                }
                for j in 0..32 {
                    sum[j] += tmp[j];
                }
            }
            for j in 0..32 {
                feat[at + j] = first[j];
                feat[at + 32 + j] = sum[j] * 0.2;
            }
            at += 64;
        }

        // 5. forms: max(16)
        {
            let buf = &obs.sets[spec::FORMS];
            let w = spec::SETS[spec::FORMS].width;
            let nid = spec::SETS[spec::FORMS].ids;
            let mut mx = [f32::NEG_INFINITY; 16];
            let mut cnt = 0usize;
            for i in 0..buf.mask.len() {
                if !buf.mask[i] {
                    continue;
                }
                proj_ids_relu(&fl.form, &fl.names, &buf.x[i * w..(i + 1) * w], &buf.ids[i * nid..(i + 1) * nid], &mut tmp[..16]);
                for j in 0..16 {
                    if tmp[j] > mx[j] {
                        mx[j] = tmp[j];
                    }
                }
                cnt += 1;
            }
            if cnt > 0 {
                for j in 0..16 {
                    feat[at + j] = mx[j];
                }
            }
            at += 16;
        }

        // 6. opp_used: sum/8.0(16)
        {
            let buf = &obs.sets[spec::OPP_USED];
            let w = spec::SETS[spec::OPP_USED].width;
            let nid = spec::SETS[spec::OPP_USED].ids;
            let mut sum = [0.0f32; 16];
            for i in 0..buf.mask.len() {
                if !buf.mask[i] {
                    continue;
                }
                proj_ids_relu(&fl.opp, &fl.names, &buf.x[i * w..(i + 1) * w], &buf.ids[i * nid..(i + 1) * nid], &mut tmp[..16]);
                for j in 0..16 {
                    sum[j] += tmp[j];
                }
            }
            for j in 0..16 {
                feat[at + j] = sum[j] * 0.125;
            }
            at += 16;
        }

        // 2-layer MLP: fl_in -> 256 -> 128 -> 2
        let mut h1 = [0.0f32; 256];
        fl.fc1.relu(&feat[..at], &[], &mut h1);
        let mut h2 = [0.0f32; 128];
        fl.fc2.relu(&h1, &[], &mut h2);
        let mut out = [0.0f32; 2];
        for r in 0..2 {
            let row = &fl.out.w[r * 128..(r + 1) * 128];
            let mut acc = fl.out.b[r];
            for c in 0..128 {
                acc += row[c] * h2[c];
            }
            out[r] = acc;
        }
        Some((out[0], out[1]))
    }
}

/// Evaluate `FastLeafV2` (Spatial-Interaction NNUE): exact 3×6 spatial panel grid, top-3 individual hand chips +
/// enemy used chip, separate own/enemy form slots, wider object/opp encoders, and residual `512→256→256→2` MLP.
fn eval_fast_leaf_v2(fl: &FastLeafV2, obs: &Observation) -> (f32, f32) {
    let gw = spec::SETS[spec::GENERAL].width;
    let fl2_in = gw + 320 + 96 + 160 + 48 + 24;
    let mut feat = [0.0f32; 896];
    debug_assert!(fl2_in <= feat.len());
    let mut at = 0usize;

    // 1. general (clamped [-5, 5], both Navis' HP masked out!)
    let gbuf = &obs.sets[spec::GENERAL];
    if gbuf.mask[0] {
        for j in 0..gw {
            feat[j] = gbuf.x[j].clamp(-5.0, 5.0);
        }
        for j in spec::general::own_hp..(spec::general::own_hp + 3) {
            feat[j] = 0.0;
        }
        for j in spec::general::other_hp..(spec::general::other_hp + 4) {
            feat[j] = 0.0;
        }
    }
    at += gw;

    #[inline]
    fn proj12_relu(lin: &Linear, names: &[f32], x: &[f32], ids: &[i32], out: &mut [f32]) {
        let mut emb = [0.0f32; 12];
        for &id in ids {
            if id > 0 {
                let e = &names[id as usize * 12..(id as usize + 1) * 12];
                for k in 0..12 {
                    emb[k] += e[k];
                }
            }
        }
        for r in 0..lin.rows {
            let row = &lin.w[r * lin.cols..(r + 1) * lin.cols];
            let mut acc = lin.b[r] + if r < 12 { emb[r] } else { 0.0 };
            for c in 0..lin.cols {
                acc += row[c] * x[c].clamp(-5.0, 5.0);
            }
            out[r] = acc.max(0.0);
        }
    }

    let mut tmp = [0.0f32; 48];

    // 2. panels: exact 3x6 spatial grid (18 * 16 = 288) + mean(16) + max(16) = 320
    {
        let buf = &obs.sets[spec::PANELS];
        let w = spec::SETS[spec::PANELS].width;
        let nid = spec::SETS[spec::PANELS].ids;
        let mut sum = [0.0f32; 16];
        let mut mx = [f32::NEG_INFINITY; 16];
        let mut cnt = 0usize;
        for i in 0..buf.mask.len().min(18) {
            if !buf.mask[i] {
                continue;
            }
            proj12_relu(&fl.panel, &fl.names, &buf.x[i * w..(i + 1) * w], &buf.ids[i * nid..(i + 1) * nid], &mut tmp[..16]);
            let dst = at + i * 16;
            for j in 0..16 {
                feat[dst + j] = tmp[j];
                sum[j] += tmp[j];
                if tmp[j] > mx[j] {
                    mx[j] = tmp[j];
                }
            }
            cnt += 1;
        }
        if cnt > 0 {
            let inv = 1.0 / cnt as f32;
            for j in 0..16 {
                feat[at + 288 + j] = sum[j] * inv;
                feat[at + 304 + j] = mx[j];
            }
        }
        at += 320;
    }

    // 3. objects: mean(48) + max(48) = 96, masking HP on player objects only
    {
        let buf = &obs.sets[spec::OBJECTS];
        let w = spec::SETS[spec::OBJECTS].width;
        let nid = spec::SETS[spec::OBJECTS].ids;
        let mut sum = [0.0f32; 48];
        let mut mx = [f32::NEG_INFINITY; 48];
        let mut cnt = 0usize;
        let mut ox = [0.0f32; 160];
        debug_assert!(w <= ox.len());
        for i in 0..buf.mask.len() {
            if !buf.mask[i] {
                continue;
            }
            let src = &buf.x[i * w..(i + 1) * w];
            let is_player = src[spec::objects::player] > 0.5 || src[spec::objects::player + 1] > 0.5;
            if is_player {
                ox[..w].copy_from_slice(src);
                for j in spec::objects::hp..(spec::objects::hp + 4) {
                    ox[j] = 0.0;
                }
                proj12_relu(&fl.obj, &fl.names, &ox[..w], &buf.ids[i * nid..(i + 1) * nid], &mut tmp[..48]);
            } else {
                proj12_relu(&fl.obj, &fl.names, src, &buf.ids[i * nid..(i + 1) * nid], &mut tmp[..48]);
            }
            for j in 0..48 {
                sum[j] += tmp[j];
                if tmp[j] > mx[j] {
                    mx[j] = tmp[j];
                }
            }
            cnt += 1;
        }
        if cnt > 0 {
            let inv = 1.0 / cnt as f32;
            for j in 0..48 {
                feat[at + j] = sum[j] * inv;
                feat[at + 48 + j] = mx[j];
            }
        }
        at += 96;
    }

    // 4. hand (CHIPS[0..6]): tok0(32) + tok1(32) + tok2(32) + sum/5.0(32) + enemy used chip CHIPS[6](32) = 160
    {
        let buf = &obs.sets[spec::CHIPS];
        let w = spec::SETS[spec::CHIPS].width;
        let nid = spec::SETS[spec::CHIPS].ids;
        let mut sum = [0.0f32; 32];
        for i in 0..spec::HAND_TOKENS {
            if !buf.mask[i] {
                continue;
            }
            proj12_relu(&fl.hand, &fl.names, &buf.x[i * w..(i + 1) * w], &buf.ids[i * nid..(i + 1) * nid], &mut tmp[..32]);
            if i < 3 {
                feat[at + i * 32..at + (i + 1) * 32].copy_from_slice(&tmp[..32]);
            }
            for j in 0..32 {
                sum[j] += tmp[j];
            }
        }
        for j in 0..32 {
            feat[at + 96 + j] = sum[j] * 0.2;
        }
        let u = spec::USED_TOKEN;
        if buf.mask[u] {
            proj12_relu(&fl.hand, &fl.names, &buf.x[u * w..(u + 1) * w], &buf.ids[u * nid..(u + 1) * nid], &mut tmp[..32]);
            feat[at + 128..at + 160].copy_from_slice(&tmp[..32]);
        }
        at += 160;
    }

    // 5. forms: separate own_form(24) + enemy_form(24) = 48
    {
        let buf = &obs.sets[spec::FORMS];
        let w = spec::SETS[spec::FORMS].width;
        let nid = spec::SETS[spec::FORMS].ids;
        let mut own_mx = [f32::NEG_INFINITY; 24];
        let mut opp_mx = [f32::NEG_INFINITY; 24];
        let mut has_own = false;
        let mut has_opp = false;
        for i in 0..buf.mask.len() {
            if !buf.mask[i] {
                continue;
            }
            let src = &buf.x[i * w..(i + 1) * w];
            let is_own = src[spec::forms::role] > 0.5;
            let is_opp = src[spec::forms::role + 1] > 0.5;
            if !is_own && !is_opp {
                continue;
            }
            proj12_relu(&fl.form, &fl.names, src, &buf.ids[i * nid..(i + 1) * nid], &mut tmp[..24]);
            if is_own {
                has_own = true;
                for j in 0..24 {
                    if tmp[j] > own_mx[j] {
                        own_mx[j] = tmp[j];
                    }
                }
            }
            if is_opp {
                has_opp = true;
                for j in 0..24 {
                    if tmp[j] > opp_mx[j] {
                        opp_mx[j] = tmp[j];
                    }
                }
            }
        }
        if has_own {
            feat[at..at + 24].copy_from_slice(&own_mx);
        }
        if has_opp {
            feat[at + 24..at + 48].copy_from_slice(&opp_mx);
        }
        at += 48;
    }

    // 6. opp_used: sum/8.0(24)
    {
        let buf = &obs.sets[spec::OPP_USED];
        let w = spec::SETS[spec::OPP_USED].width;
        let nid = spec::SETS[spec::OPP_USED].ids;
        let mut sum = [0.0f32; 24];
        for i in 0..buf.mask.len() {
            if !buf.mask[i] {
                continue;
            }
            proj12_relu(&fl.opp, &fl.names, &buf.x[i * w..(i + 1) * w], &buf.ids[i * nid..(i + 1) * nid], &mut tmp[..24]);
            for j in 0..24 {
                sum[j] += tmp[j];
            }
        }
        for j in 0..24 {
            feat[at + j] = sum[j] * 0.125;
        }
        at += 24;
    }

    debug_assert_eq!(at, fl2_in);

    // Residual MLP: fl2_in -> 512 -> 256 -> (res) 256 -> 2
    let mut h1 = [0.0f32; 512];
    for r in 0..512 {
        let row = &fl.fc1.w[r * at..(r + 1) * at];
        let mut acc = fl.fc1.b[r];
        for c in 0..at {
            acc += row[c] * feat[c];
        }
        h1[r] = acc.max(0.0);
    }
    let mut h2 = [0.0f32; 256];
    for r in 0..256 {
        let row = &fl.fc2.w[r * 512..(r + 1) * 512];
        let mut acc = fl.fc2.b[r];
        for c in 0..512 {
            acc += row[c] * h1[c];
        }
        h2[r] = acc.max(0.0);
    }
    let mut h3 = [0.0f32; 256];
    for r in 0..256 {
        let row = &fl.fc3.w[r * 256..(r + 1) * 256];
        let mut acc = fl.fc3.b[r];
        for c in 0..256 {
            acc += row[c] * h2[c];
        }
        h3[r] = (acc + h2[r]).max(0.0);
    }
    let mut out = [0.0f32; 2];
    for r in 0..2 {
        let row = &fl.out.w[r * 256..(r + 1) * 256];
        let mut acc = fl.out.b[r];
        for c in 0..256 {
            acc += row[c] * h3[c];
        }
        out[r] = acc;
    }
    (out[0], out[1])
}

/// Evaluate HP-aware Spatial + 5-chip-order `StateEval` (+ optional decoupled long-term trunk)
/// -> `[v_custom_screen_cf, v_win_legacy, v_fight_cf, v_lt_screen_logit, v_lt_fight_logit]`.
fn eval_state_eval_features(se: &StateEval, obs: &Observation, feat: &mut [f32; 1152]) -> usize {
    let gw = spec::SETS[spec::GENERAL].width;
    let eval_in = gw
        + 320
        + 96
        + 224
        + 48
        + 24
        + 24
        + if se.has_avail_forms { 24 } else { 0 }
        + if se.has_folder_max { 24 } else { 0 }
        + if se.has_navi_split { 144 } else { 0 };
    debug_assert!(eval_in <= feat.len());
    feat[..eval_in].fill(0.0);
    let mut at = 0usize;

    // 1. general (clamped [-5, 5], HP UNMASKED!)
    let gbuf = &obs.sets[spec::GENERAL];
    if gbuf.mask[0] {
        for j in 0..gw {
            feat[j] = gbuf.x[j].clamp(-5.0, 5.0);
        }
    }
    at += gw;

    #[inline]
    fn proj12_relu<const N: usize>(lin: &LeafLinear<N>, names: &[f32], x: &[f32], ids: &[i32], out: &mut [f32]) {
        let mut emb = [0.0f32; 12];
        for &id in ids {
            if id > 0 {
                let e = &names[id as usize * 12..(id as usize + 1) * 12];
                for k in 0..12 {
                    emb[k] += e[k];
                }
            }
        }
        lin.relu(x, &emb, out);
    }

    let mut tmp = [0.0f32; 48];

    // 2. panels: exact 3x6 spatial grid (18*16=288) + mean(16) + max(16) = 320
    {
        let buf = &obs.sets[spec::PANELS];
        let w = spec::SETS[spec::PANELS].width;
        let nid = spec::SETS[spec::PANELS].ids;
        let mut sum = [0.0f32; 16];
        let mut mx = [f32::NEG_INFINITY; 16];
        let mut cnt = 0usize;
        for i in 0..buf.mask.len().min(18) {
            if !buf.mask[i] {
                continue;
            }
            proj12_relu(&se.panel, &se.names, &buf.x[i * w..(i + 1) * w], &buf.ids[i * nid..(i + 1) * nid], &mut tmp[..16]);
            let dst = at + i * 16;
            for j in 0..16 {
                feat[dst + j] = tmp[j];
                sum[j] += tmp[j];
                if tmp[j] > mx[j] {
                    mx[j] = tmp[j];
                }
            }
            cnt += 1;
        }
        if cnt > 0 {
            let inv = 1.0 / cnt as f32;
            for j in 0..16 {
                feat[at + 288 + j] = sum[j] * inv;
                feat[at + 304 + j] = mx[j];
            }
        }
        at += 320;
    }

    // 3. objects: mean(48) + max(48) = 96 (HP UNMASKED!), plus v5 separated own_navi(48) / opp_navi(48) / other_obj_max(48)
    let mut own_navi_emb = [0.0f32; 48];
    let mut opp_navi_emb = [0.0f32; 48];
    let mut oth_obj_emb = [0.0f32; 48];
    {
        let buf = &obs.sets[spec::OBJECTS];
        let w = spec::SETS[spec::OBJECTS].width;
        let nid = spec::SETS[spec::OBJECTS].ids;
        let mut sum = [0.0f32; 48];
        let mut mx = [f32::NEG_INFINITY; 48];
        let mut own_mx = [f32::NEG_INFINITY; 48];
        let mut opp_mx = [f32::NEG_INFINITY; 48];
        let mut oth_mx = [f32::NEG_INFINITY; 48];
        let mut has_own_n = false;
        let mut has_opp_n = false;
        let mut has_oth_o = false;
        let mut cnt = 0usize;
        for i in 0..buf.mask.len() {
            if !buf.mask[i] {
                continue;
            }
            let src = &buf.x[i * w..(i + 1) * w];
            proj12_relu(&se.obj, &se.names, src, &buf.ids[i * nid..(i + 1) * nid], &mut tmp[..48]);
            for j in 0..48 {
                sum[j] += tmp[j];
                if tmp[j] > mx[j] {
                    mx[j] = tmp[j];
                }
            }
            if se.has_navi_split {
                let is_own_p = src[spec::objects::player] > 0.5;
                let is_opp_p = src[spec::objects::player + 1] > 0.5;
                if is_own_p {
                    has_own_n = true;
                    for j in 0..48 {
                        if tmp[j] > own_mx[j] {
                            own_mx[j] = tmp[j];
                        }
                    }
                }
                if is_opp_p {
                    has_opp_n = true;
                    for j in 0..48 {
                        if tmp[j] > opp_mx[j] {
                            opp_mx[j] = tmp[j];
                        }
                    }
                }
                if !is_own_p && !is_opp_p {
                    has_oth_o = true;
                    for j in 0..48 {
                        if tmp[j] > oth_mx[j] {
                            oth_mx[j] = tmp[j];
                        }
                    }
                }
            }
            cnt += 1;
        }
        if cnt > 0 {
            let inv = 1.0 / cnt as f32;
            for j in 0..48 {
                feat[at + j] = sum[j] * inv;
                feat[at + 48 + j] = mx[j];
            }
        }
        if has_own_n {
            own_navi_emb.copy_from_slice(&own_mx);
        }
        if has_opp_n {
            opp_navi_emb.copy_from_slice(&opp_mx);
        }
        if has_oth_o {
            oth_obj_emb.copy_from_slice(&oth_mx);
        }
        at += 96;
    }

    // 4. hand (CHIPS[0..6]): tok0..tok4 (5*32=160) + sum/5.0(32) + enemy used chip CHIPS[6](32) = 224
    let hand_at = at;
    let mut hand_raw = [[0.0f32; 32]; spec::HAND_TOKENS];
    let mut hand_present = [false; spec::HAND_TOKENS];
    let mut used_present = false;
    {
        let buf = &obs.sets[spec::CHIPS];
        let w = spec::SETS[spec::CHIPS].width;
        let nid = spec::SETS[spec::CHIPS].ids;
        let mut sum = [0.0f32; 32];
        for i in 0..spec::HAND_TOKENS {
            if !buf.mask[i] {
                continue;
            }
            hand_present[i] = true;
            proj12_relu(&se.hand, &se.names, &buf.x[i * w..(i + 1) * w], &buf.ids[i * nid..(i + 1) * nid], &mut hand_raw[i]);
            if i < 5 {
                feat[at + i * 32..at + (i + 1) * 32].copy_from_slice(&hand_raw[i]);
            }
            for j in 0..32 {
                sum[j] += hand_raw[i][j];
            }
        }
        for j in 0..32 {
            feat[at + 160 + j] = sum[j] * 0.2;
        }
        let u = spec::USED_TOKEN;
        if buf.mask[u] {
            used_present = true;
            proj12_relu(&se.hand, &se.names, &buf.x[u * w..(u + 1) * w], &buf.ids[u * nid..(u + 1) * nid], &mut tmp[..32]);
            feat[at + 192..at + 224].copy_from_slice(&tmp[..32]);
        }
        at += 224;
    }

    // 5. forms: separate own_form(24) + enemy_form(24) = 48 (plus optional avail_forms sum/5.0(24))
    let form_at = at;
    let mut avail_sum = [0.0f32; 24];
    let mut has_own = false;
    let mut has_opp = false;
    let mut has_avail = false;
    {
        let buf = &obs.sets[spec::FORMS];
        let w = spec::SETS[spec::FORMS].width;
        let nid = spec::SETS[spec::FORMS].ids;
        let mut own_mx = [f32::NEG_INFINITY; 24];
        let mut opp_mx = [f32::NEG_INFINITY; 24];
        for i in 0..buf.mask.len() {
            if !buf.mask[i] {
                continue;
            }
            let src = &buf.x[i * w..(i + 1) * w];
            let is_own = src[spec::forms::role] > 0.5;
            let is_opp = src[spec::forms::role + 1] > 0.5;
            let is_avail = se.has_avail_forms && src[spec::forms::role + 2] > 0.5 && src[spec::forms::window + 1] < 0.5;
            if !is_own && !is_opp && !is_avail {
                continue;
            }
            proj12_relu(&se.form, &se.names, src, &buf.ids[i * nid..(i + 1) * nid], &mut tmp[..24]);
            if is_own {
                has_own = true;
                for j in 0..24 {
                    if tmp[j] > own_mx[j] {
                        own_mx[j] = tmp[j];
                    }
                }
            }
            if is_opp {
                has_opp = true;
                for j in 0..24 {
                    if tmp[j] > opp_mx[j] {
                        opp_mx[j] = tmp[j];
                    }
                }
            }
            if is_avail {
                has_avail = true;
                for j in 0..24 {
                    avail_sum[j] += tmp[j];
                }
            }
        }
        if has_own {
            feat[at..at + 24].copy_from_slice(&own_mx);
        }
        if has_opp {
            feat[at + 24..at + 48].copy_from_slice(&opp_mx);
        }
        at += 48;
    }

    // 6. opp_used: sum/8.0(24)
    {
        let buf = &obs.sets[spec::OPP_USED];
        let w = spec::SETS[spec::OPP_USED].width;
        let nid = spec::SETS[spec::OPP_USED].ids;
        let mut sum = [0.0f32; 24];
        for i in 0..buf.mask.len() {
            if !buf.mask[i] {
                continue;
            }
            proj12_relu(&se.opp, &se.names, &buf.x[i * w..(i + 1) * w], &buf.ids[i * nid..(i + 1) * nid], &mut tmp[..24]);
            for j in 0..24 {
                sum[j] += tmp[j];
            }
        }
        for j in 0..24 {
            feat[at + j] = sum[j] * 0.125;
        }
        at += 24;
    }

    // 7. own_folder: sum/16.0(24) (+ v4 FiLM-modulated max(24) appended at folder_max_at)
    let folder_at = at;
    let mut folder_raw = [[0.0f32; 24]; spec::OWN_FOLDER_TOKENS];
    let mut folder_present = [false; spec::OWN_FOLDER_TOKENS];
    let mut folder_any = false;
    {
        let buf = &obs.sets[spec::OWN_FOLDER];
        let w = spec::SETS[spec::OWN_FOLDER].width;
        let nid = spec::SETS[spec::OWN_FOLDER].ids;
        let mut sum = [0.0f32; 24];
        for i in 0..buf.mask.len().min(spec::OWN_FOLDER_TOKENS) {
            if !buf.mask[i] {
                continue;
            }
            folder_present[i] = true;
            folder_any = true;
            proj12_relu(&se.folder, &se.names, &buf.x[i * w..(i + 1) * w], &buf.ids[i * nid..(i + 1) * nid], &mut folder_raw[i]);
            for j in 0..24 {
                sum[j] += folder_raw[i][j];
            }
        }
        for j in 0..24 {
            feat[at + j] = sum[j] * 0.0625;
        }
        at += 24;
    }

    // 8. avail_forms: sum/5.0(24) over unmarked reserve forms (Cross conservation!)
    let avail_at = at;
    if se.has_avail_forms {
        for j in 0..24 {
            feat[at + j] = avail_sum[j] * 0.2;
        }
        at += 24;
    }

    // 9. v4 folder_max: max(24) over own_folder tokens (appended after avail_forms for lossless v3->v4 warm-start!)
    let folder_max_at = at;
    if se.has_folder_max {
        if folder_any && se.film.as_ref().and_then(|f| f.folder.as_ref()).is_none() {
            let mut mx = [f32::NEG_INFINITY; 24];
            for i in 0..spec::OWN_FOLDER_TOKENS {
                if !folder_present[i] {
                    continue;
                }
                for j in 0..24 {
                    if folder_raw[i][j] > mx[j] {
                        mx[j] = folder_raw[i][j];
                    }
                }
            }
            feat[at..at + 24].copy_from_slice(&mx);
        }
        at += 24;
    }

    // 10. v5 navi_split: undiluted own_navi(48) + opp_navi(48) + other_obj_max(48) (appended for lossless v4->v5 warm-start!)
    if se.has_navi_split {
        feat[at..at + 48].copy_from_slice(&own_navi_emb);
        feat[at + 48..at + 96].copy_from_slice(&opp_navi_emb);
        feat[at + 96..at + 144].copy_from_slice(&oth_obj_emb);
        at += 144;
    }

    // StateEval v3: board/status/form/hand-summary FiLM modulation on each hand slot & form slot.
    if let Some(ref film) = se.film {
        let ctx_dim = gw + 32 + 96 + 48 + 32;
        let mut ctx = [0.0f32; 384];
        debug_assert!(ctx_dim <= ctx.len());
        let mut c = 0usize;
        ctx[c..c + gw].copy_from_slice(&feat[..gw]);
        c += gw;
        // p_mean(16) + p_mx(16) sit at [gw + 288 .. gw + 320]
        ctx[c..c + 32].copy_from_slice(&feat[gw + 288..gw + 320]);
        c += 32;
        // f_obj(96) sits at [gw + 320 .. gw + 416]
        ctx[c..c + 96].copy_from_slice(&feat[gw + 320..gw + 416]);
        c += 96;
        // own_mx(24) + opp_mx(24)
        ctx[c..c + 48].copy_from_slice(&feat[form_at..form_at + 48]);
        c += 48;
        // h_sum_raw(32)
        ctx[c..c + 32].copy_from_slice(&feat[hand_at + 160..hand_at + 192]);
        c += 32;
        debug_assert_eq!(c, ctx_dim);

        let mut ch = [0.0f32; 64];
        film.ctx.relu(&ctx[..ctx_dim], &[], &mut ch);
        if let Some(ref f_navi) = film.navi {
            let mut navi_pair = [0.0f32; 96];
            navi_pair[..48].copy_from_slice(&own_navi_emb);
            navi_pair[48..96].copy_from_slice(&opp_navi_emb);
            let mut navi_delta = [0.0f32; 64];
            linear(f_navi, &navi_pair, &mut navi_delta);
            for j in 0..64 {
                ch[j] = (ch[j] + navi_delta[j]).max(0.0);
            }
        }

        let mut fh_mod = [0.0f32; 64];
        linear(&film.hand, &ch, &mut fh_mod);
        let mut hg = [0.0f32; 32];
        for j in 0..32 {
            hg[j] = 1.0 + fh_mod[j].tanh();
        }
        let hb = &fh_mod[32..64];
        let mut h_sum = [0.0f32; 32];
        for i in 0..spec::HAND_TOKENS {
            if !hand_present[i] {
                continue;
            }
            for j in 0..32 {
                let v = (hand_raw[i][j] * hg[j] + hb[j]).max(0.0);
                if i < 5 {
                    feat[hand_at + i * 32 + j] = v;
                }
                h_sum[j] += v;
            }
        }
        for j in 0..32 {
            feat[hand_at + 160 + j] = h_sum[j] * 0.2;
        }
        if used_present {
            for j in 0..32 {
                feat[hand_at + 192 + j] = (feat[hand_at + 192 + j] * hg[j] + hb[j]).max(0.0);
            }
        }

        let mut ff_mod = [0.0f32; 48];
        linear(&film.form, &ch, &mut ff_mod);
        let mut fg = [0.0f32; 24];
        for j in 0..24 {
            fg[j] = 1.0 + ff_mod[j].tanh();
        }
        let fb = &ff_mod[24..48];
        if has_own {
            for j in 0..24 {
                feat[form_at + j] = (feat[form_at + j] * fg[j] + fb[j]).max(0.0);
            }
        }
        if has_opp {
            for j in 0..24 {
                feat[form_at + 24 + j] = (feat[form_at + 24 + j] * fg[j] + fb[j]).max(0.0);
            }
        }
        if se.has_avail_forms && has_avail {
            for j in 0..24 {
                feat[avail_at + j] = (feat[avail_at + j] * fg[j] + fb[j]).max(0.0);
            }
        }
        if let Some(ref f_folder) = film.folder {
            let mut fd_mod = [0.0f32; 48];
            linear(f_folder, &ch, &mut fd_mod);
            let mut dg = [0.0f32; 24];
            for j in 0..24 {
                dg[j] = 1.0 + fd_mod[j].tanh();
            }
            let db = &fd_mod[24..48];
            let mut d_sum = [0.0f32; 24];
            let mut d_mx = [f32::NEG_INFINITY; 24];
            for i in 0..spec::OWN_FOLDER_TOKENS {
                if !folder_present[i] {
                    continue;
                }
                for j in 0..24 {
                    let v = (folder_raw[i][j] * dg[j] + db[j]).max(0.0);
                    d_sum[j] += v;
                    if v > d_mx[j] {
                        d_mx[j] = v;
                    }
                }
            }
            for j in 0..24 {
                feat[folder_at + j] = d_sum[j] * 0.0625;
            }
            if se.has_folder_max {
                if folder_any {
                    feat[folder_max_at..folder_max_at + 24].copy_from_slice(&d_mx);
                } else {
                    feat[folder_max_at..folder_max_at + 24].fill(0.0);
                }
            }
        }
    }

    debug_assert_eq!(at, eval_in);
    at
}

fn eval_state_eval_full(se: &StateEval, obs: &Observation) -> [f32; 5] {
    let mut feat = [0.0f32; 1152];
    let at = eval_state_eval_features(se, obs, &mut feat);

    let mut out = [0.0f32; 5];
    macro_rules! run_mlp {
        ($n1:expr, $n2:expr, $fc1:expr, $fc2:expr, $fc3:expr, $lin_out:expr) => {{
            let mut h1 = [0.0f32; $n1];
            $fc1.relu(&feat[..at], &[], &mut h1);
            let mut h2 = [0.0f32; $n2];
            $fc2.relu(&h1, &[], &mut h2);
            let mut h3 = [0.0f32; $n2];
            $fc3.relu_add(&h2, &h2, &mut h3);
            for r in 0..3 {
                let row = &$lin_out.w[r * $n2..(r + 1) * $n2];
                let mut acc = $lin_out.b[r];
                for c in 0..$n2 {
                    acc += row[c] * h3[c];
                }
                out[r] = acc;
            }
        }};
    }
    match &se.mlp {
        StateEvalMlp::W512 { fc1, fc2, fc3, out: lin_out } => run_mlp!(512, 256, fc1, fc2, fc3, lin_out),
        StateEvalMlp::W768 { fc1, fc2, fc3, out: lin_out } => run_mlp!(768, 384, fc1, fc2, fc3, lin_out),
        StateEvalMlp::W1024 { fc1, fc2, fc3, out: lin_out } => run_mlp!(1024, 512, fc1, fc2, fc3, lin_out),
    }
    if let Some(ref lt) = se.lt {
        macro_rules! run_lt {
            ($n1:expr, $n2:expr, $fc1:expr, $fc2:expr, $lin_out:expr) => {{
                let mut l1 = [0.0f32; $n1];
                $fc1.relu(&feat[..at], &[], &mut l1);
                let mut l2 = [0.0f32; $n2];
                $fc2.relu(&l1, &[], &mut l2);
                for r in 0..2 {
                    let row = &$lin_out.w[r * $n2..(r + 1) * $n2];
                    let mut acc = $lin_out.b[r];
                    for c in 0..$n2 {
                        acc += row[c] * l2[c];
                    }
                    out[3 + r] = acc;
                }
            }};
        }
        match lt {
            StateEvalLt::W256 { fc1, fc2, out: lin_out } => run_lt!(256, 128, fc1, fc2, lin_out),
            StateEvalLt::W384 { fc1, fc2, out: lin_out } => run_lt!(384, 192, fc1, fc2, lin_out),
            StateEvalLt::W512 { fc1, fc2, out: lin_out } => run_lt!(512, 256, fc1, fc2, lin_out),
        }
    }
    out
}

impl Network {
    /// Run a stateless forward pass on `obs`, computing the requested `heads`.
    pub fn forward(&self, obs: &Observation, heads: Heads, s: &mut Scratch) -> Output {
        if heads == Heads::Value && self.pure_hp_value {
            let gbuf = &obs.sets[spec::GENERAL];
            let hp_diff = if gbuf.mask[0] {
                let own_frac = gbuf.x[spec::general::own_hp + 2];
                let other_vis = gbuf.x[spec::general::other_hp];
                let other_frac = gbuf.x[spec::general::other_hp + 3];
                own_frac - (other_vis * other_frac + (1.0 - other_vis))
            } else {
                0.0
            };
            return Output { value: (self.hp_scale * hp_diff).tanh(), ..Output::default() };
        }
        let d = self.d;
        s.at.clear();
        s.slot_at.fill(None);
        s.single_at.fill(None);

        // 1. Token encoding (non-pool-only tokens first, then pool-only).
        let mut n = 0usize;
        let mut n_trans = 0usize;
        for pass in [false, true] {
            for (si, set) in self.sets.iter().enumerate() {
                if set.pool_only != pass {
                    continue;
                }
                let buf = &obs.sets[set.source];
                let single_idx = self.singles.iter().position(|&x| x == si);
                for local in 0..set.count {
                    let src_idx = set.first + local;
                    if !buf.mask[src_idx] {
                        continue;
                    }
                    let x = &buf.x[src_idx * set.width..(src_idx + 1) * set.width];
                    let xn = &mut s.xn[..set.width];
                    for i in 0..set.width {
                        xn[i] = ((x[i] - set.mean[i]) * set.inv_std[i]).clamp(-self.clip, self.clip);
                    }
                    let th = &mut s.th[..set.fc1.rows];
                    linear_relu(&set.fc1, xn, th);
                    let out = &mut s.t[n * d..(n + 1) * d];
                    linear(&set.fc2, th, out);
                    for j in 0..d {
                        out[j] += set.type_emb[j];
                    }
                    let ids = &buf.ids[src_idx * set.ids..(src_idx + 1) * set.ids];
                    for &id in ids {
                        if id > 0 {
                            let emb = &self.names[id as usize * d..(id as usize + 1) * d];
                            for j in 0..d {
                                out[j] += emb[j];
                            }
                        }
                    }
                    if si == self.pointer {
                        s.slot_at[local] = Some(n);
                    }
                    if let Some(idx) = single_idx {
                        s.single_at[idx] = Some(n);
                    }
                    s.at.push((si, local));
                    n += 1;
                }
            }
            if !pass {
                n_trans = n;
            }
        }

        // 2. Transformer blocks over non-pool-only tokens.
        if n_trans > 0 {
            let nh = self.heads;
            let dh = d / nh;
            let scale = 1.0 / (dh as f32).sqrt();
            for block in &self.blocks {
                for i in 0..n_trans {
                    layer_norm(&block.ln1, &s.t[i * d..(i + 1) * d], &mut s.a[i * d..(i + 1) * d]);
                }
                let len = n_trans * d;
                let normalized = &s.a[..len];
                project_tokens(&block.q, normalized, &mut s.q[..len]);
                project_tokens(&block.k, normalized, &mut s.k[..len]);
                project_tokens(&block.v, normalized, &mut s.v[..len]);
                for h in 0..nh {
                    let off = h * dh;
                    for i in 0..n_trans {
                        let qi = &s.q[i * d + off..i * d + off + dh];
                        let mut mx = f32::NEG_INFINITY;
                        for j in 0..n_trans {
                            let kj = &s.k[j * d + off..j * d + off + dh];
                            let sc = dot(qi, kj) * scale;
                            s.w[j] = sc;
                            mx = mx.max(sc);
                        }
                        let mut sum = 0.0f32;
                        for j in 0..n_trans {
                            let e = (s.w[j] - mx).exp();
                            s.w[j] = e;
                            sum += e;
                        }
                        let inv = 1.0 / sum;
                        let oi = &mut s.o[i * d + off..i * d + off + dh];
                        oi.fill(0.0);
                        for j in 0..n_trans {
                            let wt = s.w[j] * inv;
                            let vj = &s.v[j * d + off..j * d + off + dh];
                            for c in 0..dh {
                                oi[c] += wt * vj[c];
                            }
                        }
                    }
                }
                // Attention is complete. Reuse its scratch space for both residual branches.
                project_tokens(&block.o, &s.o[..len], &mut s.q[..len]);
                for (t, &delta) in s.t[..len].iter_mut().zip(&s.q) {
                    *t += delta;
                }
                for (t, a) in s.t[..len].chunks_exact(d).zip(s.a.chunks_exact_mut(d)) {
                    layer_norm(&block.ln2, t, a);
                }
                let ff = &mut s.ff[..n_trans * block.ff1.rows];
                project_tokens(&block.ff1, &s.a[..len], ff);
                for x in &mut *ff {
                    *x = x.max(0.0);
                }
                project_tokens(&block.ff2, ff, &mut s.q[..len]);
                for (t, &delta) in s.t[..len].iter_mut().zip(&s.q) {
                    *t += delta;
                }
            }
        }

        // Final LayerNorm on all present tokens.
        for i in 0..n {
            let ti = &mut s.t[i * d..(i + 1) * d];
            layer_norm(&self.ln_f, ti, &mut s.row);
            ti.copy_from_slice(&s.row);
        }

        // 3. Attention pool + direct single-token reads -> z.
        let ph = self.pool_heads;
        s.pool_in.fill(0.0);
        if n > 0 {
            for i in 0..n {
                linear(&self.pool_score, &s.t[i * d..(i + 1) * d], &mut s.scores[i * ph..(i + 1) * ph]);
            }
            for p in 0..ph {
                let mut mx = f32::NEG_INFINITY;
                for i in 0..n {
                    mx = mx.max(s.scores[i * ph + p]);
                }
                let mut sum = 0.0f32;
                for i in 0..n {
                    let e = (s.scores[i * ph + p] - mx).exp();
                    s.scores[i * ph + p] = e;
                    sum += e;
                }
                let inv = 1.0 / sum;
                let dst = &mut s.pool_in[p * d..(p + 1) * d];
                for i in 0..n {
                    let wt = s.scores[i * ph + p] * inv;
                    s.scores[i * ph + p] = wt;
                    let ti = &s.t[i * d..(i + 1) * d];
                    for c in 0..d {
                        dst[c] += wt * ti[c];
                    }
                }
            }
        }
        for (k, &idx) in s.single_at.iter().enumerate() {
            if let Some(i) = idx {
                s.pool_in[(ph + k) * d..(ph + k + 1) * d].copy_from_slice(&s.t[i * d..(i + 1) * d]);
            }
        }
        linear_relu(&self.pool_out, &s.pool_in, &mut s.z);

        // 4. Heads.
        let mut out = Output::default();
        // Value is always computed (tanh in [-1, 1], with learnable hp_scale skip connection on visible HP lead).
        {
            let h = &mut s.hh[..self.value1.rows];
            linear_relu(&self.value1, &s.z, h);
            let mut v = [0.0f32; 1];
            linear(&self.value2, h, &mut v);
            let gbuf = &obs.sets[spec::GENERAL];
            let hp_diff = if gbuf.mask[0] {
                let own_frac = gbuf.x[spec::general::own_hp + 2];
                let other_vis = gbuf.x[spec::general::other_hp];
                let other_frac = gbuf.x[spec::general::other_hp + 3];
                own_frac - (other_vis * other_frac + (1.0 - other_vis))
            } else {
                0.0
            };
            out.value = (self.hp_scale * hp_diff + v[0]).tanh();
        }
        if matches!(heads, Heads::All | Heads::ScreenValue) {
            if heads == Heads::All {
                let h = &mut s.hh[..self.hp1.rows];
                linear_relu(&self.hp1, &s.z, h);
                let mut v = [0.0f32; 1];
                linear(&self.hp2, h, &mut v);
                out.hp_delta = Some(v[0]);
            }
            if let Some((vh1, vh2)) = &self.vhand {
                let h = &mut s.hh[..vh1.rows];
                linear_relu(vh1, &s.z, h);
                let mut vh = [0.0f32; 1];
                linear(vh2, h, &mut vh);
                out.v_hand = Some(vh[0]);
            }
        }
        if matches!(heads, Heads::FightRoot | Heads::All) {
            let h = &mut s.hh[..self.fight1.rows];
            linear_relu(&self.fight1, &s.z, h);
            let mut fl = [0.0f32; spec::FIGHT_ACTIONS];
            linear(&self.fight2, h, &mut fl);
            out.fight = Some(fl);

            let oh = &mut s.hh[..self.opp1.rows];
            linear_relu(&self.opp1, &s.z, oh);
            let mut ol = [0.0f32; spec::FIGHT_ACTIONS];
            linear(&self.opp2, oh, &mut ol);
            out.opp = Some(ol);
        }
        if matches!(heads, Heads::Screen | Heads::All) {
            let mut sc = [f32::NEG_INFINITY; spec::SCREEN_ACTIONS];
            // Core contribution for ptr1: W[:, d:] * z + b (computed once).
            let pr = self.ptr1.rows;
            let pc = self.ptr1.cols;
            for r in 0..pr {
                let row_w = &self.ptr1.w[r * pc + d..(r + 1) * pc];
                s.pc[r] = dot(row_w, &s.z) + self.ptr1.b[r];
            }
            for slot in 0..spec::SLOT_TOKENS {
                if let Some(ti) = s.slot_at[slot] {
                    let tok = &s.t[ti * d..(ti + 1) * d];
                    for r in 0..pr {
                        let row_w = &self.ptr1.w[r * pc..r * pc + d];
                        s.pu[r] = (dot(row_w, tok) + s.pc[r]).max(0.0);
                    }
                    let mut v = [0.0f32; 1];
                    linear(&self.ptr2, &s.pu[..pr], &mut v);
                    sc[slot] = v[0];
                }
            }
            let eh = &mut s.hh[..self.entry1.rows];
            linear_relu(&self.entry1, &s.z, eh);
            linear(&self.entry2, eh, &mut sc[spec::SLOT_TOKENS..]);
            out.screen = Some(sc);
        }
        out
    }

    /// Extract live screen-oriented 6×3 Transformer pooled attention and 32-cell `z` activations
    /// from the scratch buffers of the most recent [`Network::forward`] call (zero extra matmuls).
    pub fn extract_viz(&self, obs: &Observation, side: u8, s: &Scratch) -> ([f32; 18], [f32; 32]) {
        let mut panel_attn = [0.0f32; 18];
        let ph = self.pool_heads.max(1);
        let inv_ph = 1.0 / ph as f32;
        for (i, &(si, local)) in s.at.iter().enumerate() {
            let mut attn = 0.0f32;
            for p in 0..ph {
                attn += s.scores[i * ph + p];
            }
            attn *= inv_ph;
            let set = &self.sets[si];
            let src_idx = set.first + local;
            if set.source == spec::PANELS && src_idx < 18 {
                let my = src_idx / 6;
                let mx = src_idx % 6;
                let sx = if (side & 1) == 1 { 5 - mx } else { mx };
                panel_attn[my * 6 + sx] += attn;
            } else if set.source == spec::OBJECTS {
                let buf = &obs.sets[spec::OBJECTS];
                let w = spec::SETS[spec::OBJECTS].width;
                let base = src_idx * w;
                if base + spec::objects::panel + 1 < buf.x.len() {
                    let mx_raw = (buf.x[base + spec::objects::panel] * 7.0).round() as i32;
                    let y_raw = (buf.x[base + spec::objects::panel + 1] * 4.0).round() as i32;
                    if (1..=6).contains(&mx_raw) && (1..=3).contains(&y_raw) {
                        let sx = if (side & 1) == 1 { (6 - mx_raw) as usize } else { (mx_raw - 1) as usize };
                        let sy = (y_raw - 1) as usize;
                        panel_attn[sy * 6 + sx] += attn;
                    }
                }
            }
        }
        let max_p = panel_attn.iter().copied().fold(0.0f32, f32::max);
        if max_p > 1e-12 {
            for v in &mut panel_attn {
                // Gamma-compress (`^0.45`) so secondary attended panels stay legible even when
                // one panel or projectile receives a sharp softmax spike.
                *v = (*v / max_p).clamp(0.0, 1.0).powf(0.45);
            }
        }

        let mut act = [0.0f32; 32];
        if !s.z.is_empty() {
            let n = s.z.len();
            let mut max_a = 0.25f32;
            for (bi, dst) in act.iter_mut().enumerate() {
                let st = bi * n / 32;
                let en = ((bi + 1) * n / 32).max(st + 1).min(n);
                let mut sum = 0.0f32;
                for &v in &s.z[st..en] {
                    sum += v.abs();
                }
                let avg = sum / (en - st) as f32;
                *dst = avg;
                max_a = max_a.max(avg);
            }
            for v in &mut act {
                *v = (*v / max_a).clamp(0.0, 1.0);
            }
        }
        (panel_attn, act)
    }
}

/// Choose a legal action from masked `logits` using `temperature`, `epsilon`, and `greedy`.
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

/// Apply one projection to a sequence of tokens, preserving the scalar path for
/// other model widths and for the last one to three tokens.
fn project_tokens(l: &Linear, x: &[f32], out: &mut [f32]) {
    debug_assert_eq!(x.len() / l.cols * l.rows, out.len());
    match l.cols {
        80 => project_four::<80>(l, x, out),
        160 => project_four::<160>(l, x, out),
        320 => project_four::<320>(l, x, out),
        _ => {
            for (token, dst) in x.chunks_exact(l.cols).zip(out.chunks_exact_mut(l.rows)) {
                linear(l, token, dst);
            }
        }
    }
}

/// Reuse each weight vector across four tokens. Keep the eight lanes and the
/// order of additions identical to `dot` so close policy scores break ties identically.
fn project_four<const N: usize>(l: &Linear, x: &[f32], out: &mut [f32]) {
    debug_assert!(N.is_multiple_of(8) && N == l.cols);
    let (tokens, tail) = x.as_chunks::<N>();
    debug_assert!(tail.is_empty());
    let (groups, rem) = tokens.as_chunks::<4>();
    let weights = l.w.as_chunks::<N>().0;
    for (group, dst) in groups.iter().zip(out.chunks_exact_mut(4 * l.rows)) {
        for (r, (w, &bias)) in weights.iter().zip(&l.b).enumerate() {
            let mut sums = [[0.0; 8]; 4];
            for c in 0..N / 8 {
                for b in 0..4 {
                    for k in 0..8 {
                        sums[b][k] += w[c * 8 + k] * group[b][c * 8 + k];
                    }
                }
            }
            for (b, a) in sums.iter().enumerate() {
                dst[b * l.rows + r] = sum_lanes(a) + bias;
            }
        }
    }
    let tail = &mut out[groups.len() * 4 * l.rows..];
    for (token, dst) in rem.iter().zip(tail.chunks_exact_mut(l.rows)) {
        linear(l, token, dst);
    }
}

#[inline]
fn sum_lanes(a: &[f32; 8]) -> f32 {
    (a[0] + a[1]) + (a[2] + a[3]) + (a[4] + a[5]) + (a[6] + a[7])
}

#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    debug_assert_eq!(a.len(), b.len());
    let mut acc = [0.0f32; 8];
    let (ac, ar) = a.as_chunks::<8>();
    let (bc, br) = b.as_chunks::<8>();
    for (x, y) in ac.iter().zip(bc) {
        for k in 0..8 {
            acc[k] += x[k] * y[k];
        }
    }
    let mut s = sum_lanes(&acc);
    for (&x, &y) in ar.iter().zip(br) {
        s += x * y;
    }
    s
}

#[inline]
fn linear(l: &Linear, x: &[f32], out: &mut [f32]) {
    let cols = l.cols;
    for r in 0..l.rows {
        out[r] = dot(&l.w[r * cols..(r + 1) * cols], x) + l.b[r];
    }
}

#[inline]
fn linear_relu(l: &Linear, x: &[f32], out: &mut [f32]) {
    let cols = l.cols;
    for r in 0..l.rows {
        out[r] = (dot(&l.w[r * cols..(r + 1) * cols], x) + l.b[r]).max(0.0);
    }
}

#[inline]
fn layer_norm(n: &Norm, x: &[f32], out: &mut [f32]) {
    let d = x.len() as f32;
    let mean: f32 = x.iter().sum::<f32>() / d;
    let var: f32 = x.iter().map(|&v| { let t = v - mean; t * t }).sum::<f32>() / d;
    let inv = 1.0 / (var + n.eps).sqrt();
    for i in 0..x.len() {
        out[i] = (x[i] - mean) * inv * n.w[i] + n.b[i];
    }
}

#[inline]
fn silu(x: f32) -> f32 {
    x / (1.0 + (-x).exp())
}

fn eval_dual_head(
    se: &StateEval,
    head: &DualSensorRlHead,
    obs: &Observation,
    sensors: &[f32],
    out: &mut [f32],
) {
    let n_act = head.n_act;
    let s_dim = head.s_dim;
    let mut feat = [0.0f32; 1152];
    let at = eval_state_eval_features(se, obs, &mut feat);
    debug_assert_eq!(at, head.state1.cols);

    // Branch B state bottleneck (64-dim)
    let mut st_raw = [0.0f32; 64];
    linear(&head.state1, &feat[..at], &mut st_raw);
    let mut st_ln = [0.0f32; 64];
    layer_norm(&head.state1_ln, &st_raw, &mut st_ln);
    let mut h_state = [0.0f32; 64];
    for j in 0..64 {
        h_state[j] = silu(st_ln[j]);
    }

    // Shared per-action sensor encoder (64-dim)
    let mut h_act = [[0.0f32; 64]; 24];
    let mut h_mean = [0.0f32; 64];
    let mut h_max = [f32::NEG_INFINITY; 64];
    let mut act_in = [0.0f32; 48];
    let in_len = s_dim + n_act;
    let mut a1_raw = [0.0f32; 64];
    let mut a2_raw = [0.0f32; 64];
    for a in 0..n_act {
        act_in[..in_len].fill(0.0);
        let base = a * s_dim;
        for k in 0..s_dim {
            act_in[k] = sensors[base + k].clamp(-5.0, 5.0);
        }
        act_in[s_dim + a] = 1.0;
        linear(&head.act1, &act_in[..in_len], &mut a1_raw);
        for j in 0..64 {
            a1_raw[j] = silu(a1_raw[j]);
        }
        linear(&head.act2, &a1_raw, &mut a2_raw);
        for j in 0..64 {
            let v = silu(a2_raw[j] + a1_raw[j]);
            h_act[a][j] = v;
            h_mean[j] += v;
            if v > h_max[j] {
                h_max[j] = v;
            }
        }
    }
    let inv_a = 1.0 / (n_act as f32);
    for j in 0..64 {
        h_mean[j] *= inv_a;
    }

    let mut phys_in = [0.0f32; 64 * 3];
    phys_in[64..128].copy_from_slice(&h_mean);
    phys_in[128..192].copy_from_slice(&h_max);
    let mut phys_h = [0.0f32; 64];
    let mut phys_o = [0.0f32; 1];

    let mut ctx_in = [0.0f32; 64 + 64 * 3];
    ctx_in[..64].copy_from_slice(&h_state);
    ctx_in[128..192].copy_from_slice(&h_mean);
    ctx_in[192..256].copy_from_slice(&h_max);
    let mut ctx_h = [0.0f32; 128];
    let mut ctx_o = [0.0f32; 1];

    for a in 0..n_act {
        phys_in[..64].copy_from_slice(&h_act[a]);
        linear(&head.phys1, &phys_in, &mut phys_h);
        for j in 0..64 {
            phys_h[j] = silu(phys_h[j]);
        }
        linear(&head.phys2, &phys_h, &mut phys_o);

        ctx_in[64..128].copy_from_slice(&h_act[a]);
        linear(&head.ctx1, &ctx_in, &mut ctx_h);
        for j in 0..128 {
            ctx_h[j] = silu(ctx_h[j]);
        }
        linear(&head.ctx2, &ctx_h, &mut ctx_o);

        out[a] = phys_o[0] + ctx_o[0];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_batches_match_individual_projections() {
        let values = |len: usize| (0..len).map(|i| ((i * 71 % 319) as f32 - 150.0) / 97.0).collect::<Vec<_>>();
        for cols in [16, 160, 320] {
            let rows = 19;
            let l = Linear { w: values(rows * cols), b: values(rows), rows, cols };
            for n in 0..=11 {
                let x = values(n * cols);
                let mut result = vec![f32::NAN; n * rows];
                project_tokens(&l, &x, &mut result);
                for (t, y) in x.chunks_exact(cols).zip(result.chunks_exact(rows)) {
                    let mut reference = vec![0.0; rows];
                    linear(&l, t, &mut reference);
                    assert!(y.iter().zip(reference).all(|(a, b)| a.to_bits() == b.to_bits()));
                }
            }
        }
    }

    #[test]
    fn leaf_projections_preserve_scalar_order() {
        fn check<const N: usize>(cols: usize, embedding: &[f32]) {
            let values = |n| (0..n).map(|i| (i as f32).sin() * 7.0).collect::<Vec<_>>();
            let x = values(cols);
            let l = Linear { w: values(N * cols), b: values(N), rows: N, cols };
            let mut expected = [0.0; N];
            for (r, y) in expected.iter_mut().enumerate() {
                let mut acc = l.b[r] + embedding.get(r).copied().unwrap_or(0.0);
                for c in 0..cols {
                    let v = if embedding.is_empty() { x[c] } else { x[c].clamp(-5.0, 5.0) };
                    acc += l.w[r * cols + c] * v;
                }
                *y = acc.max(0.0);
            }
            let mut actual = [0.0; N];
            LeafLinear::<N>::pack(l).relu(&x, embedding, &mut actual);
            assert_eq!(actual, expected);
        }
        check::<24>(spec::panels::WIDTH, &[0.0; 8]);
        check::<32>(spec::chips::WIDTH, &[0.125; 8]);
        check::<256>(spec::general::WIDTH + 208, &[]);
        check::<128>(256, &[]);
    }

    /// Verifies a `NETTAI_AI_WEIGHTS` safetensors file loads cleanly and has Easy/Normal/Hard.
    #[test]
    #[ignore]
    fn weights_to_publish_play_at_three_levels() {
        let path = std::env::var("NETTAI_AI_WEIGHTS").expect("NETTAI_AI_WEIGHTS must be set");
        let bytes = std::fs::read(&path).expect("read weights");
        let net = Network::from_safetensors(&bytes).expect("parse weights");
        for lvl in ["easy", "normal", "hard"] {
            assert!(net.level(lvl).is_some(), "missing level {lvl}");
        }
        let obs = Observation::new();
        let mut scratch = net.scratch();
        let out = net.forward(&obs, Heads::All, &mut scratch);
        assert!(out.value.is_finite());
        assert!(out.fight.unwrap().iter().all(|v| v.is_finite()));
        assert!(out.opp.unwrap().iter().all(|v| v.is_finite()));
    }
}
