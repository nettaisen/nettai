"""Stateless multi-head PyTorch model for `nettai-hybrid-ai`.

Matches `crates/nettai-training/src/hybrid/net.rs` op-for-op (verified to <1e-4):
  1. Per-set normalized 2-layer MLP + type embedding + summed dual-hash name embeddings
  2. L pre-LayerNorm Transformer blocks over non-pool_only present tokens
  3. Final LayerNorm + P-head attention pool + direct reads of single-token sets -> summary z
  4. Five heads from z (and slot tokens for screen pointer):
     - value:    tanh(value2(relu(value1(z)))) in [-1, 1]
     - hp_delta: hp2(relu(hp1(z)))
     - fight:    fight2(relu(fight1(z)))       [N, 20]
     - opp:      opp2(relu(opp1(z)))           [N, 20]
     - screen:   [ptr(slot_i, z) for i in 0..12, entry(z)] [N, 17]
"""

from __future__ import annotations

import dataclasses
import json
from pathlib import Path
from typing import Any

import numpy as np
import torch
import torch.nn.functional as F
from safetensors.torch import save_file
from torch import nn

FORMAT = "nettai-hybrid-ai"
FORMAT_VERSION = 1
LN_EPS = 1e-5
NAME_INIT_STD = 0.05


@dataclasses.dataclass(frozen=True)
class HybridTokenSet:
    name: str
    source: str
    first: int
    count: int
    width: int
    ids: int


@dataclasses.dataclass(frozen=True)
class HybridSpec:
    hash: str
    buckets: int
    fight_actions: int
    opp_actions: int
    screen_actions: int
    form_entries: int
    sets: tuple[HybridTokenSet, ...]
    split: dict[str, list[list[Any]]]

    @property
    def names(self) -> tuple[str, ...]:
        return tuple(s.name for s in self.sets)

    def set(self, name: str) -> HybridTokenSet:
        for s in self.sets:
            if s.name == name:
                return s
        raise KeyError(f"unknown hybrid set {name!r}")


def parse_hybrid_spec(raw: dict[str, Any]) -> HybridSpec:
    """Parse `nettai_gym.hybrid_spec()`, splitting `chips` into `hand` (0..6) and `used` (6..7)."""
    chip_split = raw["chip_tokens"]
    split: dict[str, list[list[Any]]] = {
        "chips": [
            ["hand", int(chip_split["hand"][0]), int(chip_split["hand"][1])],
            ["used", int(chip_split["used"][0]), int(chip_split["used"][1])],
        ]
    }
    sets: list[HybridTokenSet] = []
    for name, info in raw["sets"].items():
        if name in split:
            for part_name, first, count in split[name]:
                sets.append(
                    HybridTokenSet(
                        name=part_name,
                        source=name,
                        first=first,
                        count=count,
                        width=int(info["width"]),
                        ids=int(info["ids"]),
                    )
                )
        else:
            sets.append(
                HybridTokenSet(
                    name=name,
                    source=name,
                    first=0,
                    count=int(info["count"]),
                    width=int(info["width"]),
                    ids=int(info["ids"]),
                )
            )
    return HybridSpec(
        hash=str(raw["hash"]),
        buckets=int(raw["buckets"]),
        fight_actions=int(raw["fight_actions"]),
        opp_actions=int(raw["opp_actions"]),
        screen_actions=int(raw["screen_actions"]),
        form_entries=int(raw["form_entries"]),
        sets=tuple(sets),
        split=split,
    )


@dataclasses.dataclass
class HybridModelConfig:
    d: int = 64
    heads: int = 4
    layers: int = 2
    ffn: int = 128
    token_hidden: int = 48
    summary: int = 192
    head_hidden: int = 128
    pointer_hidden: int = 64
    pool_heads: int = 4
    norm_clip: float = 5.0
    pointer_set: str = "slots"
    pool_only: tuple[str, ...] = ("rules",)


MODEL_SIZES: dict[str, HybridModelConfig] = {
    "tiny": HybridModelConfig(d=16, heads=2, layers=2, ffn=32, token_hidden=16, summary=32, head_hidden=24, pointer_hidden=16, pool_heads=2),
    "default": HybridModelConfig(),
    "large": HybridModelConfig(d=128, heads=4, layers=2, ffn=256, token_hidden=64, summary=256, head_hidden=192, pointer_hidden=96, pool_heads=4),
}


