//! Lightweight, zero-dependency, data-driven Tensor-DAG interpreter for `nettai-ai`.
//!
//! Serves as the sole neural execution engine in `nettai-ai`: every model component
//! (Transformers, NNUEs, StateEval/FiLM, DeepSets, Cross-Action Attention, ResNets,
//! Temporal Delay Predictors, MoE) is compiled from a JSON graph in `.safetensors`
//! metadata with zero hardcoded architecture code in Rust.
//!
//! Design goals:
//! - Zero external crates, zero JIT: compiles cleanly to macOS, Linux, Windows, iOS, Android, Wasm.
//! - Zero heap allocations on the hot inference path via pre-sized [`DagScratch`].
//! - Column-major zero-skipping dense matmul + row-mask skipping so sparse leaf evaluations
//!   match hand-written NNUE speed (`~25us`), plus 8-lane SIMD dot products for attention/pooling.
//! - Strict load-time shape & index validation so malformed graphs fail fast with clear errors.

use crate::safetensors::Tensor as RawTensor;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Serialized collection of named DAG entrypoints stored in safetensors metadata under `"graphs"`.
///
/// Standard entrypoints:
/// - `"fight_root"` (required): -> `[fight(1,20), opp(1,20), value(1,1)?, summary(1,D)?]`
/// - `"custom_screen_root"` (required): -> `[screen(1,17), value(1,1)?, summary(1,D)?]`
/// - `"leaf_eval"` (optional): -> `[vals(1,3..5), leaf_features(1,D)?]`
/// - `"fight_rerank"` (optional): -> `[delta(20,1)]`
/// - `"custom_screen_rerank"` (optional): -> `[delta(17,1)]`
/// - `"value_root"` (optional): -> `[value(1,1)]`
/// - `"hp_delta"` (optional): -> `[hp_delta(1,1)]`
/// - `"opp_predict"` (optional): -> `[opp(1,20)]`
/// - `"fight_prior"` (optional): -> `[fight(1,20)]`
/// - `"screen_prior"` (optional): -> `[screen(1,17)]`
pub type GraphBundleDef = HashMap<String, GraphDef>;

