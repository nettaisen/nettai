"""Pure-DAG builder, PyTorch exporter, and `0.37 -> 0.38 (format_version=2)` converter for `nettai-ai`.

Every model in `nettai-ai 0.38+` is defined purely by JSON graphs in safetensors
metadata (`"graphs"`) plus its named weight tensors — zero hardcoded neural code
lives in Rust.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Tuple

import numpy as np
from safetensors import safe_open
from safetensors.numpy import save_file


def _to_f32(arr) -> np.ndarray:
    if hasattr(arr, "detach"):
        arr = arr.detach().cpu().numpy()
    return np.ascontiguousarray(arr, dtype=np.float32)


class DagBuilder:
    """SSA graph builder matching `crates/nettai-ai/src/dag.rs` 1-to-1."""

    def __init__(
        self,
        inputs: Sequence[str],
        id_inputs: Sequence[str] = (),
        tensors: Optional[Dict[str, np.ndarray]] = None,
    ):
        self.inputs: List[str] = list(inputs)
        self.id_inputs: List[str] = list(id_inputs)
        self.nodes: List[dict] = []
        self.tensors: Dict[str, np.ndarray] = tensors if tensors is not None else {}
        self._in_map = {n: i for i, n in enumerate(self.inputs)}
        self._id_map = {n: i for i, n in enumerate(self.id_inputs)}

    def inp(self, name: str) -> int:
        return self._in_map[name]

    def id_inp(self, name: str) -> int:
        return self._id_map[name]

    def put_tensor(self, name: str, arr) -> str:
        t = _to_f32(arr)
        if name in self.tensors:
            if self.tensors[name].shape != t.shape or not np.array_equal(self.tensors[name], t):
                raise ValueError(f"tensor name collision with differing values: {name}")
        else:
            self.tensors[name] = t
        return name

    def _push(self, node: dict) -> int:
        idx = len(self.inputs) + len(self.nodes)
        self.nodes.append(node)
        return idx

    def const(self, tensor_name: str, arr=None) -> int:
        if arr is not None:
            self.put_tensor(tensor_name, arr)
        return self._push({"op": "const", "tensor": tensor_name})

    def normalize(
        self,
        src: int,
        mean_name: str,
        inv_std_name: str,
        clip: float = 5.0,
        mask: Optional[int] = None,
        mean=None,
        inv_std=None,
    ) -> int:
        if mean is not None:
            self.put_tensor(mean_name, mean)
        if inv_std is not None:
            self.put_tensor(inv_std_name, inv_std)
        n = {"op": "normalize", "src": src, "mean": mean_name, "inv_std": inv_std_name, "clip": float(clip)}
        if mask is not None:
            n["mask"] = mask
        return self._push(n)

    def linear(
        self,
        src: int,
        weight_name: str,
        bias_name: Optional[str] = None,
        mask: Optional[int] = None,
        weight=None,
        bias=None,
    ) -> int:
        if weight is not None:
            self.put_tensor(weight_name, weight)
        if bias_name is not None and bias is not None:
            self.put_tensor(bias_name, bias)
        n = {"op": "linear", "src": src, "weight": weight_name}
        if bias_name is not None:
            n["bias"] = bias_name
        if mask is not None:
            n["mask"] = mask
        return self._push(n)

    def torch_linear(self, src: int, prefix: str, mod, mask: Optional[int] = None) -> int:
        bname = f"{prefix}.bias" if getattr(mod, "bias", None) is not None else None
        return self.linear(
            src,
            f"{prefix}.weight",
            bname,
            mask=mask,
            weight=mod.weight,
            bias=mod.bias if bname is not None else None,
        )

    def layer_norm(
        self,
        src: int,
        weight_name: str,
        bias_name: str,
        eps: float = 1e-5,
        mask: Optional[int] = None,
        weight=None,
        bias=None,
    ) -> int:
        if weight is not None:
            self.put_tensor(weight_name, weight)
        if bias is not None:
            self.put_tensor(bias_name, bias)
        n = {"op": "layer_norm", "src": src, "weight": weight_name, "bias": bias_name, "eps": float(eps)}
        if mask is not None:
            n["mask"] = mask
        return self._push(n)

    def torch_layer_norm(self, src: int, prefix: str, mod, mask: Optional[int] = None) -> int:
        return self.layer_norm(
            src, f"{prefix}.weight", f"{prefix}.bias", eps=float(mod.eps), mask=mask, weight=mod.weight, bias=mod.bias
        )

    def rms_norm(
        self,
        src: int,
        weight_name: str,
        eps: float = 1e-5,
        mask: Optional[int] = None,
        weight=None,
    ) -> int:
        if weight is not None:
            self.put_tensor(weight_name, weight)
        n = {"op": "rms_norm", "src": src, "weight": weight_name, "eps": float(eps)}
        if mask is not None:
            n["mask"] = mask
        return self._push(n)

    def act(self, src: int, kind: str) -> int:
        return self._push({"op": "act", "src": src, "kind": kind})

    def add(self, a: int, b: int) -> int:
        return self._push({"op": "add", "a": a, "b": b})

    def mul(self, a: int, b: int) -> int:
        return self._push({"op": "mul", "a": a, "b": b})

    def scale_bias(self, src: int, scale: float, bias: float = 0.0) -> int:
        return self._push({"op": "scale_bias", "src": src, "scale": float(scale), "bias": float(bias)})

    def clamp(self, src: int, lo: float, hi: float) -> int:
        return self._push({"op": "clamp", "src": src, "lo": float(lo), "hi": float(hi)})

    def slice_cols(self, src: int, start: int, length: int) -> int:
        return self._push({"op": "slice_cols", "src": src, "start": int(start), "len": int(length)})

    def slice_rows(self, src: int, start: int, length: int) -> int:
        return self._push({"op": "slice_rows", "src": src, "start": int(start), "len": int(length)})

    def pad_cols(self, src: int, left: int = 0, right: int = 0) -> int:
        return self._push({"op": "pad_cols", "src": src, "left": int(left), "right": int(right)})

    def concat_cols(self, srcs: Sequence[int]) -> int:
        return self._push({"op": "concat_cols", "srcs": list(srcs)})

    def concat_rows(self, srcs: Sequence[int]) -> int:
        return self._push({"op": "concat_rows", "srcs": list(srcs)})

    def mask_rows(self, src: int, mask: int) -> int:
        return self._push({"op": "mask_rows", "src": src, "mask": mask})

    def pool(self, src: int, kind: str, mask: Optional[int] = None) -> int:
        n = {"op": "pool", "src": src, "kind": kind}
        if mask is not None:
            n["mask"] = mask
        return self._push(n)

    def attn_pool(
        self,
        src: int,
        score_weight_name: str,
        score_bias_name: Optional[str] = None,
        mask: Optional[int] = None,
        score_weight=None,
        score_bias=None,
    ) -> int:
        if score_weight is not None:
            self.put_tensor(score_weight_name, score_weight)
        if score_bias_name is not None and score_bias is not None:
            self.put_tensor(score_bias_name, score_bias)
        n = {"op": "attn_pool", "src": src, "score_weight": score_weight_name}
        if score_bias_name is not None:
            n["score_bias"] = score_bias_name
        if mask is not None:
            n["mask"] = mask
        return self._push(n)

    def self_attn(
        self,
        src: int,
        qkv_weight_name: str,
        out_weight_name: str,
        heads: int,
        qkv_bias_name: Optional[str] = None,
        out_bias_name: Optional[str] = None,
        mask: Optional[int] = None,
        qkv_weight=None,
        qkv_bias=None,
        out_weight=None,
        out_bias=None,
    ) -> int:
        if qkv_weight is not None:
            self.put_tensor(qkv_weight_name, qkv_weight)
        if qkv_bias_name is not None and qkv_bias is not None:
            self.put_tensor(qkv_bias_name, qkv_bias)
        if out_weight is not None:
            self.put_tensor(out_weight_name, out_weight)
        if out_bias_name is not None and out_bias is not None:
            self.put_tensor(out_bias_name, out_bias)
        n = {
            "op": "self_attn",
            "src": src,
            "qkv_weight": qkv_weight_name,
            "out_weight": out_weight_name,
            "heads": int(heads),
        }
        if qkv_bias_name is not None:
            n["qkv_bias"] = qkv_bias_name
        if out_bias_name is not None:
            n["out_bias"] = out_bias_name
        if mask is not None:
            n["mask"] = mask
        return self._push(n)

    def gather_emb(
        self,
        id_input_name: str,
        weight_name: str,
        reduce: str = "sum",
        mask: Optional[int] = None,
        weight=None,
    ) -> int:
        if weight is not None:
            self.put_tensor(weight_name, weight)
        n = {
            "op": "gather_emb",
            "id_input": self.id_inp(id_input_name),
            "weight": weight_name,
            "reduce": reduce,
        }
        if mask is not None:
            n["mask"] = mask
        return self._push(n)

    def reshape(self, src: int, rows: int, cols: int) -> int:
        return self._push({"op": "reshape", "src": src, "rows": int(rows), "cols": int(cols)})

    def build(self, outputs: Sequence[int]) -> dict:
        return {
            "inputs": list(self.inputs),
            "id_inputs": list(self.id_inputs),
            "nodes": self.nodes,
            "outputs": [int(o) for o in outputs],
        }


def _build_v37_transformer_trunk(
    src_t: Dict[str, np.ndarray],
    out_t: Dict[str, np.ndarray],
    arch: dict,
    include_slots_out: bool,
) -> Tuple[DagBuilder, int, Optional[int]]:
    """Build exact 6-layer Transformer trunk matching `0.37` `Network::forward`."""
    m = arch["model"]
    d = int(m["d"])
    heads = int(m["heads"])
    layers = int(m["layers"])
    clip = float(m["norm_clip"])
    eps = float(arch["layer_norm_eps"])
    pool_only = set(m["pool_only"])
    split_cfg = arch["spec"].get("split", {})

    # Raw observation set names in canonical order
    raw_sets = ["general", "panels", "objects", "chips", "slots", "rules", "forms", "opp_used", "own_folder"]
    float_inputs: List[str] = []
    id_inputs: List[str] = []
    for s in raw_sets:
        float_inputs.append(s)
        float_inputs.append(f"{s}_mask")
        id_inputs.append(f"{s}_ids")

    g = DagBuilder(float_inputs, id_inputs, tensors=out_t)
    g.put_tensor("names.weight", src_t["names.weight"])

    # Pre-embed shared chips_ids once if chips is split into hand + used
    chips_emb_all = g.gather_emb("chips_ids", "names.weight", reduce="sum", mask=g.inp("chips_mask"))

    def encode_set(enc_name: str, x_node: int, m_node: int, emb_node: int) -> int:
        p = f"enc.{enc_name}"
        x_n = g.normalize(
            x_node, f"{p}.norm_mean", f"{p}.norm_inv_std", clip=clip, mask=m_node,
            mean=src_t[f"{p}.norm_mean"], inv_std=src_t[f"{p}.norm_inv_std"],
        )
        h = g.linear(x_n, f"{p}.fc1.weight", f"{p}.fc1.bias", mask=m_node,
                     weight=src_t[f"{p}.fc1.weight"], bias=src_t[f"{p}.fc1.bias"])
        h = g.act(h, "relu")
        h = g.linear(h, f"{p}.fc2.weight", f"{p}.fc2.bias", mask=m_node,
                     weight=src_t[f"{p}.fc2.weight"], bias=src_t[f"{p}.fc2.bias"])
        te = g.const(f"{p}.type_emb", src_t[f"{p}.type_emb"])
        h = g.add(h, te)
        h = g.add(h, emb_node)
        return g.mask_rows(h, m_node)

    # Reverse map from split set names (e.g. "hand" -> ("chips", 0, 6), "used" -> ("chips", 6, 1))
    rev_split: Dict[str, Tuple[str, int, int]] = {}
    for raw_name, parts in split_cfg.items():
        for pname, start, plen in parts:
            rev_split[pname] = (raw_name, int(start), int(plen))

    # Expand sets matching `0.37` `arch["spec"]["sets"]` + `split`
    seq_toks: List[int] = []
    seq_masks: List[int] = []
    po_toks: List[int] = []
    po_masks: List[int] = []
    singles_offsets: List[int] = []
    slots_offset: Optional[int] = None
    cur_seq_row = 0

    for s_info in arch["spec"]["sets"]:
        pname = s_info["name"]
        plen = int(s_info["count"])
        if pname in rev_split:
            raw_name, start, rlen = rev_split[pname]
            assert rlen == plen
            x_n = g.slice_rows(g.inp(raw_name), start, plen)
            m_n = g.slice_rows(g.inp(f"{raw_name}_mask"), start, plen)
            e_n = g.slice_rows(chips_emb_all, start, plen) if raw_name == "chips" else g.slice_rows(
                g.gather_emb(f"{raw_name}_ids", "names.weight", reduce="sum", mask=g.inp(f"{raw_name}_mask")), start, plen
            )
        else:
            x_n = g.inp(pname)
            m_n = g.inp(f"{pname}_mask")
            e_n = g.gather_emb(f"{pname}_ids", "names.weight", reduce="sum", mask=m_n)
        tok = encode_set(pname, x_n, m_n, e_n)
        if pname in pool_only:
            po_toks.append(tok)
            po_masks.append(m_n)
        else:
            if plen == 1:
                singles_offsets.append(cur_seq_row)
            if pname == m["pointer_set"]:
                slots_offset = cur_seq_row
            seq_toks.append(tok)
            seq_masks.append(m_n)
            cur_seq_row += plen

    x = g.concat_rows(seq_toks)
    seq_mask = g.concat_rows(seq_masks)

    for layer in range(layers):
        p = f"blocks.{layer}"
        h = g.layer_norm(
            x, f"{p}.ln1.weight", f"{p}.ln1.bias", eps=eps, mask=seq_mask,
            weight=src_t[f"{p}.ln1.weight"], bias=src_t[f"{p}.ln1.bias"],
        )
        qkv_w = np.concatenate([src_t[f"{p}.q.weight"], src_t[f"{p}.k.weight"], src_t[f"{p}.v.weight"]], axis=0)
        qkv_b = np.concatenate([src_t[f"{p}.q.bias"], src_t[f"{p}.k.bias"], src_t[f"{p}.v.bias"]], axis=0)
        a = g.self_attn(
            h, f"{p}.qkv.weight", f"{p}.o.weight", heads=heads,
            qkv_bias_name=f"{p}.qkv.bias", out_bias_name=f"{p}.o.bias", mask=seq_mask,
            qkv_weight=qkv_w, qkv_bias=qkv_b,
            out_weight=src_t[f"{p}.o.weight"], out_bias=src_t[f"{p}.o.bias"],
        )
        x = g.mask_rows(g.add(x, a), seq_mask)
        h2 = g.layer_norm(
            x, f"{p}.ln2.weight", f"{p}.ln2.bias", eps=eps, mask=seq_mask,
            weight=src_t[f"{p}.ln2.weight"], bias=src_t[f"{p}.ln2.bias"],
        )
        f = g.linear(h2, f"{p}.ff1.weight", f"{p}.ff1.bias", mask=seq_mask,
                     weight=src_t[f"{p}.ff1.weight"], bias=src_t[f"{p}.ff1.bias"])
        f = g.act(f, "relu")
        f = g.linear(f, f"{p}.ff2.weight", f"{p}.ff2.bias", mask=seq_mask,
                     weight=src_t[f"{p}.ff2.weight"], bias=src_t[f"{p}.ff2.bias"])
        x = g.mask_rows(g.add(x, f), seq_mask)

    if po_toks:
        all_tok = g.concat_rows([x] + po_toks)
        all_mask = g.concat_rows([seq_mask] + po_masks)
    else:
        all_tok = x
        all_mask = seq_mask

    ln_f_out = g.layer_norm(
        all_tok, "ln_f.weight", "ln_f.bias", eps=eps, mask=all_mask,
        weight=src_t["ln_f.weight"], bias=src_t["ln_f.bias"],
    )
    pooled = g.attn_pool(
        ln_f_out, "pool_score.weight", "pool_score.bias", mask=all_mask,
        score_weight=src_t["pool_score.weight"], score_bias=src_t["pool_score.bias"],
    )
    pool_parts = [pooled]
    for off in singles_offsets:
        pool_parts.append(g.slice_rows(ln_f_out, off, 1))
    pool_in = g.concat_cols(pool_parts)
    z = g.linear(pool_in, "pool_out.weight", "pool_out.bias",
                 weight=src_t["pool_out.weight"], bias=src_t["pool_out.bias"])
    z = g.act(z, "relu")

    slot_tok = None
    if include_slots_out:
        assert slots_offset is not None
        slot_tok = g.slice_rows(ln_f_out, slots_offset, 12)
    return g, z, slot_tok


def _build_v37_state_eval(src_t: Dict[str, np.ndarray], out_t: Dict[str, np.ndarray]) -> dict:
    """Build exact `StateEval v4` (+ FiLM + decoupled `eval_lt`) DAG outputting `[vals(1,5), feat(1,901)]`."""
    g = DagBuilder(
        inputs=[
            "general", "general_mask",
            "panels", "panels_mask",
            "objects", "objects_mask",
            "chips", "chips_mask",
            "forms", "forms_mask",
            "opp_used", "opp_used_mask",
            "own_folder", "own_folder_mask",
        ],
        id_inputs=[
            "panels_ids", "objects_ids", "chips_ids", "forms_ids", "opp_used_ids", "own_folder_ids",
        ],
        tensors=out_t,
    )
    g.put_tensor("eval_names.weight", src_t["eval_names.weight"])

    def proj12_relu(x_in: int, id_name: str, m_in: int, prefix: str) -> int:
        w = src_t[f"{prefix}.weight"]
        b = src_t[f"{prefix}.bias"]
        out_dim = w.shape[0]
        xc = g.clamp(x_in, -5.0, 5.0)
        lin = g.linear(xc, f"{prefix}.weight", f"{prefix}.bias", mask=m_in, weight=w, bias=b)
        emb = g.gather_emb(id_name, "eval_names.weight", reduce="sum", mask=m_in)
        if out_dim > 12:
            emb = g.pad_cols(emb, 0, out_dim - 12)
        h = g.add(lin, emb)
        h = g.act(h, "relu")
        return g.mask_rows(h, m_in)

    # 1. general (117)
    f_gen = g.mask_rows(g.clamp(g.inp("general"), -5.0, 5.0), g.inp("general_mask"))

    # 2. panels (18*16 + mean 16 + max 16 = 320)
    p_h = proj12_relu(g.inp("panels"), "panels_ids", g.inp("panels_mask"), "eval_panel")
    p_grid = g.reshape(p_h, 1, 18 * 16)
    p_mean = g.pool(p_h, "mean", mask=g.inp("panels_mask"))
    p_max = g.pool(p_h, "max", mask=g.inp("panels_mask"))
    p_mm = g.concat_cols([p_mean, p_max])

    # 3. objects (mean 48 + max 48 = 96)
    o_h = proj12_relu(g.inp("objects"), "objects_ids", g.inp("objects_mask"), "eval_obj")
    o_mean = g.pool(o_h, "mean", mask=g.inp("objects_mask"))
    o_max = g.pool(o_h, "max", mask=g.inp("objects_mask"))
    f_obj = g.concat_cols([o_mean, o_max])

    # 4. hand chips[0..6] + used chips[6]
    c_h = proj12_relu(g.inp("chips"), "chips_ids", g.inp("chips_mask"), "eval_hand")
    hand_raw = g.slice_rows(c_h, 0, 6)
    hand_mask = g.slice_rows(g.inp("chips_mask"), 0, 6)
    used_raw = g.slice_rows(c_h, 6, 1)
    used_mask = g.slice_rows(g.inp("chips_mask"), 6, 1)
    h_sum_raw = g.scale_bias(g.pool(hand_raw, "sum", mask=hand_mask), 0.2, 0.0)

    # 5. forms: own(24), opp(24), avail(24)
    f_h = proj12_relu(g.inp("forms"), "forms_ids", g.inp("forms_mask"), "eval_form")
    forms_x = g.inp("forms")
    forms_m = g.inp("forms_mask")
    own_m = g.mul(g.slice_cols(forms_x, 0, 1), forms_m)
    opp_m = g.mul(g.slice_cols(forms_x, 1, 1), forms_m)
    avail_flag = g.mul(g.slice_cols(forms_x, 2, 1), g.scale_bias(g.slice_cols(forms_x, 4, 1), -1.0, 1.0))
    avail_m = g.mul(avail_flag, forms_m)
    own_f_raw = g.pool(f_h, "max", mask=own_m)
    opp_f_raw = g.pool(f_h, "max", mask=opp_m)
    avail_f_raw = g.scale_bias(g.pool(f_h, "sum", mask=avail_m), 0.2, 0.0)
    has_own = g.pool(own_m, "max")
    has_opp = g.pool(opp_m, "max")
    has_avail = g.pool(avail_m, "max")

    # 6. opp_used: sum/8.0 (24)
    u_h = proj12_relu(g.inp("opp_used"), "opp_used_ids", g.inp("opp_used_mask"), "eval_opp")
    f_opp = g.scale_bias(g.pool(u_h, "sum", mask=g.inp("opp_used_mask")), 0.125, 0.0)

    # 7. own_folder: raw [16, 24]
    d_h = proj12_relu(g.inp("own_folder"), "own_folder_ids", g.inp("own_folder_mask"), "eval_folder")
    d_mask = g.inp("own_folder_mask")

    # Optional FiLM modulation (v3/v4)
    has_film = "eval_film_ctx.weight" in src_t
    if has_film:
        ctx_in = g.concat_cols([f_gen, p_mm, f_obj, own_f_raw, opp_f_raw, h_sum_raw])
        ch = g.act(
            g.linear(ctx_in, "eval_film_ctx.weight", "eval_film_ctx.bias",
                     weight=src_t["eval_film_ctx.weight"], bias=src_t["eval_film_ctx.bias"]),
            "relu",
        )
        # Hand FiLM
        fh_mod = g.linear(ch, "eval_film_hand.weight", "eval_film_hand.bias",
                          weight=src_t["eval_film_hand.weight"], bias=src_t["eval_film_hand.bias"])
        hg = g.scale_bias(g.act(g.slice_cols(fh_mod, 0, 32), "tanh"), 1.0, 1.0)
        hb = g.slice_cols(fh_mod, 32, 32)
        hand_mod = g.mask_rows(g.act(g.add(g.mul(hand_raw, hg), hb), "relu"), hand_mask)
        used_mod = g.mask_rows(g.act(g.add(g.mul(used_raw, hg), hb), "relu"), used_mask)
        h5_flat = g.reshape(g.slice_rows(hand_mod, 0, 5), 1, 160)
        h_sum = g.scale_bias(g.pool(hand_mod, "sum", mask=hand_mask), 0.2, 0.0)
        f_hand = g.concat_cols([h5_flat, h_sum, used_mod])

        # Form FiLM
        ff_mod = g.linear(ch, "eval_film_form.weight", "eval_film_form.bias",
                          weight=src_t["eval_film_form.weight"], bias=src_t["eval_film_form.bias"])
        fg = g.scale_bias(g.act(g.slice_cols(ff_mod, 0, 24), "tanh"), 1.0, 1.0)
        fb = g.slice_cols(ff_mod, 24, 24)
        own_f = g.mask_rows(g.act(g.add(g.mul(own_f_raw, fg), fb), "relu"), has_own)
        opp_f = g.mask_rows(g.act(g.add(g.mul(opp_f_raw, fg), fb), "relu"), has_opp)
        avail_f = g.mask_rows(g.act(g.add(g.mul(avail_f_raw, fg), fb), "relu"), has_avail)

        # Folder FiLM
        if "eval_film_folder.weight" in src_t:
            fd_mod = g.linear(ch, "eval_film_folder.weight", "eval_film_folder.bias",
                              weight=src_t["eval_film_folder.weight"], bias=src_t["eval_film_folder.bias"])
            dg = g.scale_bias(g.act(g.slice_cols(fd_mod, 0, 24), "tanh"), 1.0, 1.0)
            db = g.slice_cols(fd_mod, 24, 24)
            d_mod = g.mask_rows(g.act(g.add(g.mul(d_h, dg), db), "relu"), d_mask)
        else:
            d_mod = d_h
    else:
        h5_flat = g.reshape(g.slice_rows(hand_raw, 0, 5), 1, 160)
        f_hand = g.concat_cols([h5_flat, h_sum_raw, used_raw])
        own_f, opp_f, avail_f = own_f_raw, opp_f_raw, avail_f_raw
        d_mod = d_h

    f_folder_mean = g.scale_bias(g.pool(d_mod, "sum", mask=d_mask), 0.0625, 0.0)
    f_folder_max = g.pool(d_mod, "max", mask=d_mask)

    fc1_in_dim = src_t["eval_fc1.weight"].shape[1]
    parts = [f_gen, p_grid, p_mm, f_obj, f_hand, own_f, opp_f, f_opp, f_folder_mean]
    if fc1_in_dim >= 877:
        parts.append(avail_f)
    if fc1_in_dim >= 901:
        parts.append(f_folder_max)
    feat = g.concat_cols(parts)

    # Residual MLP: fc1 -> relu -> fc2 -> relu -> fc3(+res) -> relu -> eval_out (3)
    h1 = g.act(g.linear(feat, "eval_fc1.weight", "eval_fc1.bias",
                        weight=src_t["eval_fc1.weight"], bias=src_t["eval_fc1.bias"]), "relu")
    h2 = g.act(g.linear(h1, "eval_fc2.weight", "eval_fc2.bias",
                        weight=src_t["eval_fc2.weight"], bias=src_t["eval_fc2.bias"]), "relu")
    h3 = g.act(g.add(g.linear(h2, "eval_fc3.weight", "eval_fc3.bias",
                              weight=src_t["eval_fc3.weight"], bias=src_t["eval_fc3.bias"]), h2), "relu")
    out3 = g.linear(h3, "eval_out.weight", "eval_out.bias",
                    weight=src_t["eval_out.weight"], bias=src_t["eval_out.bias"])

    if "eval_lt_fc1.weight" in src_t:
        l1 = g.act(g.linear(feat, "eval_lt_fc1.weight", "eval_lt_fc1.bias",
                            weight=src_t["eval_lt_fc1.weight"], bias=src_t["eval_lt_fc1.bias"]), "relu")
        l2 = g.act(g.linear(l1, "eval_lt_fc2.weight", "eval_lt_fc2.bias",
                            weight=src_t["eval_lt_fc2.weight"], bias=src_t["eval_lt_fc2.bias"]), "relu")
        out2 = g.linear(l2, "eval_lt_out.weight", "eval_lt_out.bias",
                        weight=src_t["eval_lt_out.weight"], bias=src_t["eval_lt_out.bias"])
        out5 = g.concat_cols([out3, out2])
    else:
        out5 = g.pad_cols(out3, 0, 2)

    return g.build([out5, feat])


def _build_v37_dual_rerank(
    src_t: Dict[str, np.ndarray],
    out_t: Dict[str, np.ndarray],
    prefix: str,
    sensor_in_name: str,
    n_act: int,
    s_dim: int,
) -> dict:
    """Build exact `DualSensorRlHead` (`dsrl_*` / `dscr_*`) DAG over superset sensors + `leaf_features`."""
    g = DagBuilder(inputs=[sensor_in_name, "leaf_features"], tensors=out_t)
    # Branch B: state bottleneck (64)
    st = g.linear(g.inp("leaf_features"), f"{prefix}_state1.weight", f"{prefix}_state1.bias",
                  weight=src_t[f"{prefix}_state1.weight"], bias=src_t[f"{prefix}_state1.bias"])
    st = g.layer_norm(st, f"{prefix}_state1_ln.weight", f"{prefix}_state1_ln.bias", eps=1e-5,
                      weight=src_t[f"{prefix}_state1_ln.weight"], bias=src_t[f"{prefix}_state1_ln.bias"])
    h_state = g.act(st, "silu")

    # Shared per-action sensor encoder (64)
    s_sliced = g.clamp(g.slice_cols(g.inp(sensor_in_name), 0, s_dim), -5.0, 5.0)
    eye = g.const(f"{prefix}_action_eye", np.eye(n_act, dtype=np.float32))
    act_in = g.concat_cols([s_sliced, eye])
    a1 = g.act(g.linear(act_in, f"{prefix}_act1.weight", f"{prefix}_act1.bias",
                        weight=src_t[f"{prefix}_act1.weight"], bias=src_t[f"{prefix}_act1.bias"]), "silu")
    a2 = g.linear(a1, f"{prefix}_act2.weight", f"{prefix}_act2.bias",
                  weight=src_t[f"{prefix}_act2.weight"], bias=src_t[f"{prefix}_act2.bias"])
    h_act = g.act(g.add(a2, a1), "silu")

    # Note: legacy eval_dual_head pools mean/max across ALL `n_act` rows (unmasked)
    h_mean = g.pool(h_act, "mean")
    h_max = g.pool(h_act, "max")

    phys_in = g.concat_cols([h_act, h_mean, h_max])
    phys_h = g.act(g.linear(phys_in, f"{prefix}_phys1.weight", f"{prefix}_phys1.bias",
                            weight=src_t[f"{prefix}_phys1.weight"], bias=src_t[f"{prefix}_phys1.bias"]), "silu")
    phys_o = g.linear(phys_h, f"{prefix}_phys2.weight", f"{prefix}_phys2.bias",
                      weight=src_t[f"{prefix}_phys2.weight"], bias=src_t[f"{prefix}_phys2.bias"])

    ctx_in = g.concat_cols([h_state, h_act, h_mean, h_max])
    ctx_h = g.act(g.linear(ctx_in, f"{prefix}_ctx1.weight", f"{prefix}_ctx1.bias",
                           weight=src_t[f"{prefix}_ctx1.weight"], bias=src_t[f"{prefix}_ctx1.bias"]), "silu")
    ctx_o = g.linear(ctx_h, f"{prefix}_ctx2.weight", f"{prefix}_ctx2.bias",
                     weight=src_t[f"{prefix}_ctx2.weight"], bias=src_t[f"{prefix}_ctx2.bias"])

    delta = g.add(phys_o, ctx_o)  # [n_act, 1]
    return g.build([delta])


def convert_v37_to_dag(src_path: Path | str, dst_path: Path | str) -> dict:
    """Convert any `format_version=1` (`0.37`) safetensors model into a 100% pure-DAG `format_version=2` (`0.38`) file."""
    src_t: Dict[str, np.ndarray] = {}
    with safe_open(str(src_path), framework="numpy") as f:
        src_meta = dict(f.metadata() or {})
        for k in f.keys():
            src_t[k] = np.array(f.get_tensor(k), copy=True)

    arch = json.loads(src_meta["architecture"])
    out_t: Dict[str, np.ndarray] = {}
    graphs: Dict[str, dict] = {}

    # 1. fight_root: Transformer -> [fight(1,20), opp(1,20), value(1,1), z(1,320)]
    gf, z_f, _ = _build_v37_transformer_trunk(src_t, out_t, arch, include_slots_out=False)
    fh = gf.act(gf.linear(z_f, "fight1.weight", "fight1.bias",
                          weight=src_t["fight1.weight"], bias=src_t["fight1.bias"]), "relu")
    fight_out = gf.linear(fh, "fight2.weight", "fight2.bias",
                          weight=src_t["fight2.weight"], bias=src_t["fight2.bias"])
    oh = gf.act(gf.linear(z_f, "opp1.weight", "opp1.bias",
                          weight=src_t["opp1.weight"], bias=src_t["opp1.bias"]), "relu")
    opp_out = gf.linear(oh, "opp2.weight", "opp2.bias",
                        weight=src_t["opp2.weight"], bias=src_t["opp2.bias"])
    vh = gf.act(gf.linear(z_f, "value1.weight", "value1.bias",
                          weight=src_t["value1.weight"], bias=src_t["value1.bias"]), "relu")
    val_out = gf.act(gf.linear(vh, "value2.weight", "value2.bias",
                               weight=src_t["value2.weight"], bias=src_t["value2.bias"]), "tanh")
    graphs["fight_root"] = gf.build([fight_out, opp_out, val_out, z_f])

    # 2. custom_screen_root: Transformer -> [screen(1,17), value(1,1), z(1,320)]
    gs, z_s, slot_tok = _build_v37_transformer_trunk(src_t, out_t, arch, include_slots_out=True)
    assert slot_tok is not None
    eh = gs.act(gs.linear(z_s, "entry1.weight", "entry1.bias",
                          weight=src_t["entry1.weight"], bias=src_t["entry1.bias"]), "relu")
    entry_out = gs.linear(eh, "entry2.weight", "entry2.bias",
                          weight=src_t["entry2.weight"], bias=src_t["entry2.bias"])
    ptr_in = gs.concat_cols([slot_tok, z_s])  # [12, d + summary]
    ph = gs.act(gs.linear(ptr_in, "ptr1.weight", "ptr1.bias",
                          weight=src_t["ptr1.weight"], bias=src_t["ptr1.bias"]), "relu")
    ptr_out = gs.reshape(gs.linear(ph, "ptr2.weight", "ptr2.bias",
                                   weight=src_t["ptr2.weight"], bias=src_t["ptr2.bias"]), 1, 12)
    screen_out = gs.concat_cols([ptr_out, entry_out])
    svh = gs.act(gs.linear(z_s, "value1.weight", "value1.bias",
                           weight=src_t["value1.weight"], bias=src_t["value1.bias"]), "relu")
    sval_out = gs.act(gs.linear(svh, "value2.weight", "value2.bias",
                                weight=src_t["value2.weight"], bias=src_t["value2.bias"]), "tanh")
    graphs["custom_screen_root"] = gs.build([screen_out, sval_out, z_s])

    # 3. leaf_eval (StateEval v4 + FiLM + eval_lt)
    has_lt = False
    if "eval_names.weight" in src_t:
        graphs["leaf_eval"] = _build_v37_state_eval(src_t, out_t)
        has_lt = "eval_lt_fc1.weight" in src_t

    # 4. fight_rerank & custom_screen_rerank
    if "dsrl_act1.weight" in src_t:
        graphs["fight_rerank"] = _build_v37_dual_rerank(src_t, out_t, "dsrl", "fight_sensors", 20, 20)
    if "dscr_act1.weight" in src_t:
        graphs["custom_screen_rerank"] = _build_v37_dual_rerank(src_t, out_t, "dscr", "screen_sensors", 17, 16)

    pure_hp = bool(np.all(src_t["value2.weight"] == 0.0) and np.all(src_t["value2.bias"] == 0.0))
    out_meta = {
        "format_version": "2",
        "spec_hash": src_meta["spec_hash"],
        "k": src_meta["k"],
        "screen_decisions": src_meta["screen_decisions"],
        "levels": src_meta["levels"],
        "leaf_has_lt": "1" if has_lt else "0",
        "graphs": json.dumps(graphs, separators=(",", ":")),
    }
    if pure_hp and "hp_scale" in src_t:
        out_meta["pure_hp_value_scale"] = f"{float(src_t['hp_scale'].reshape(-1)[0]):.6f}"

    save_file(out_t, str(dst_path), metadata=out_meta)
    return {
        "graphs": sorted(graphs.keys()),
        "tensors": len(out_t),
        "bytes": Path(dst_path).stat().st_size,
        "pure_hp_value_scale": out_meta.get("pure_hp_value_scale"),
    }


if __name__ == "__main__":
    import sys

    if len(sys.argv) == 4 and sys.argv[1] == "convert":
        info = convert_v37_to_dag(sys.argv[2], sys.argv[3])
        print(f"Converted {sys.argv[2]} -> {sys.argv[3]}: {info}")
    else:
        print("Usage: python -m nettai_ai.dag_export convert <src_v37.safetensors> <dst_v38_dag.safetensors>")
        sys.exit(2)