DEFAULT_LEVELS: dict[str, dict[str, Any]] = {
    "easy": {
        "name": "easy",
        "delay": 22,
        "k": 6,
        "temperature": 1.35,
        "epsilon": 0.08,
        "greedy": False,
        "candidates": 0,
        "opp_branches": 0,
        "horizon": 24,
        "cap": 180,
        "prior": 0.005,
        "two_ply": False,
        "screen_lookahead": 0,
    },
    "normal": {
        "name": "normal",
        "delay": 14,
        "k": 4,
        "temperature": 0.01,
        "epsilon": 0.04,
        "greedy": True,
        "candidates": 4,
        "opp_branches": 0,
        "horizon": 36,
        "cap": 360,
        "prior": 0.0022,
        "two_ply": True,
        "screen_lookahead": 0,
    },
    "hard": {
        "name": "hard",
        "delay": 8,
        "k": 4,
        "temperature": 0.01,
        "epsilon": 0.0,
        "greedy": True,
        "candidates": 8,
        "opp_branches": 0,
        "horizon": 80,
        "cap": 600,
        "prior": 0.0024,
        "two_ply": True,
        "screen_lookahead": 0,
    },
}


class SetEncoder(nn.Module):
    def __init__(self, ts: HybridTokenSet, cfg: HybridModelConfig):
        super().__init__()
        self.fc1 = nn.Linear(ts.width, cfg.token_hidden)
        self.fc2 = nn.Linear(cfg.token_hidden, cfg.d)
        self.type_emb = nn.Parameter(torch.randn(cfg.d) * 0.02)
        self.register_buffer("norm_mean", torch.zeros(ts.width))
        self.register_buffer("norm_inv_std", torch.ones(ts.width))
        self.clip = cfg.norm_clip

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        xn = ((x - self.norm_mean) * self.norm_inv_std).clamp(-self.clip, self.clip)
        return self.fc2(F.relu(self.fc1(xn))) + self.type_emb


class Block(nn.Module):
    def __init__(self, cfg: HybridModelConfig):
        super().__init__()
        d = cfg.d
        if d % cfg.heads:
            raise ValueError(f"d={d} not divisible by heads={cfg.heads}")
        self.heads = cfg.heads
        self.ln1 = nn.LayerNorm(d, eps=LN_EPS)
        self.q = nn.Linear(d, d)
        self.k = nn.Linear(d, d)
        self.v = nn.Linear(d, d)
        self.o = nn.Linear(d, d)
        self.ln2 = nn.LayerNorm(d, eps=LN_EPS)
        self.ff1 = nn.Linear(d, cfg.ffn)
        self.ff2 = nn.Linear(cfg.ffn, d)

    def forward(self, t: torch.Tensor, attend: torch.Tensor) -> torch.Tensor:
        N, T, d = t.shape
        h, dh = self.heads, d // self.heads
        a = self.ln1(t)
        q = self.q(a).view(N, T, h, dh).transpose(1, 2)
        k = self.k(a).view(N, T, h, dh).transpose(1, 2)
        v = self.v(a).view(N, T, h, dh).transpose(1, 2)
        o = F.scaled_dot_product_attention(q, k, v, attn_mask=attend)
        t = t + self.o(o.transpose(1, 2).reshape(N, T, d))
        return t + self.ff2(F.relu(self.ff1(self.ln2(t))))


def masked_softmax(scores: torch.Tensor, mask: torch.Tensor, dim: int) -> torch.Tensor:
    any_ = mask.any(dim, keepdim=True)
    s = scores.masked_fill(~mask, float("-inf")).masked_fill(~any_, 0.0)
    return torch.softmax(s, dim) * mask