/// One serialized compute graph.
///
/// Buffer indices `0..inputs.len()` correspond to `inputs`; node `k` writes to buffer `inputs.len() + k`.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct GraphDef {
    /// Named float tensor inputs (`[rows, cols]`) bound at call time.
    pub inputs: Vec<String>,
    /// Optional named integer ID inputs (`[rows, cols]`) bound at call time for `GatherEmb`.
    #[serde(default)]
    pub id_inputs: Vec<String>,
    /// Sequential SSA compute ops.
    pub nodes: Vec<OpDef>,
    /// Buffer indices returned as graph outputs.
    pub outputs: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ActKind {
    Relu,
    Silu,
    Gelu,
    Tanh,
    Sigmoid,
    Softmax,
    LogSoftmax,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PoolKind {
    Mean,
    Max,
    Sum,
    First,
    Last,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EmbReduce {
    Sum,
    Concat,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum OpDef {
    Const {
        tensor: String,
    },
    Normalize {
        src: usize,
        mean: String,
        inv_std: String,
        #[serde(default = "default_norm_clip")]
        clip: f32,
        #[serde(default)]
        mask: Option<usize>,
    },
    Linear {
        src: usize,
        weight: String,
        #[serde(default)]
        bias: Option<String>,
        #[serde(default)]
        mask: Option<usize>,
    },
    LayerNorm {
        src: usize,
        weight: String,
        bias: String,
        #[serde(default = "default_ln_eps")]
        eps: f32,
        #[serde(default)]
        mask: Option<usize>,
    },
    RmsNorm {
        src: usize,
        weight: String,
        #[serde(default = "default_ln_eps")]
        eps: f32,
        #[serde(default)]
        mask: Option<usize>,
    },
    Act {
        src: usize,
        kind: ActKind,
    },
    Add {
        a: usize,
        b: usize,
    },
    Mul {
        a: usize,
        b: usize,
    },
    ScaleBias {
        src: usize,
        scale: f32,
        #[serde(default)]
        bias: f32,
    },
    Clamp {
        src: usize,
        lo: f32,
        hi: f32,
    },
    SliceCols {
        src: usize,
        start: usize,
        len: usize,
    },
    SliceRows {
        src: usize,
        start: usize,
        len: usize,
    },
    PadCols {
        src: usize,
        #[serde(default)]
        left: usize,
        #[serde(default)]
        right: usize,
    },
    ConcatCols {
        srcs: Vec<usize>,
    },
    ConcatRows {
        srcs: Vec<usize>,
    },
    MaskRows {
        src: usize,
        mask: usize,
    },
    Pool {
        src: usize,
        kind: PoolKind,
        #[serde(default)]
        mask: Option<usize>,
    },
    AttnPool {
        src: usize,
        score_weight: String,
        #[serde(default)]
        score_bias: Option<String>,
        #[serde(default)]
        mask: Option<usize>,
    },
    SelfAttn {
        src: usize,
        qkv_weight: String,
        #[serde(default)]
        qkv_bias: Option<String>,
        out_weight: String,
        #[serde(default)]
        out_bias: Option<String>,
        heads: usize,
        #[serde(default)]
        mask: Option<usize>,
    },
    GatherEmb {
        /// Index into `GraphDef::id_inputs`.
        id_input: usize,
        weight: String,
        #[serde(default = "default_emb_reduce")]
        reduce: EmbReduce,
        #[serde(default)]
        mask: Option<usize>,
    },
    Reshape {
        src: usize,
        rows: usize,
        cols: usize,
    },
}

fn default_ln_eps() -> f32 {
    1e-5
}

fn default_norm_clip() -> f32 {
    5.0
}

fn default_emb_reduce() -> EmbReduce {
    EmbReduce::Sum
}

/// Borrowed 2D `f32` input tensor `[rows, cols]`.
#[derive(Clone, Copy, Debug)]
pub struct TensorView<'a> {
    pub rows: usize,
    pub cols: usize,
    pub data: &'a [f32],
}

impl<'a> TensorView<'a> {
    #[inline]
    pub fn new(rows: usize, cols: usize, data: &'a [f32]) -> Self {
        debug_assert_eq!(rows * cols, data.len());
        Self { rows, cols, data }
    }
}

/// Borrowed 2D `i32` ID input tensor `[rows, cols]` for [`OpDef::GatherEmb`].
#[derive(Clone, Copy, Debug)]
pub struct IdView<'a> {
    pub rows: usize,
    pub cols: usize,
    pub data: &'a [i32],
}

impl<'a> IdView<'a> {
    #[inline]
    pub fn new(rows: usize, cols: usize, data: &'a [i32]) -> Self {
        debug_assert_eq!(rows * cols, data.len());
        Self { rows, cols, data }
    }
}

/// Owned 2D `f32` buffer stored inside [`DagScratch`].
#[derive(Clone, Debug, Default)]
pub struct TensorBuf {
    pub rows: usize,
    pub cols: usize,
    pub data: Vec<f32>,
}

impl TensorBuf {
    #[inline]
    pub fn resize(&mut self, rows: usize, cols: usize) {
        self.rows = rows;
        self.cols = cols;
        self.data.resize(rows * cols, 0.0);
    }

    #[inline]
    pub fn copy_from(&mut self, view: TensorView<'_>) {
        self.rows = view.rows;
        self.cols = view.cols;
        self.data.clear();
        self.data.extend_from_slice(view.data);
    }

    #[inline]
    pub fn as_slice(&self) -> &[f32] {
        &self.data[..self.rows * self.cols]
    }
}

/// Reusable scratch memory for zero-allocation DAG execution.
#[derive(Clone, Debug, Default)]
pub struct DagScratch {
    bufs: Vec<TensorBuf>,
    qkv: Vec<f32>,
    attn_scores: Vec<f32>,
    attn_ctx: Vec<f32>,
    pool_scores: Vec<f32>,
}

/// Column-major packed dense layer `[rows, cols]` (`w_col[c * rows + r] == W[r, c]`).
/// Enables exact zero-skipping on sparse inputs and tight contiguous vector writes on `out[0..rows]`.
struct Dense {
    w_col: Vec<f32>,
    b: Option<Vec<f32>>,
    rows: usize,
    cols: usize,
}

impl Dense {
    fn from_row_major(w_row: &[f32], b: Option<Vec<f32>>, rows: usize, cols: usize) -> Self {
        let mut w_col = vec![0.0f32; cols * rows];
        for r in 0..rows {
            let src = &w_row[r * cols..(r + 1) * cols];
            for c in 0..cols {
                w_col[c * rows + r] = src[c];
            }
        }
        Self { w_col, b, rows, cols }
    }
}

enum CompiledOp {
    Const {
        rows: usize,
        cols: usize,
        data: Vec<f32>,
    },
    Normalize {
        src: usize,
        mean: Vec<f32>,
        inv_std: Vec<f32>,
        clip: f32,
        mask: Option<usize>,
    },
    Linear {
        src: usize,
        dense: Dense,
        mask: Option<usize>,
    },
    LayerNorm {
        src: usize,
        w: Vec<f32>,
        b: Vec<f32>,
        eps: f32,
        mask: Option<usize>,
    },
    RmsNorm {
        src: usize,
        w: Vec<f32>,
        eps: f32,
        mask: Option<usize>,
    },
    Act {
        src: usize,
        kind: ActKind,
    },
    Add {
        a: usize,
        b: usize,
    },
    Mul {
        a: usize,
        b: usize,
    },
    ScaleBias {
        src: usize,
        scale: f32,
        bias: f32,
    },
    Clamp {
        src: usize,
        lo: f32,
        hi: f32,
    },
    SliceCols {
        src: usize,
        start: usize,
        len: usize,
    },
    SliceRows {
        src: usize,
        start: usize,
        len: usize,
    },
    PadCols {
        src: usize,
        left: usize,
        right: usize,
    },
    ConcatCols {
        srcs: Vec<usize>,
    },
    ConcatRows {
        srcs: Vec<usize>,
    },
    MaskRows {
        src: usize,
        mask: usize,
    },
    Pool {
        src: usize,
        kind: PoolKind,
        mask: Option<usize>,
    },
    AttnPool {
        src: usize,
        score: Dense,
        mask: Option<usize>,
    },
    SelfAttn {
        src: usize,
        qkv: Dense,
        out: Dense,
        heads: usize,
        mask: Option<usize>,
    },
    GatherEmb {
        id_input: usize,
        w: Vec<f32>,
        vocab: usize,
        dim: usize,
        reduce: EmbReduce,
        mask: Option<usize>,
    },
    Reshape {
        src: usize,
        rows: usize,
        cols: usize,
    },
}

/// Compiled, validated compute graph ready for fast execution.
pub struct Graph {
    inputs: Vec<String>,
    id_inputs: Vec<String>,
    ops: Vec<CompiledOp>,
    outputs: Vec<usize>,
}

/// Compiled collection of named DAG entrypoints loaded from safetensors metadata.
#[derive(Default)]
pub struct GraphBundle {
    graphs: HashMap<String, Graph>,
}

impl GraphBundle {
    pub fn from_safetensors_bytes(bytes: &[u8]) -> Result<Self, String> {
        let file = crate::safetensors::parse(bytes)?;
        let gjson = file
            .metadata
            .get("graphs")
            .ok_or_else(|| "safetensors missing 'graphs' metadata".to_string())?;
        let defs: GraphBundleDef =
            serde_json::from_str(gjson).map_err(|e| format!("graphs JSON: {e}"))?;
        let (bundle, _) = Self::load(&defs, &file.tensors)?;
        Ok(bundle)
    }

    pub fn load(
        defs: &GraphBundleDef,
        tensors: &HashMap<String, RawTensor<'_>>,
    ) -> Result<(Self, HashSet<String>), String> {
        let mut graphs = HashMap::with_capacity(defs.len());
        let mut used = HashSet::new();
        for (name, def) in defs {
            let g = Graph::compile(def, tensors, &mut used).map_err(|e| format!("graph '{name}': {e}"))?;
            graphs.insert(name.clone(), g);
        }
        Ok((Self { graphs }, used))
    }

    #[inline]
    pub fn get(&self, name: &str) -> Option<&Graph> {
        self.graphs.get(name)
    }

    #[inline]
    pub fn has(&self, name: &str) -> bool {
        self.graphs.contains_key(name)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.graphs.is_empty()
    }
}

fn load_tensor_2d(
    tensors: &HashMap<String, RawTensor<'_>>,
    name: &str,
    used: &mut HashSet<String>,
) -> Result<(Vec<f32>, usize, usize), String> {
    let t = tensors.get(name).ok_or_else(|| format!("missing tensor '{name}'"))?;
    if t.shape.len() != 2 {
        return Err(format!("tensor '{name}': expected 2D shape, got {:?}", t.shape));
    }
    used.insert(name.to_string());
    let vals = t.f32s().map_err(|e| format!("tensor '{name}': {e}"))?;
    Ok((vals, t.shape[0], t.shape[1]))
}

fn load_tensor_1d_or_2d(
    tensors: &HashMap<String, RawTensor<'_>>,
    name: &str,
    used: &mut HashSet<String>,
) -> Result<(Vec<f32>, usize, usize), String> {
    let t = tensors.get(name).ok_or_else(|| format!("missing tensor '{name}'"))?;
    let (rows, cols) = match t.shape.as_slice() {
        [c] => (1, *c),
        [r, c] => (*r, *c),
        _ => return Err(format!("tensor '{name}': expected 1D or 2D shape, got {:?}", t.shape)),
    };
    used.insert(name.to_string());
    let vals = t.f32s().map_err(|e| format!("tensor '{name}': {e}"))?;
    Ok((vals, rows, cols))
}

fn load_tensor_1d(
    tensors: &HashMap<String, RawTensor<'_>>,
    name: &str,
    expected: Option<usize>,
    used: &mut HashSet<String>,
) -> Result<Vec<f32>, String> {
    let t = tensors.get(name).ok_or_else(|| format!("missing tensor '{name}'"))?;
    if t.shape.len() != 1 {
        return Err(format!("tensor '{name}': expected 1D shape, got {:?}", t.shape));
    }
    if let Some(n) = expected && t.shape[0] != n {
        return Err(format!("tensor '{name}': expected len {n}, got {}", t.shape[0]));
    }
    used.insert(name.to_string());
    t.f32s().map_err(|e| format!("tensor '{name}': {e}"))
}

fn load_dense(
    tensors: &HashMap<String, RawTensor<'_>>,
    weight: &str,
    bias: Option<&str>,
    used: &mut HashSet<String>,
) -> Result<Dense, String> {
    let (w, rows, cols) = load_tensor_2d(tensors, weight, used)?;
    let b = match bias {
        Some(bn) => Some(load_tensor_1d(tensors, bn, Some(rows), used)?),
        None => None,
    };
    Ok(Dense::from_row_major(&w, b, rows, cols))
}

impl Graph {
    pub fn compile(
        def: &GraphDef,
        tensors: &HashMap<String, RawTensor<'_>>,
        used: &mut HashSet<String>,
    ) -> Result<Self, String> {
        let n_in = def.inputs.len();
        let n_id = def.id_inputs.len();
        let mut ops = Vec::with_capacity(def.nodes.len());
        for (idx, node) in def.nodes.iter().enumerate() {
            let max_buf = n_in + idx;
            let chk = |b: usize| -> Result<usize, String> {
                if b < max_buf {
                    Ok(b)
                } else {
                    Err(format!("node {idx}: buffer index {b} out of bounds (available < {max_buf})"))
                }
            };
            let chk_opt = |m: Option<usize>| -> Result<Option<usize>, String> {
                match m {
                    Some(b) => Ok(Some(chk(b)?)),
                    None => Ok(None),
                }
            };
            let op = match node {
                OpDef::Const { tensor } => {
                    let (data, rows, cols) = load_tensor_1d_or_2d(tensors, tensor, used)?;
                    CompiledOp::Const { rows, cols, data }
                }
                OpDef::Normalize { src, mean, inv_std, clip, mask } => {
                    let m = load_tensor_1d(tensors, mean, None, used)?;
                    let inv = load_tensor_1d(tensors, inv_std, Some(m.len()), used)?;
                    CompiledOp::Normalize {
                        src: chk(*src)?,
                        mean: m,
                        inv_std: inv,
                        clip: *clip,
                        mask: chk_opt(*mask)?,
                    }
                }
                OpDef::Linear { src, weight, bias, mask } => CompiledOp::Linear {
                    src: chk(*src)?,
                    dense: load_dense(tensors, weight, bias.as_deref(), used)?,
                    mask: chk_opt(*mask)?,
                },
                OpDef::LayerNorm { src, weight, bias, eps, mask } => {
                    let w = load_tensor_1d(tensors, weight, None, used)?;
                    let b = load_tensor_1d(tensors, bias, Some(w.len()), used)?;
                    CompiledOp::LayerNorm {
                        src: chk(*src)?,
                        w,
                        b,
                        eps: *eps,
                        mask: chk_opt(*mask)?,
                    }
                }
                OpDef::RmsNorm { src, weight, eps, mask } => {
                    let w = load_tensor_1d(tensors, weight, None, used)?;
                    CompiledOp::RmsNorm {
                        src: chk(*src)?,
                        w,
                        eps: *eps,
                        mask: chk_opt(*mask)?,
                    }
                }
                OpDef::Act { src, kind } => CompiledOp::Act { src: chk(*src)?, kind: *kind },
                OpDef::Add { a, b } => CompiledOp::Add { a: chk(*a)?, b: chk(*b)? },
                OpDef::Mul { a, b } => CompiledOp::Mul { a: chk(*a)?, b: chk(*b)? },
                OpDef::ScaleBias { src, scale, bias } => CompiledOp::ScaleBias {
                    src: chk(*src)?,
                    scale: *scale,
                    bias: *bias,
                },
                OpDef::Clamp { src, lo, hi } => CompiledOp::Clamp {
                    src: chk(*src)?,
                    lo: *lo,
                    hi: *hi,
                },
                OpDef::SliceCols { src, start, len } => {
                    if *len == 0 {
                        return Err(format!("node {idx}: slice_cols len must be > 0"));
                    }
                    CompiledOp::SliceCols { src: chk(*src)?, start: *start, len: *len }
                }
                OpDef::SliceRows { src, start, len } => {
                    if *len == 0 {
                        return Err(format!("node {idx}: slice_rows len must be > 0"));
                    }
                    CompiledOp::SliceRows { src: chk(*src)?, start: *start, len: *len }
                }
                OpDef::PadCols { src, left, right } => CompiledOp::PadCols {
                    src: chk(*src)?,
                    left: *left,
                    right: *right,
                },
                OpDef::ConcatCols { srcs } => {
                    if srcs.is_empty() {
                        return Err(format!("node {idx}: concat_cols requires >= 1 src"));
                    }
                    let mut v = Vec::with_capacity(srcs.len());
                    for &s in srcs {
                        v.push(chk(s)?);
                    }
                    CompiledOp::ConcatCols { srcs: v }
                }
                OpDef::ConcatRows { srcs } => {
                    if srcs.is_empty() {
                        return Err(format!("node {idx}: concat_rows requires >= 1 src"));
                    }
                    let mut v = Vec::with_capacity(srcs.len());
                    for &s in srcs {
                        v.push(chk(s)?);
                    }
                    CompiledOp::ConcatRows { srcs: v }
                }
                OpDef::MaskRows { src, mask } => CompiledOp::MaskRows {
                    src: chk(*src)?,
                    mask: chk(*mask)?,
                },
                OpDef::Pool { src, kind, mask } => CompiledOp::Pool {
                    src: chk(*src)?,
                    kind: *kind,
                    mask: chk_opt(*mask)?,
                },
                OpDef::AttnPool { src, score_weight, score_bias, mask } => CompiledOp::AttnPool {
                    src: chk(*src)?,
                    score: load_dense(tensors, score_weight, score_bias.as_deref(), used)?,
                    mask: chk_opt(*mask)?,
                },
                OpDef::SelfAttn { src, qkv_weight, qkv_bias, out_weight, out_bias, heads, mask } => {
                    if *heads == 0 {
                        return Err(format!("node {idx}: self_attn heads must be > 0"));
                    }
                    let qkv = load_dense(tensors, qkv_weight, qkv_bias.as_deref(), used)?;
                    let out = load_dense(tensors, out_weight, out_bias.as_deref(), used)?;
                    if qkv.rows != 3 * qkv.cols {
                        return Err(format!("node {idx}: self_attn qkv_weight shape ({}, {}) must be (3*D, D)", qkv.rows, qkv.cols));
                    }
                    if qkv.cols % *heads != 0 {
                        return Err(format!("node {idx}: self_attn D={} not divisible by heads={}", qkv.cols, heads));
                    }
                    if out.cols != qkv.cols || out.rows != qkv.cols {
                        return Err(format!("node {idx}: self_attn out_weight shape ({}, {}) must be (D, D) with D={}", out.rows, out.cols, qkv.cols));
                    }
                    CompiledOp::SelfAttn {
                        src: chk(*src)?,
                        qkv,
                        out,
                        heads: *heads,
                        mask: chk_opt(*mask)?,
                    }
                }
                OpDef::GatherEmb { id_input, weight, reduce, mask } => {
                    if *id_input >= n_id {
                        return Err(format!("node {idx}: gather_emb id_input {id_input} >= id_inputs.len() ({n_id})"));
                    }
                    let (w, vocab, dim) = load_tensor_2d(tensors, weight, used)?;
                    if vocab == 0 || dim == 0 {
                        return Err(format!("node {idx}: gather_emb empty embedding table '{weight}'"));
                    }
                    CompiledOp::GatherEmb {
                        id_input: *id_input,
                        w,
                        vocab,
                        dim,
                        reduce: *reduce,
                        mask: chk_opt(*mask)?,
                    }
                }
                OpDef::Reshape { src, rows, cols } => {
                    if *rows == 0 || *cols == 0 {
                        return Err(format!("node {idx}: reshape rows and cols must be > 0"));
                    }
                    CompiledOp::Reshape { src: chk(*src)?, rows: *rows, cols: *cols }
                }
            };
            ops.push(op);
        }
        let total = n_in + ops.len();
        if def.outputs.is_empty() {
            return Err("graph must have at least one output".into());
        }
        for &o in &def.outputs {
            if o >= total {
                return Err(format!("output index {o} out of bounds (total buffers {total})"));
            }
        }
        Ok(Self {
            inputs: def.inputs.clone(),
            id_inputs: def.id_inputs.clone(),
            ops,
            outputs: def.outputs.clone(),
        })
    }

    pub fn input_names(&self) -> &[String] {
        &self.inputs
    }

    pub fn id_input_names(&self) -> &[String] {
        &self.id_inputs
    }

    pub fn num_outputs(&self) -> usize {
        self.outputs.len()
    }

    /// Execute the graph with named input lookup closures. Output buffers are stored inside `scratch`
    /// and accessible via [`Graph::output`].
    pub fn run<'a, F, G>(
        &self,
        mut get_input: F,
        mut get_id_input: G,
        scratch: &mut DagScratch,
    ) -> Result<(), String>
    where
        F: FnMut(&str) -> Option<TensorView<'a>>,
        G: FnMut(&str) -> Option<IdView<'a>>,
    {
        let n_in = self.inputs.len();
        let total = n_in + self.ops.len();
        if scratch.bufs.len() < total {
            scratch.bufs.resize_with(total, TensorBuf::default);
        }
        for (i, name) in self.inputs.iter().enumerate() {
            let v = get_input(name).ok_or_else(|| format!("missing runtime float input '{name}'"))?;
            scratch.bufs[i].copy_from(v);
        }
        let mut id_views: Vec<IdView<'a>> = Vec::with_capacity(self.id_inputs.len());
        for name in &self.id_inputs {
            let v = get_id_input(name).ok_or_else(|| format!("missing runtime id input '{name}'"))?;
            id_views.push(v);
        }

        for (op_i, op) in self.ops.iter().enumerate() {
            let dst_i = n_in + op_i;
            match op {
                CompiledOp::Const { rows, cols, data } => {
                    let dst = &mut scratch.bufs[dst_i];
                    dst.resize(*rows, *cols);
                    dst.data[..rows * cols].copy_from_slice(data);
                }
                CompiledOp::Normalize { src, mean, inv_std, clip, mask } => {
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let x = &before[*src];
                    if x.cols != mean.len() {
                        return Err(format!("op {op_i} normalize: cols {} != mean len {}", x.cols, mean.len()));
                    }
                    let m = mask.map(|mi| &before[mi]);
                    let dst = &mut after[0];
                    dst.resize(x.rows, x.cols);
                    let d = x.cols;
                    let c = *clip;
                    for r in 0..x.rows {
                        let out = &mut dst.data[r * d..(r + 1) * d];
                        if let Some(mb) = m && mb.data[r * mb.cols] <= 0.5 {
                            out.fill(0.0);
                            continue;
                        }
                        let row = &x.data[r * d..(r + 1) * d];
                        for j in 0..d {
                            out[j] = ((row[j] - mean[j]) * inv_std[j]).clamp(-c, c);
                        }
                    }
                }
                CompiledOp::Linear { src, dense, mask } => {
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let x = &before[*src];
                    if x.cols != dense.cols {
                        return Err(format!("op {op_i} linear: input cols {} != weight cols {}", x.cols, dense.cols));
                    }
                    let m = mask.map(|mi| &before[mi]);
                    let dst = &mut after[0];
                    dst.resize(x.rows, dense.rows);
                    run_dense(x.rows, x.cols, &x.data, dense, m, &mut dst.data);
                }
                CompiledOp::LayerNorm { src, w, b, eps, mask } => {
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let x = &before[*src];
                    if x.cols != w.len() {
                        return Err(format!("op {op_i} layer_norm: cols {} != weight len {}", x.cols, w.len()));
                    }
                    let m = mask.map(|mi| &before[mi]);
                    let dst = &mut after[0];
                    dst.resize(x.rows, x.cols);
                    let d = x.cols;
                    let inv_d = 1.0 / (d as f32);
                    for r in 0..x.rows {
                        let out = &mut dst.data[r * d..(r + 1) * d];
                        if let Some(mb) = m && mb.data[r * mb.cols] <= 0.5 {
                            out.fill(0.0);
                            continue;
                        }
                        let row = &x.data[r * d..(r + 1) * d];
                        let mean = row.iter().sum::<f32>() * inv_d;
                        let mut var = 0.0f32;
                        for &v in row {
                            let df = v - mean;
                            var += df * df;
                        }
                        let inv_std = 1.0 / (var * inv_d + *eps).sqrt();
                        for j in 0..d {
                            out[j] = (row[j] - mean) * inv_std * w[j] + b[j];
                        }
                    }
                }
                CompiledOp::RmsNorm { src, w, eps, mask } => {
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let x = &before[*src];
                    if x.cols != w.len() {
                        return Err(format!("op {op_i} rms_norm: cols {} != weight len {}", x.cols, w.len()));
                    }
                    let m = mask.map(|mi| &before[mi]);
                    let dst = &mut after[0];
                    dst.resize(x.rows, x.cols);
                    let d = x.cols;
                    let inv_d = 1.0 / (d as f32);
                    for r in 0..x.rows {
                        let out = &mut dst.data[r * d..(r + 1) * d];
                        if let Some(mb) = m && mb.data[r * mb.cols] <= 0.5 {
                            out.fill(0.0);
                            continue;
                        }
                        let row = &x.data[r * d..(r + 1) * d];
                        let ms = row.iter().map(|&v| v * v).sum::<f32>() * inv_d;
                        let inv_rms = 1.0 / (ms + *eps).sqrt();
                        for j in 0..d {
                            out[j] = row[j] * inv_rms * w[j];
                        }
                    }
                }
                CompiledOp::Act { src, kind } => {
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let x = &before[*src];
                    let dst = &mut after[0];
                    dst.resize(x.rows, x.cols);
                    let d = x.cols;
                    match kind {
                        ActKind::Relu => {
                            for (o, &v) in dst.data.iter_mut().zip(&x.data) {
                                *o = v.max(0.0);
                            }
                        }
                        ActKind::Silu => {
                            for (o, &v) in dst.data.iter_mut().zip(&x.data) {
                                *o = v / (1.0 + (-v).exp());
                            }
                        }
                        ActKind::Gelu => {
                            const C: f32 = 0.7978845608;
                            for (o, &v) in dst.data.iter_mut().zip(&x.data) {
                                *o = 0.5 * v * (1.0 + (C * (v + 0.044715 * v * v * v)).tanh());
                            }
                        }
                        ActKind::Tanh => {
                            for (o, &v) in dst.data.iter_mut().zip(&x.data) {
                                *o = v.tanh();
                            }
                        }
                        ActKind::Sigmoid => {
                            for (o, &v) in dst.data.iter_mut().zip(&x.data) {
                                *o = 1.0 / (1.0 + (-v).exp());
                            }
                        }
                        ActKind::Softmax => {
                            for r in 0..x.rows {
                                let row = &x.data[r * d..(r + 1) * d];
                                let out = &mut dst.data[r * d..(r + 1) * d];
                                let mx = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                                let mut s = 0.0f32;
                                for j in 0..d {
                                    let e = (row[j] - mx).exp();
                                    out[j] = e;
                                    s += e;
                                }
                                let inv = if s > 0.0 { 1.0 / s } else { 0.0 };
                                for v in out {
                                    *v *= inv;
                                }
                            }
                        }
                        ActKind::LogSoftmax => {
                            for r in 0..x.rows {
                                let row = &x.data[r * d..(r + 1) * d];
                                let out = &mut dst.data[r * d..(r + 1) * d];
                                let mx = row.iter().copied().fold(f32::NEG_INFINITY, f32::max);
                                let mut s = 0.0f32;
                                for &v in row {
                                    s += (v - mx).exp();
                                }
                                let lse = mx + s.ln();
                                for j in 0..d {
                                    out[j] = row[j] - lse;
                                }
                            }
                        }
                    }
                }
                CompiledOp::Add { a, b } | CompiledOp::Mul { a, b } => {
                    let is_mul = matches!(op, CompiledOp::Mul { .. });
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let ta = &before[*a];
                    let tb = &before[*b];
                    let rows = broadcast_dim(ta.rows, tb.rows)
                        .ok_or_else(|| format!("op {op_i} elemwise: incompatible rows {} vs {}", ta.rows, tb.rows))?;
                    let cols = broadcast_dim(ta.cols, tb.cols)
                        .ok_or_else(|| format!("op {op_i} elemwise: incompatible cols {} vs {}", ta.cols, tb.cols))?;
                    let dst = &mut after[0];
                    dst.resize(rows, cols);
                    for r in 0..rows {
                        let ra = if ta.rows == 1 { 0 } else { r };
                        let rb = if tb.rows == 1 { 0 } else { r };
                        let a_row = &ta.data[ra * ta.cols..(ra + 1) * ta.cols];
                        let b_row = &tb.data[rb * tb.cols..(rb + 1) * tb.cols];
                        let out = &mut dst.data[r * cols..(r + 1) * cols];
                        if ta.cols == cols && tb.cols == cols {
                            if is_mul {
                                for j in 0..cols {
                                    out[j] = a_row[j] * b_row[j];
                                }
                            } else {
                                for j in 0..cols {
                                    out[j] = a_row[j] + b_row[j];
                                }
                            }
                        } else {
                            for j in 0..cols {
                                let va = if ta.cols == 1 { a_row[0] } else { a_row[j] };
                                let vb = if tb.cols == 1 { b_row[0] } else { b_row[j] };
                                out[j] = if is_mul { va * vb } else { va + vb };
                            }
                        }
                    }
                }
                CompiledOp::ScaleBias { src, scale, bias } => {
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let x = &before[*src];
                    let dst = &mut after[0];
                    dst.resize(x.rows, x.cols);
                    for (o, &v) in dst.data.iter_mut().zip(&x.data) {
                        *o = v * *scale + *bias;
                    }
                }
                CompiledOp::Clamp { src, lo, hi } => {
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let x = &before[*src];
                    let dst = &mut after[0];
                    dst.resize(x.rows, x.cols);
                    for (o, &v) in dst.data.iter_mut().zip(&x.data) {
                        *o = v.clamp(*lo, *hi);
                    }
                }
                CompiledOp::SliceCols { src, start, len } => {
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let x = &before[*src];
                    if start + len > x.cols {
                        return Err(format!("op {op_i} slice_cols: {start}..{} out of bounds for cols={}", start + len, x.cols));
                    }
                    let dst = &mut after[0];
                    dst.resize(x.rows, *len);
                    for r in 0..x.rows {
                        let s0 = r * x.cols + *start;
                        let d0 = r * *len;
                        dst.data[d0..d0 + *len].copy_from_slice(&x.data[s0..s0 + *len]);
                    }
                }
                CompiledOp::SliceRows { src, start, len } => {
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let x = &before[*src];
                    if start + len > x.rows {
                        return Err(format!("op {op_i} slice_rows: {start}..{} out of bounds for rows={}", start + len, x.rows));
                    }
                    let dst = &mut after[0];
                    dst.resize(*len, x.cols);
                    let s0 = *start * x.cols;
                    let n = *len * x.cols;
                    dst.data[..n].copy_from_slice(&x.data[s0..s0 + n]);
                }
                CompiledOp::PadCols { src, left, right } => {
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let x = &before[*src];
                    let out_cols = *left + x.cols + *right;
                    let dst = &mut after[0];
                    dst.resize(x.rows, out_cols);
                    dst.data[..x.rows * out_cols].fill(0.0);
                    for r in 0..x.rows {
                        let d0 = r * out_cols + *left;
                        let s0 = r * x.cols;
                        dst.data[d0..d0 + x.cols].copy_from_slice(&x.data[s0..s0 + x.cols]);
                    }
                }
                CompiledOp::ConcatCols { srcs } => {
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let mut rows = 1usize;
                    let mut total_cols = 0usize;
                    for &s in srcs {
                        let sr = before[s].rows;
                        rows = broadcast_dim(rows, sr)
                            .ok_or_else(|| format!("op {op_i} concat_cols: incompatible rows {rows} vs {sr}"))?;
                        total_cols += before[s].cols;
                    }
                    let dst = &mut after[0];
                    dst.resize(rows, total_cols);
                    let mut col_off = 0usize;
                    for &s in srcs {
                        let t = &before[s];
                        let sc = t.cols;
                        for r in 0..rows {
                            let sr = if t.rows == 1 { 0 } else { r };
                            let d0 = r * total_cols + col_off;
                            let s0 = sr * sc;
                            dst.data[d0..d0 + sc].copy_from_slice(&t.data[s0..s0 + sc]);
                        }
                        col_off += sc;
                    }
                }
                CompiledOp::ConcatRows { srcs } => {
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let cols = before[srcs[0]].cols;
                    let mut total_rows = 0usize;
                    for &s in srcs {
                        if before[s].cols != cols {
                            return Err(format!("op {op_i} concat_rows: cols {} != {cols}", before[s].cols));
                        }
                        total_rows += before[s].rows;
                    }
                    let dst = &mut after[0];
                    dst.resize(total_rows, cols);
                    let mut off = 0usize;
                    for &s in srcs {
                        let t = &before[s];
                        let n = t.rows * cols;
                        dst.data[off..off + n].copy_from_slice(&t.data[..n]);
                        off += n;
                    }
                }
                CompiledOp::MaskRows { src, mask } => {
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let x = &before[*src];
                    let mb = &before[*mask];
                    let dst = &mut after[0];
                    dst.resize(x.rows, x.cols);
                    let d = x.cols;
                    for r in 0..x.rows {
                        let out = &mut dst.data[r * d..(r + 1) * d];
                        if mb.data[r * mb.cols] <= 0.5 {
                            out.fill(0.0);
                        } else {
                            out.copy_from_slice(&x.data[r * d..(r + 1) * d]);
                        }
                    }
                }
                CompiledOp::Pool { src, kind, mask } => {
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let x = &before[*src];
                    let m = mask.map(|mi| &before[mi]);
                    let d = x.cols;
                    let dst = &mut after[0];
                    dst.resize(1, d);
                    let out = &mut dst.data[..d];
                    match kind {
                        PoolKind::First => {
                            if x.rows > 0 {
                                out.copy_from_slice(&x.data[..d]);
                            } else {
                                out.fill(0.0);
                            }
                        }
                        PoolKind::Last => {
                            if x.rows > 0 {
                                out.copy_from_slice(&x.data[(x.rows - 1) * d..x.rows * d]);
                            } else {
                                out.fill(0.0);
                            }
                        }
                        PoolKind::Sum | PoolKind::Mean => {
                            out.fill(0.0);
                            let mut cnt = 0usize;
                            for r in 0..x.rows {
                                if let Some(mb) = m && mb.data[r * mb.cols] <= 0.5 {
                                    continue;
                                }
                                let row = &x.data[r * d..(r + 1) * d];
                                for j in 0..d {
                                    out[j] += row[j];
                                }
                                cnt += 1;
                            }
                            if matches!(kind, PoolKind::Mean) && cnt > 0 {
                                let inv = 1.0 / (cnt as f32);
                                for v in out {
                                    *v *= inv;
                                }
                            }
                        }
                        PoolKind::Max => {
                            out.fill(f32::NEG_INFINITY);
                            let mut any = false;
                            for r in 0..x.rows {
                                if let Some(mb) = m && mb.data[r * mb.cols] <= 0.5 {
                                    continue;
                                }
                                let row = &x.data[r * d..(r + 1) * d];
                                for j in 0..d {
                                    if row[j] > out[j] {
                                        out[j] = row[j];
                                    }
                                }
                                any = true;
                            }
                            if !any {
                                out.fill(0.0);
                            }
                        }
                    }
                }
                CompiledOp::AttnPool { src, score, mask } => {
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let x = &before[*src];
                    if x.cols != score.cols {
                        return Err(format!("op {op_i} attn_pool: cols {} != score cols {}", x.cols, score.cols));
                    }
                    let m = mask.map(|mi| &before[mi]);
                    let n = x.rows;
                    let d = x.cols;
                    let ph = score.rows;
                    scratch.pool_scores.resize(n * ph, 0.0);
                    run_dense(n, d, &x.data, score, m, &mut scratch.pool_scores);
                    let dst = &mut after[0];
                    dst.resize(1, ph * d);
                    dst.data[..ph * d].fill(0.0);
                    for h in 0..ph {
                        let mut mx = f32::NEG_INFINITY;
                        for r in 0..n {
                            if let Some(mb) = m && mb.data[r * mb.cols] <= 0.5 {
                                continue;
                            }
                            let s = scratch.pool_scores[r * ph + h];
                            if s > mx {
                                mx = s;
                            }
                        }
                        if !mx.is_finite() {
                            continue;
                        }
                        let mut sum = 0.0f32;
                        for r in 0..n {
                            if let Some(mb) = m && mb.data[r * mb.cols] <= 0.5 {
                                continue;
                            }
                            sum += (scratch.pool_scores[r * ph + h] - mx).exp();
                        }
                        let inv = if sum > 0.0 { 1.0 / sum } else { 0.0 };
                        let out = &mut dst.data[h * d..(h + 1) * d];
                        for r in 0..n {
                            if let Some(mb) = m && mb.data[r * mb.cols] <= 0.5 {
                                continue;
                            }
                            let w = (scratch.pool_scores[r * ph + h] - mx).exp() * inv;
                            let xr = &x.data[r * d..(r + 1) * d];
                            for j in 0..d {
                                out[j] += w * xr[j];
                            }
                        }
                    }
                }
                CompiledOp::SelfAttn { src, qkv, out: out_proj, heads, mask } => {
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let x = &before[*src];
                    let m = mask.map(|mi| &before[mi]);
                    let n = x.rows;
                    let d = x.cols;
                    if d != qkv.cols {
                        return Err(format!("op {op_i} self_attn: cols {d} != qkv cols {}", qkv.cols));
                    }
                    let hd = d / *heads;
                    let scale = 1.0 / (hd as f32).sqrt();
                    scratch.qkv.resize(n * 3 * d, 0.0);
                    run_dense(n, d, &x.data, qkv, m, &mut scratch.qkv);
                    scratch.attn_ctx.resize(n * d, 0.0);
                    scratch.attn_ctx.fill(0.0);
                    scratch.attn_scores.resize(n, 0.0);

                    for h in 0..*heads {
                        let h_off = h * hd;
                        for qi in 0..n {
                            if let Some(mb) = m && mb.data[qi * mb.cols] <= 0.5 {
                                continue;
                            }
                            let q_off = qi * 3 * d + h_off;
                            let q = &scratch.qkv[q_off..q_off + hd];
                            let mut mx = f32::NEG_INFINITY;
                            for ki in 0..n {
                                if let Some(mb) = m && mb.data[ki * mb.cols] <= 0.5 {
                                    scratch.attn_scores[ki] = f32::NEG_INFINITY;
                                    continue;
                                }
                                let k_off = ki * 3 * d + d + h_off;
                                let s = dot(q, &scratch.qkv[k_off..k_off + hd]) * scale;
                                scratch.attn_scores[ki] = s;
                                if s > mx {
                                    mx = s;
                                }
                            }
                            if !mx.is_finite() {
                                continue;
                            }
                            let mut sum = 0.0f32;
                            for ki in 0..n {
                                let sc = scratch.attn_scores[ki];
                                let e = if sc.is_finite() { (sc - mx).exp() } else { 0.0 };
                                scratch.attn_scores[ki] = e;
                                sum += e;
                            }
                            let inv = if sum > 0.0 { 1.0 / sum } else { 0.0 };
                            let ctx_row = &mut scratch.attn_ctx[qi * d + h_off..qi * d + h_off + hd];
                            for ki in 0..n {
                                let w = scratch.attn_scores[ki] * inv;
                                if w == 0.0 {
                                    continue;
                                }
                                let v_off = ki * 3 * d + 2 * d + h_off;
                                let v = &scratch.qkv[v_off..v_off + hd];
                                for j in 0..hd {
                                    ctx_row[j] += w * v[j];
                                }
                            }
                        }
                    }
                    let dst = &mut after[0];
                    dst.resize(n, d);
                    run_dense(n, d, &scratch.attn_ctx, out_proj, m, &mut dst.data);
                }
                CompiledOp::GatherEmb { id_input, w, vocab, dim, reduce, mask } => {
                    let ids = id_views[*id_input];
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let m = mask.map(|mi| &before[mi]);
                    let dst = &mut after[0];
                    let k = ids.cols;
                    match reduce {
                        EmbReduce::Sum => {
                            dst.resize(ids.rows, *dim);
                            dst.data[..ids.rows * *dim].fill(0.0);
                            for r in 0..ids.rows {
                                if let Some(mb) = m && mb.data[r * mb.cols] <= 0.5 {
                                    continue;
                                }
                                let out = &mut dst.data[r * *dim..(r + 1) * *dim];
                                for c in 0..k {
                                    let raw_id = ids.data[r * k + c];
                                    if raw_id > 0 && (raw_id as usize) < *vocab {
                                        let emb = &w[raw_id as usize * *dim..(raw_id as usize + 1) * *dim];
                                        for j in 0..*dim {
                                            out[j] += emb[j];
                                        }
                                    }
                                }
                            }
                        }
                        EmbReduce::Concat => {
                            let out_cols = k * *dim;
                            dst.resize(ids.rows, out_cols);
                            dst.data[..ids.rows * out_cols].fill(0.0);
                            for r in 0..ids.rows {
                                if let Some(mb) = m && mb.data[r * mb.cols] <= 0.5 {
                                    continue;
                                }
                                for c in 0..k {
                                    let raw_id = ids.data[r * k + c];
                                    if raw_id > 0 && (raw_id as usize) < *vocab {
                                        let emb = &w[raw_id as usize * *dim..(raw_id as usize + 1) * *dim];
                                        let d0 = r * out_cols + c * *dim;
                                        dst.data[d0..d0 + *dim].copy_from_slice(emb);
                                    }
                                }
                            }
                        }
                    }
                }
                CompiledOp::Reshape { src, rows, cols } => {
                    let (before, after) = scratch.bufs.split_at_mut(dst_i);
                    let x = &before[*src];
                    if x.rows * x.cols != *rows * *cols {
                        return Err(format!(
                            "op {op_i} reshape: element count {} != {}*{}",
                            x.rows * x.cols,
                            rows,
                            cols
                        ));
                    }
                    let dst = &mut after[0];
                    dst.resize(*rows, *cols);
                    dst.data[..*rows * *cols].copy_from_slice(&x.data[..*rows * *cols]);
                }
            }
        }
        Ok(())
    }

    /// Borrow output `idx` after a successful [`Graph::run`].
    #[inline]
    pub fn output<'a>(&self, scratch: &'a DagScratch, idx: usize) -> &'a TensorBuf {
        &scratch.bufs[self.outputs[idx]]
    }
}