class HybridModel(nn.Module):
    def __init__(self, spec: HybridSpec, cfg: HybridModelConfig):
        super().__init__()
        self.spec = spec
        self.cfg = cfg
        pointer = spec.set(cfg.pointer_set)
        self.n_slots = pointer.count
        self.n_entries = spec.screen_actions - self.n_slots
        if self.n_entries != spec.form_entries:
            raise ValueError(f"screen_actions {spec.screen_actions} - slots {self.n_slots} != form_entries {spec.form_entries}")
        d = cfg.d
        self.enc = nn.ModuleDict({s.name: SetEncoder(s, cfg) for s in spec.sets})
        self.names = nn.Embedding(spec.buckets, d)
        nn.init.normal_(self.names.weight, std=NAME_INIT_STD)
        self.blocks = nn.ModuleList([Block(cfg) for _ in range(cfg.layers)])
        self.ln_f = nn.LayerNorm(d, eps=LN_EPS)
        self.pool_score = nn.Linear(d, cfg.pool_heads)
        singles = sum(1 for s in spec.sets if s.count == 1)
        self.pool_out = nn.Linear((cfg.pool_heads + singles) * d, cfg.summary)

        z = cfg.summary
        self.value1 = nn.Linear(z, cfg.head_hidden)
        self.value2 = nn.Linear(cfg.head_hidden, 1)
        # Learnable skip-connection weight on visible HP fraction lead (from general token),
        # so V(leaf) is immediately sensitive to damage dealt/avoided even in Gen 0 while
        # remaining 100% learnable end-to-end.
        self.hp_scale = nn.Parameter(torch.tensor([2.5], dtype=torch.float32))
        self.hp1 = nn.Linear(z, cfg.head_hidden)
        self.hp2 = nn.Linear(cfg.head_hidden, 1)
        self.vhand1 = nn.Linear(z, cfg.head_hidden)
        self.vhand2 = nn.Linear(cfg.head_hidden, 1)
        self.fight1 = nn.Linear(z, cfg.head_hidden)
        self.fight2 = nn.Linear(cfg.head_hidden, spec.fight_actions)
        self.opp1 = nn.Linear(z, cfg.head_hidden)
        self.opp2 = nn.Linear(cfg.head_hidden, spec.opp_actions)
        self.entry1 = nn.Linear(z, cfg.head_hidden)
        self.entry2 = nn.Linear(cfg.head_hidden, self.n_entries)
        self.ptr1 = nn.Linear(d + z, cfg.pointer_hidden)
        self.ptr2 = nn.Linear(cfg.pointer_hidden, 1)
        for layer in (self.value2, self.hp2, self.vhand2, self.fight2, self.opp2, self.entry2, self.ptr2):
            nn.init.normal_(layer.weight, std=0.01)
            nn.init.zeros_(layer.bias)

    def encode(self, obs: dict[str, dict[str, torch.Tensor]], name_dropout: float = 0.0) -> tuple[torch.Tensor, torch.Tensor, torch.Tensor]:
        toks, masks, tmasks = [], [], []
        single_at: list[int] = []
        slot_at = 0
        at = 0
        for s in self.spec.sets:
            x = obs["x"][s.name]
            ids = obs["ids"][s.name]
            m = obs["mask"][s.name]
            k = m.shape[1]
            t = self.enc[s.name](x)
            if s.ids:
                if name_dropout > 0.0 and self.training:
                    keep = (torch.rand(ids.shape[:-1], device=ids.device) >= name_dropout).unsqueeze(-1)
                    ids = ids * keep.to(ids.dtype)
                e = self.names(ids) * (ids != 0).unsqueeze(-1)
                t = t + e.sum(-2)
            toks.append(t * m.unsqueeze(-1))
            masks.append(m)
            tmasks.append(m if s.name not in self.cfg.pool_only else torch.zeros_like(m))
            if s.count == 1:
                single_at.append(at)
            if s.name == self.cfg.pointer_set:
                slot_at = at
            at += k
        t = torch.cat(toks, 1)
        mask = torch.cat(masks, 1)
        if self.blocks:
            t = self._transform(t, torch.cat(tmasks, 1))
        t = self.ln_f(t)
        w = masked_softmax(self.pool_score(t), mask.unsqueeze(-1), 1)
        pooled = torch.einsum("ntp,ntd->npd", w, t).flatten(1)
        direct = [t[:, i] * mask[:, i : i + 1] for i in single_at]
        z = F.relu(self.pool_out(torch.cat([pooled, *direct], 1)))
        sl = slice(slot_at, slot_at + self.n_slots)
        return z, t[:, sl], mask[:, sl]

    def _transform(self, t: torch.Tensor, mask: torch.Tensor) -> torch.Tensor:
        N, T, d = t.shape
        tp = max(1, int(mask.sum(1).max().item()))
        order = torch.argsort((~mask).to(torch.uint8), dim=1, stable=True)[:, :tp]
        idx = order.unsqueeze(-1).expand(N, tp, d)
        x = t.gather(1, idx)
        m = mask.gather(1, order)
        attend = m.clone()
        attend[:, 0] |= ~m.any(1)
        attend = attend[:, None, None, :]
        for b in self.blocks:
            x = b(x, attend)
        x = torch.where(m.unsqueeze(-1), x, t.gather(1, idx))
        return t.scatter(1, idx, x)

    def forward(
        self, obs: dict[str, dict[str, torch.Tensor]], name_dropout: float = 0.0
    ) -> tuple[torch.Tensor, torch.Tensor, torch.Tensor, torch.Tensor, torch.Tensor]:
        z, slot_tok, slot_present = self.encode(obs, name_dropout=name_dropout)
        # Visible HP fraction lead from general token: own_hp_frac (idx 16), other_visible (idx 17), other_hp_frac (idx 20).
        gen_x = obs["x"]["general"][:, 0]
        gen_m = obs["mask"]["general"][:, 0].to(gen_x.dtype)
        hp_diff = gen_m * (gen_x[:, 16] - (gen_x[:, 17] * gen_x[:, 20] + (1.0 - gen_x[:, 17])))
        vh = F.relu(self.value1(z))
        if self.training:
            vh = F.dropout(vh, p=0.1, training=True)
        res_v = self.value2(vh).squeeze(-1)
        self._last_res_v = res_v
        value = torch.tanh(self.hp_scale[0] * hp_diff + res_v)
        hp_delta = self.hp2(F.relu(self.hp1(z))).squeeze(-1)
        self._last_v_hand = self.vhand2(F.relu(self.vhand1(z))).squeeze(-1)
        fight = self.fight2(F.relu(self.fight1(z)))
        opp = self.opp2(F.relu(self.opp1(z)))
        entries = self.entry2(F.relu(self.entry1(z)))
        d = self.cfg.d
        w = self.ptr1.weight
        u = F.linear(slot_tok, w[:, :d]) + F.linear(z, w[:, d:], self.ptr1.bias).unsqueeze(-2)
        slots = self.ptr2(F.relu(u)).squeeze(-1).masked_fill(~slot_present, float("-inf"))
        screen = torch.cat([slots, entries], -1)
        return value, hp_delta, fight, opp, screen

    def architecture(self) -> dict[str, Any]:
        m = dataclasses.asdict(self.cfg)
        m["pool_only"] = list(self.cfg.pool_only)
        return {
            "format": FORMAT,
            "format_version": FORMAT_VERSION,
            "model": m,
            "activation": "relu",
            "layer_norm_eps": LN_EPS,
            "slots": self.n_slots,
            "entries": self.n_entries,
            "spec": {
                "hash": self.spec.hash,
                "buckets": self.spec.buckets,
                "fight_actions": self.spec.fight_actions,
                "opp_actions": self.spec.opp_actions,
                "screen_actions": self.spec.screen_actions,
                "sets": [{"name": s.name, "count": s.count, "width": s.width, "ids": s.ids} for s in self.spec.sets],
                "split": self.spec.split,
            },
        }


def save_hybrid_weights(
    model: HybridModel,
    out_path: str | Path,
    levels: dict[str, dict[str, Any]] | None = None,
    k: int = 4,
    screen_decisions: int = 24,
    extra_meta: dict[str, str] | None = None,
) -> None:
    """Export `model` to `.safetensors` directly readable by `HybridNet::from_safetensors`."""
    tensors = {name: t.detach().to("cpu", dtype=torch.float32).contiguous() for name, t in model.state_dict().items()}
    meta = {
        "format": FORMAT,
        "format_version": str(FORMAT_VERSION),
        "spec_hash": model.spec.hash,
        "architecture": json.dumps(model.architecture(), separators=(",", ":")),
        "levels": json.dumps(levels or DEFAULT_LEVELS, separators=(",", ":")),
        "k": str(k),
        "screen_decisions": str(screen_decisions),
    }
    if extra_meta:
        meta.update(extra_meta)
    out = Path(out_path)
    out.parent.mkdir(parents=True, exist_ok=True)
    save_file(tensors, str(out), metadata=meta)


def unpack_csr_batch(
    batch: dict[str, Any],
    indices: np.ndarray,
    spec: HybridSpec,
    device: torch.device,
) -> dict[str, dict[str, torch.Tensor]]:
    """Gather `indices` from a CSR `HybridPool.collect()` batch into dense/packed GPU tensors (vectorized)."""
    indices = np.asarray(indices, dtype=np.int64)
    B = len(indices)
    out_x: dict[str, torch.Tensor] = {}
    out_ids: dict[str, torch.Tensor] = {}
    out_mask: dict[str, torch.Tensor] = {}
    pin = device.type == "cuda"

    # Precompute vectorized flat gather arrays once per raw CSR source.
    raw_cache: dict[
        str,
        tuple[np.ndarray, np.ndarray, np.ndarray, np.ndarray, np.ndarray, np.ndarray, np.ndarray],
    ] = {}
    row_range = np.arange(B, dtype=np.int64)
    for s in spec.sets:
        if s.source not in raw_cache:
            offsets = batch["offsets"][s.source]
            pos = batch["pos"][s.source]
            x_all = batch["x"][s.source]
            ids_all = batch["ids"][s.source]
            starts = offsets[indices].astype(np.int64, copy=False)
            ends = offsets[indices + 1].astype(np.int64, copy=False)
            lens = ends - starts
            total = int(lens.sum())
            if total > 0:
                row_ids = np.repeat(row_range, lens)
                cum = np.cumsum(lens)
                in_row = np.arange(total, dtype=np.int64) - np.repeat(cum - lens, lens)
                flat_idx = np.repeat(starts, lens) + in_row
                p_flat = pos[flat_idx].astype(np.int64, copy=False)
            else:
                empty = np.empty(0, dtype=np.int64)
                row_ids = in_row = flat_idx = p_flat = empty
            raw_cache[s.source] = (lens, row_ids, in_row, flat_idx, p_flat, x_all, ids_all)

    for s in spec.sets:
        lens, row_ids, in_row, flat_idx, p_flat, x_all, ids_all = raw_cache[s.source]
        first, last = s.first, s.first + s.count
        # Keep exact slot positions for pointer set & single-token sets; pack others tightly!
        keep_pos = s.name == "slots" or s.count == 1
        unfiltered = first == 0 and s.source == s.name

        if len(flat_idx) == 0:
            cap = s.count if keep_pos else 1
            bx = np.zeros((B, cap, s.width), dtype=np.float32)
            bi = np.zeros((B, cap, s.ids), dtype=np.int64)
            bm = np.zeros((B, cap), dtype=bool)
        else:
            if unfiltered:
                r = row_ids
                fi = flat_idx
                p = p_flat
            else:
                sel = (p_flat >= first) & (p_flat < last)
                r = row_ids[sel]
                fi = flat_idx[sel]
                p = p_flat[sel]

            if keep_pos:
                cap = s.count
                col = p - first
            elif unfiltered:
                cap = max(1, int(lens.max()))
                col = in_row
            else:
                if len(r) == 0:
                    cap = 1
                    col = r
                else:
                    counts = np.bincount(r, minlength=B)
                    cap = max(1, int(counts.max()))
                    cum_c = np.cumsum(counts)
                    col = np.arange(len(r), dtype=np.int64) - np.repeat(cum_c - counts, counts)

            bx = np.zeros((B, cap, s.width), dtype=np.float32)
            bi = np.zeros((B, cap, s.ids), dtype=np.int64)
            bm = np.zeros((B, cap), dtype=bool)
            if len(r) > 0:
                bx[r, col] = x_all[fi]
                bi[r, col] = ids_all[fi]
                bm[r, col] = True

        tx = torch.from_numpy(bx)
        ti = torch.from_numpy(bi)
        tm = torch.from_numpy(bm)
        if pin:
            tx = tx.pin_memory()
            ti = ti.pin_memory()
            tm = tm.pin_memory()
        out_x[s.name] = tx.to(device, non_blocking=True)
        out_ids[s.name] = ti.to(device, non_blocking=True)
        out_mask[s.name] = tm.to(device, non_blocking=True)

    return {"x": out_x, "ids": out_ids, "mask": out_mask}