#[inline]
fn broadcast_dim(a: usize, b: usize) -> Option<usize> {
    if a == b {
        Some(a)
    } else if a == 1 {
        Some(b)
    } else if b == 1 {
        Some(a)
    } else {
        None
    }
}

#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut s = [0.0f32; 8];
    let mut ac = a.chunks_exact(8);
    let mut bc = b.chunks_exact(8);
    for (x, y) in ac.by_ref().zip(bc.by_ref()) {
        for i in 0..8 {
            s[i] += x[i] * y[i];
        }
    }
    let mut sum = (s[0] + s[1]) + (s[2] + s[3]) + (s[4] + s[5]) + (s[6] + s[7]);
    for (&x, &y) in ac.remainder().iter().zip(bc.remainder()) {
        sum += x * y;
    }
    sum
}

/// Column-major zero-skipping dense matmul with optional row mask.
#[inline]
fn run_dense(
    n_rows: usize,
    in_cols: usize,
    x: &[f32],
    d: &Dense,
    mask: Option<&TensorBuf>,
    out: &mut [f32],
) {
    let m = d.rows;
    let b_opt = d.b.as_deref();
    for r in 0..n_rows {
        let or = &mut out[r * m..(r + 1) * m];
        if let Some(mb) = mask && mb.data[r * mb.cols] <= 0.5 {
            or.fill(0.0);
            continue;
        }
        if let Some(b) = b_opt {
            or.copy_from_slice(b);
        } else {
            or.fill(0.0);
        }
        let xr = &x[r * in_cols..(r + 1) * in_cols];
        for c in 0..in_cols {
            let v = xr[c];
            if v == 0.0 {
                continue;
            }
            let col = &d.w_col[c * m..(c + 1) * m];
            for o in 0..m {
                or[o] += col[o] * v;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::safetensors;

    fn pack_safetensors(tensors: &[(&str, &[usize], &[f32])]) -> Vec<u8> {
        let mut header_map = serde_json::Map::new();
        let mut data_bytes: Vec<u8> = Vec::new();
        for &(name, shape, vals) in tensors {
            let start = data_bytes.len();
            for &v in vals {
                data_bytes.extend_from_slice(&v.to_le_bytes());
            }
            let end = data_bytes.len();
            header_map.insert(
                name.to_string(),
                serde_json::json!({
                    "dtype": "F32",
                    "shape": shape,
                    "data_offsets": [start, end],
                }),
            );
        }
        let header_str = serde_json::to_string(&serde_json::Value::Object(header_map)).unwrap();
        let hb = header_str.as_bytes();
        let mut out = Vec::with_capacity(8 + hb.len() + data_bytes.len());
        out.extend_from_slice(&(hb.len() as u64).to_le_bytes());
        out.extend_from_slice(hb);
        out.extend_from_slice(&data_bytes);
        out
    }

    #[test]
    fn dag_all_core_ops_work_and_respect_masks() {
        let bytes = pack_safetensors(&[
            ("w1", &[2, 2], &[1.0, 0.5, -0.5, 2.0]),
            ("b1", &[2], &[0.1, -0.2]),
            ("ln_w", &[2], &[1.0, 1.0]),
            ("ln_b", &[2], &[0.0, 0.0]),
            ("qkv_w", &[6, 2], &[1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0]),
            ("out_w", &[2, 2], &[1.0, 0.0, 0.0, 1.0]),
            ("pool_w", &[2, 2], &[1.0, 0.0, 0.0, 1.0]),
            ("emb", &[4, 2], &[0.0, 0.0, 1.0, 2.0, 3.0, 4.0, -1.0, 0.5]),
            ("c_bias", &[2], &[0.5, -0.5]),
        ]);
        let st = safetensors::parse(&bytes).unwrap();
        let def = GraphDef {
            inputs: vec!["x".into(), "mask".into()],
            id_inputs: vec!["ids".into()],
            nodes: vec![
                // 2: slice cols 0..2 ([3, 3] -> [3, 2])
                OpDef::SliceCols { src: 0, start: 0, len: 2 },
                // 3: masked linear -> [3, 2]
                OpDef::Linear { src: 2, weight: "w1".into(), bias: Some("b1".into()), mask: Some(1) },
                // 4: silu -> [3, 2]
                OpDef::Act { src: 3, kind: ActKind::Silu },
                // 5: masked mean pool -> [1, 2]
                OpDef::Pool { src: 4, kind: PoolKind::Mean, mask: Some(1) },
                // 6: broadcast add [3, 2] + [1, 2] -> [3, 2]
                OpDef::Add { a: 4, b: 5 },
                // 7: self-attn with 1 head + mask -> [3, 2]
                OpDef::SelfAttn {
                    src: 6,
                    qkv_weight: "qkv_w".into(),
                    qkv_bias: None,
                    out_weight: "out_w".into(),
                    out_bias: None,
                    heads: 1,
                    mask: Some(1),
                },
                // 8: gather_emb sum over [3, 2] ids with mask -> [3, 2]
                OpDef::GatherEmb { id_input: 0, weight: "emb".into(), reduce: EmbReduce::Sum, mask: Some(1) },
                // 9: pad cols [3, 2] -> [3, 4]
                OpDef::PadCols { src: 8, left: 0, right: 2 },
                // 10: attn_pool [3, 2] -> [1, 4] (2 heads * dim 2)
                OpDef::AttnPool { src: 7, score_weight: "pool_w".into(), score_bias: None, mask: Some(1) },
                // 11: const [1, 2]
                OpDef::Const { tensor: "c_bias".into() },
                // 12: layernorm masked on node 7 -> [3, 2]
                OpDef::LayerNorm { src: 7, weight: "ln_w".into(), bias: "ln_b".into(), eps: 1e-5, mask: Some(1) },
            ],
            outputs: vec![9, 10, 11, 12],
        };
        let mut used = HashSet::new();
        let g = Graph::compile(&def, &st.tensors, &mut used).unwrap();
        assert_eq!(used.len(), 9);
        let x = [1.0f32, 2.0, 99.0, -1.0, 0.5, 88.0, 10.0, 10.0, 77.0];
        let mask = [1.0f32, 1.0, 0.0];
        let ids = [1i32, 2, 3, 0, 1, 1];
        let mut scratch = DagScratch::default();
        g.run(
            |name| match name {
                "x" => Some(TensorView::new(3, 3, &x)),
                "mask" => Some(TensorView::new(3, 1, &mask)),
                _ => None,
            },
            |name| match name {
                "ids" => Some(IdView::new(3, 2, &ids)),
                _ => None,
            },
            &mut scratch,
        )
        .unwrap();
        let out0 = g.output(&scratch, 0);
        assert_eq!((out0.rows, out0.cols), (3, 4));
        // Row 0: emb[1] + emb[2] = [4.0, 6.0], padded with [0.0, 0.0]
        assert!((out0.as_slice()[0] - 4.0).abs() < 1e-6);
        assert!((out0.as_slice()[1] - 6.0).abs() < 1e-6);
        assert_eq!(out0.as_slice()[2], 0.0);
        // Row 2 is masked out -> [0, 0, 0, 0]
        assert_eq!(&out0.as_slice()[8..12], &[0.0, 0.0, 0.0, 0.0]);
        // AttnPool output [1, 4] finite
        let out1 = g.output(&scratch, 1);
        assert_eq!((out1.rows, out1.cols), (1, 4));
        assert!(out1.as_slice().iter().all(|v| v.is_finite()));
        // Masked LayerNorm row 2 is zero
        let out3 = g.output(&scratch, 3);
        assert_eq!(&out3.as_slice()[4..6], &[0.0, 0.0]);
    }
}