def fit_input_norm(model: HybridModel, batches: list[dict[str, Any]]) -> None:
    """Compute exact per-set feature mean & inv_std over all present tokens in `batches`."""
    spec = model.spec
    for s in spec.sets:
        total = 0
        sum_x = np.zeros(s.width, dtype=np.float64)
        sum_sq = np.zeros(s.width, dtype=np.float64)
        first, last = s.first, s.first + s.count
        for batch in batches:
            pos = batch["pos"][s.source]
            x = batch["x"][s.source]
            if len(pos) == 0:
                continue
            if s.source == s.name:
                xs = x
            else:
                sel = (pos >= first) & (pos < last)
                if not sel.any():
                    continue
                xs = x[sel]
            total += len(xs)
            sum_x += xs.sum(axis=0, dtype=np.float64)
            sum_sq += np.square(xs, dtype=np.float64).sum(axis=0)
        if total > 1:
            mean = sum_x / total
            var = np.maximum(sum_sq / total - mean * mean, 0.0)
            inv_std = np.where(var > 1e-8, 1.0 / np.sqrt(var + 1e-6), 1.0)
            enc = model.enc[s.name]
            enc.norm_mean.copy_(torch.from_numpy(mean.astype(np.float32)).to(enc.norm_mean.device))
            enc.norm_inv_std.copy_(torch.from_numpy(inv_std.astype(np.float32)).to(enc.norm_inv_std.device))
