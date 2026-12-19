"""Stateless multi-head PyTorch model for `nettai-ai`.

Matches `crates/nettai-ai/src/net.rs` op-for-op (verified to <1e-4):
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
        raise KeyError(f"unknown observation set {name!r}")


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
    pool_only: tuple[str, ...] = ("rules", "own_folder")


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
        "horizon": 24,
        "cap": 180,
        "prior": 0.005,
        "two_ply": False,
        "custom_screen_lookahead": 0,
    },
    "normal": {
        "name": "normal",
        "delay": 14,
        "k": 4,
        "temperature": 0.01,
        "epsilon": 0.04,
        "greedy": True,
        "candidates": 4,
        "horizon": 36,
        "cap": 480,
        "prior": 0.006,
        "two_ply": True,
        "custom_screen_lookahead": 4,
        "evade_weight": 0.50,
        "threat_weight": 0.20,
        "leaf_v_weight": 0.35,
    },
    "hard": {
        "name": "hard",
        "delay": 8,
        "k": 4,
        "temperature": 0.01,
        "epsilon": 0.0,
        "greedy": True,
        "candidates": 8,
        "horizon": 52,
        "cap": 540,
        "prior": 0.010,
        "two_ply": True,
        "custom_screen_lookahead": 6,
        "evade_weight": 0.65,
        "threat_weight": 0.65,
        "leaf_v_weight": 0.50,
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
    def __init__(
        self,
        spec: HybridSpec,
        cfg: HybridModelConfig,
        use_fl2: bool = False,
        use_state_eval: bool = False,
        use_state_eval_v2: bool = False,
        use_state_eval_v3: bool = False,
        use_state_eval_v4: bool = False,
        use_state_eval_v5: bool = False,
        eval_hidden: int = 512,
    ):
        super().__init__()
        self.spec = spec
        self.cfg = cfg
        self.use_fl2 = use_fl2
        self.use_state_eval_v5 = use_state_eval_v5
        self.use_state_eval_v4 = use_state_eval_v4 or use_state_eval_v5
        self.use_state_eval_v3 = use_state_eval_v3 or self.use_state_eval_v4
        self.use_state_eval_v2 = use_state_eval_v2 or self.use_state_eval_v3
        self.use_state_eval = use_state_eval or self.use_state_eval_v2
        if eval_hidden not in (512, 768, 1024):
            raise ValueError(f"eval_hidden must be 512, 768, or 1024, got {eval_hidden}")
        self.eval_hidden = eval_hidden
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
        # Optional ultra-fast HP-blind, name-embedded NNUE-style strategic leaf critic (`FastLeafValue v3`).
        gw = spec.set("general").width
        pw = spec.set("panels").width
        ow = spec.set("objects").width
        hw = spec.set("hand").width
        fw = spec.set("forms").width
        uw = spec.set("opp_used").width if "opp_used" in spec.names else 18
        dw = spec.set("own_folder").width if "own_folder" in spec.names else 42
        self._fl_has_opp = "opp_used" in spec.names
        self._se_has_folder = "own_folder" in spec.names
        if self.use_state_eval:
            self.eval_names = nn.Embedding(spec.buckets + 1, 12, padding_idx=0)
            nn.init.normal_(self.eval_names.weight, std=0.05)
            with torch.no_grad():
                self.eval_names.weight[0].zero_()
            self.eval_panel = nn.Linear(pw, 16)
            self.eval_obj = nn.Linear(ow, 48)
            self.eval_hand = nn.Linear(hw, 32)
            self.eval_form = nn.Linear(fw, 24)
            self.eval_opp = nn.Linear(uw, 24)
            self.eval_folder = nn.Linear(dw, 24)
            eval_in = (
                gw + 320 + 96 + 224 + 48 + 24 + 24
                + (24 if self.use_state_eval_v2 else 0)
                + (24 if self.use_state_eval_v4 else 0)
                + (144 if self.use_state_eval_v5 else 0)
            )
            h1 = self.eval_hidden
            h2 = h1 // 2
            self.eval_fc1 = nn.Linear(eval_in, h1)
            self.eval_fc2 = nn.Linear(h1, h2)
            self.eval_fc3 = nn.Linear(h2, h2)
            self.eval_out = nn.Linear(h2, 3)
            if self.use_state_eval_v2:
                lt_h1 = h1 // 2
                lt_h2 = h1 // 4
                self.eval_lt_fc1 = nn.Linear(eval_in, lt_h1)
                self.eval_lt_fc2 = nn.Linear(lt_h1, lt_h2)
                self.eval_lt_out = nn.Linear(lt_h2, 2)
                out_layers = (self.value2, self.hp2, self.vhand2, self.fight2, self.opp2, self.entry2, self.ptr2, self.eval_out, self.eval_lt_out)
            else:
                out_layers = (self.value2, self.hp2, self.vhand2, self.fight2, self.opp2, self.entry2, self.ptr2, self.eval_out)
            if self.use_state_eval_v3:
                # Board/status/hand-conditioned FiLM modulation on every hand slot & form embedding.
                # Zero-initialized output projections give exact identity warm-start from v2 checkpoints!
                ctx_dim = gw + 32 + 96 + 48 + 32
                self.eval_film_ctx = nn.Linear(ctx_dim, 64)
                self.eval_film_hand = nn.Linear(64, 64)
                self.eval_film_form = nn.Linear(64, 48)
                nn.init.zeros_(self.eval_film_hand.weight)
                nn.init.zeros_(self.eval_film_hand.bias)
                nn.init.zeros_(self.eval_film_form.weight)
                nn.init.zeros_(self.eval_film_form.bias)
                if self.use_state_eval_v4:
                    self.eval_film_folder = nn.Linear(64, 48)
                    nn.init.zeros_(self.eval_film_folder.weight)
                    nn.init.zeros_(self.eval_film_folder.bias)
                if self.use_state_eval_v5:
                    self.eval_film_navi = nn.Linear(96, 64)
                    nn.init.zeros_(self.eval_film_navi.weight)
                    nn.init.zeros_(self.eval_film_navi.bias)
        elif use_fl2:
            self.fl2_names = nn.Embedding(spec.buckets + 1, 12, padding_idx=0)
            nn.init.normal_(self.fl2_names.weight, std=0.05)
            with torch.no_grad():
                self.fl2_names.weight[0].zero_()
            self.fl2_panel = nn.Linear(pw, 16)
            self.fl2_obj = nn.Linear(ow, 48)
            self.fl2_hand = nn.Linear(hw, 32)
            self.fl2_form = nn.Linear(fw, 24)
            self.fl2_opp = nn.Linear(uw, 24)
            fl2_in = gw + 320 + 96 + 160 + 48 + 24
            self.fl2_fc1 = nn.Linear(fl2_in, 512)
            self.fl2_fc2 = nn.Linear(512, 256)
            self.fl2_fc3 = nn.Linear(256, 256)
            self.fl2_out = nn.Linear(256, 2)
            out_layers = (self.value2, self.hp2, self.vhand2, self.fight2, self.opp2, self.entry2, self.ptr2, self.fl2_out)
        else:
            self.fl_names = nn.Embedding(spec.buckets + 1, 8, padding_idx=0)
            nn.init.normal_(self.fl_names.weight, std=0.05)
            with torch.no_grad():
                self.fl_names.weight[0].zero_()
            self.fl_panel = nn.Linear(pw, 24)
            self.fl_obj = nn.Linear(ow, 32)
            self.fl_hand = nn.Linear(hw, 32)
            self.fl_form = nn.Linear(fw, 16)
            self.fl_opp = nn.Linear(uw, 16)
            fl_in = gw + 48 + 64 + 64 + 16 + 16
            self.fl_fc1 = nn.Linear(fl_in, 256)
            self.fl_fc2 = nn.Linear(256, 128)
            self.fl_out = nn.Linear(128, 2)
            out_layers = (self.value2, self.hp2, self.vhand2, self.fight2, self.opp2, self.entry2, self.ptr2, self.fl_out)
        for layer in out_layers:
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

    def forward_fast_leaf(
        self, obs: dict[str, dict[str, torch.Tensor]], name_dropout: float = 0.0
    ) -> torch.Tensor:
        """HP-blind, name-embedded NNUE-style strategic leaf critic -> `[B, 2]`, matching Rust op-for-op."""
        return self.fl_out(self.fast_leaf_hidden(obs, name_dropout))

    def fast_leaf_hidden(
        self, obs: dict[str, dict[str, torch.Tensor]], name_dropout: float = 0.0
    ) -> torch.Tensor:
        """Frozen features for fitting a single FastLeaf output without altering the other."""
        gen_x = obs["x"]["general"][:, 0].clamp(-5.0, 5.0).clone()
        gen_x[:, 14:21] = 0.0  # Mask own_hp (14..17) & other_hp (17..21) -> zero mean-reversion confound!
        gen_m = obs["mask"]["general"][:, 0:1].to(gen_x.dtype)
        f_gen = gen_x * gen_m

        def _proj_ids_relu(name: str, lin: nn.Linear, x_override: torch.Tensor | None = None) -> torch.Tensor:
            x = (obs["x"][name] if x_override is None else x_override).clamp(-5.0, 5.0)
            pre = lin(x)
            ids = obs["ids"][name]
            if ids.shape[-1] > 0:
                if name_dropout > 0.0 and self.training:
                    keep = (torch.rand(ids.shape[:-1], device=ids.device) >= name_dropout).unsqueeze(-1)
                    ids = ids * keep.to(ids.dtype)
                emb = (self.fl_names(ids) * (ids != 0).unsqueeze(-1)).sum(dim=-2)
                pre = torch.cat([pre[..., :8] + emb, pre[..., 8:]], dim=-1)
            return F.relu(pre)

        def _mean_max(name: str, lin: nn.Linear, x_override: torch.Tensor | None = None) -> torch.Tensor:
            h = _proj_ids_relu(name, lin, x_override=x_override)
            m = obs["mask"][name]
            mf = m.unsqueeze(-1).to(h.dtype)
            cnt = mf.sum(dim=1).clamp(min=1.0)
            mean = (h * mf).sum(dim=1) / cnt
            mx = h.masked_fill(~m.unsqueeze(-1), float("-inf")).max(dim=1).values
            has = m.any(dim=1, keepdim=True)
            mx = torch.where(has, mx, torch.zeros_like(mx))
            return torch.cat([mean, mx], dim=-1)

        f_panel = _mean_max("panels", self.fl_panel)

        # Mask HP (24..28) on player objects only (keeps obstacle HP visible!)
        ox = obs["x"]["objects"].clone()
        is_player = (ox[..., 11] > 0.5) | (ox[..., 12] > 0.5)
        ox[..., 24:28] = torch.where(is_player.unsqueeze(-1), torch.zeros_like(ox[..., 24:28]), ox[..., 24:28])
        f_obj = _mean_max("objects", self.fl_obj, x_override=ox)

        # hand: first valid token (tok0) + sum/5.0
        hm = obs["mask"]["hand"]
        hh = _proj_ids_relu("hand", self.fl_hand)
        hmf = hm.unsqueeze(-1).to(hh.dtype)
        has_h = hm.any(dim=1, keepdim=True)
        first_idx = hm.to(torch.int64).argmax(dim=1, keepdim=True).unsqueeze(-1).expand(-1, 1, hh.shape[-1])
        h_first = hh.gather(1, first_idx).squeeze(1) * has_h.to(hh.dtype)
        h_sum = (hh * hmf).sum(dim=1) * 0.2
        f_hand = torch.cat([h_first, h_sum], dim=-1)

        # forms: max(16)
        fm = obs["mask"]["forms"]
        fh = _proj_ids_relu("forms", self.fl_form)
        f_max = fh.masked_fill(~fm.unsqueeze(-1), float("-inf")).max(dim=1).values
        f_form = torch.where(fm.any(dim=1, keepdim=True), f_max, torch.zeros_like(f_max))

        # opp_used: sum/8.0(16)
        if self._fl_has_opp:
            um = obs["mask"]["opp_used"]
            uh = _proj_ids_relu("opp_used", self.fl_opp)
            f_opp = (uh * um.unsqueeze(-1).to(uh.dtype)).sum(dim=1) * 0.125
        else:
            f_opp = torch.zeros((f_gen.shape[0], 16), dtype=f_gen.dtype, device=f_gen.device)

        feat = torch.cat([f_gen, f_panel, f_obj, f_hand, f_form, f_opp], dim=-1)
        h1 = F.relu(self.fl_fc1(feat))
        return F.relu(self.fl_fc2(h1))

    def forward_fast_leaf_v2(
        self,
        obs: dict[str, dict[str, torch.Tensor]],
        name_dropout: float = 0.0,
        mlp_drop: float = 0.0,
    ) -> torch.Tensor:
        """Spatial-Interaction NNUE strategic leaf critic (`fl2_*`) -> `[B, 2]`, matching Rust `eval_fast_leaf_v2` op-for-op."""
        gen_x = obs["x"]["general"][:, 0].clamp(-5.0, 5.0).clone()
        gen_x[:, 14:21] = 0.0
        gen_m = obs["mask"]["general"][:, 0:1].to(gen_x.dtype)
        f_gen = gen_x * gen_m
        B = f_gen.shape[0]
        dev = f_gen.device
        dt = f_gen.dtype

        def _proj12_relu(name: str, lin: nn.Linear, x_override: torch.Tensor | None = None) -> torch.Tensor:
            x = (obs["x"][name] if x_override is None else x_override).clamp(-5.0, 5.0)
            pre = lin(x)
            ids = obs["ids"][name]
            if ids.shape[-1] > 0:
                if name_dropout > 0.0 and self.training:
                    keep = (torch.rand(ids.shape[:-1], device=ids.device) >= name_dropout).unsqueeze(-1)
                    ids = ids * keep.to(ids.dtype)
                emb = (self.fl2_names(ids) * (ids != 0).unsqueeze(-1)).sum(dim=-2)
                pre = torch.cat([pre[..., :12] + emb, pre[..., 12:]], dim=-1)
            return F.relu(pre)

        # 2. panels: exact 3x6 spatial grid (18 * 16 = 288) + mean(16) + max(16) = 320
        pm = obs["mask"]["panels"]  # [B, 18]
        ph = _proj12_relu("panels", self.fl2_panel) * pm.unsqueeze(-1).to(dt)  # [B, 18, 16]
        p_grid = ph.reshape(B, 18 * 16)
        pmf = pm.unsqueeze(-1).to(dt)
        p_mean = ph.sum(dim=1) / pmf.sum(dim=1).clamp(min=1.0)
        p_mx = ph.masked_fill(~pm.unsqueeze(-1), float("-inf")).max(dim=1).values
        p_mx = torch.where(pm.any(dim=1, keepdim=True), p_mx, torch.zeros_like(p_mx))
        f_panel = torch.cat([p_grid, p_mean, p_mx], dim=-1)

        # 3. objects: mean(48) + max(48) = 96, masking HP on player objects only
        ox = obs["x"]["objects"].clone()
        is_player = (ox[..., 11] > 0.5) | (ox[..., 12] > 0.5)
        ox[..., 24:28] = torch.where(is_player.unsqueeze(-1), torch.zeros_like(ox[..., 24:28]), ox[..., 24:28])
        om = obs["mask"]["objects"]
        oh = _proj12_relu("objects", self.fl2_obj, x_override=ox)
        omf = om.unsqueeze(-1).to(dt)
        o_mean = (oh * omf).sum(dim=1) / omf.sum(dim=1).clamp(min=1.0)
        o_mx = oh.masked_fill(~om.unsqueeze(-1), float("-inf")).max(dim=1).values
        o_mx = torch.where(om.any(dim=1, keepdim=True), o_mx, torch.zeros_like(o_mx))
        f_obj = torch.cat([o_mean, o_mx], dim=-1)

        # 4. hand: tok0(32) + tok1(32) + tok2(32) + sum/5.0(32) + used(32) = 160
        hm = obs["mask"]["hand"]  # [B, 6]
        hh = _proj12_relu("hand", self.fl2_hand) * hm.unsqueeze(-1).to(dt)  # [B, 6, 32]
        h_top3 = hh[:, :3, :].reshape(B, 3 * 32)
        h_sum = hh.sum(dim=1) * 0.2
        um_used = obs["mask"]["used"]  # [B, 1]
        uh_used = _proj12_relu("used", self.fl2_hand) * um_used.unsqueeze(-1).to(dt)
        f_hand = torch.cat([h_top3, h_sum, uh_used[:, 0, :]], dim=-1)

        # 5. forms: separate own_form(24) + enemy_form(24) = 48
        fm = obs["mask"]["forms"]
        fx = obs["x"]["forms"]
        fh = _proj12_relu("forms", self.fl2_form)
        own_m = fm & (fx[..., 0] > 0.5)
        opp_m = fm & (fx[..., 1] > 0.5)
        own_mx = fh.masked_fill(~own_m.unsqueeze(-1), float("-inf")).max(dim=1).values
        own_mx = torch.where(own_m.any(dim=1, keepdim=True), own_mx, torch.zeros((B, 24), dtype=dt, device=dev))
        opp_mx = fh.masked_fill(~opp_m.unsqueeze(-1), float("-inf")).max(dim=1).values
        opp_mx = torch.where(opp_m.any(dim=1, keepdim=True), opp_mx, torch.zeros((B, 24), dtype=dt, device=dev))
        f_form = torch.cat([own_mx, opp_mx], dim=-1)

        # 6. opp_used: sum/8.0(24)
        if self._fl_has_opp:
            oum = obs["mask"]["opp_used"]
            ouh = _proj12_relu("opp_used", self.fl2_opp)
            f_opp = (ouh * oum.unsqueeze(-1).to(dt)).sum(dim=1) * 0.125
        else:
            f_opp = torch.zeros((B, 24), dtype=dt, device=dev)

        feat = torch.cat([f_gen, f_panel, f_obj, f_hand, f_form, f_opp], dim=-1)
        h1 = F.dropout(F.relu(self.fl2_fc1(feat)), p=mlp_drop, training=self.training)
        h2 = F.dropout(F.relu(self.fl2_fc2(h1)), p=mlp_drop, training=self.training)
        h3 = F.dropout(F.relu(self.fl2_fc3(h2) + h2), p=mlp_drop, training=self.training)
        return self.fl2_out(h3)

    def _state_eval_features(
        self,
        obs: dict[str, dict[str, torch.Tensor]],
        name_dropout: float = 0.0,
    ) -> torch.Tensor:
        """Build shared HP-aware Spatial + 5-chip + folder + reserve-form features for `StateEval`."""
        gen_x = obs["x"]["general"][:, 0].clamp(-5.0, 5.0)
        gen_m = obs["mask"]["general"][:, 0:1].to(gen_x.dtype)
        f_gen = gen_x * gen_m
        B = f_gen.shape[0]
        dev = f_gen.device
        dt = f_gen.dtype

        def _proj12_relu(name: str, lin: nn.Linear) -> torch.Tensor:
            x = obs["x"][name].clamp(-5.0, 5.0)
            pre = lin(x)
            ids = obs["ids"][name]
            if ids.shape[-1] > 0:
                if name_dropout > 0.0 and self.training:
                    keep = (torch.rand(ids.shape[:-1], device=ids.device) >= name_dropout).unsqueeze(-1)
                    ids = ids * keep.to(ids.dtype)
                emb = (self.eval_names(ids) * (ids != 0).unsqueeze(-1)).sum(dim=-2)
                pre = torch.cat([pre[..., :12] + emb, pre[..., 12:]], dim=-1)
            return F.relu(pre)

        # 2. panels: exact 3x6 spatial grid (18*16=288) + mean(16) + max(16) = 320
        pm = obs["mask"]["panels"]
        ph = _proj12_relu("panels", self.eval_panel) * pm.unsqueeze(-1).to(dt)
        p_grid = ph.reshape(B, 18 * 16)
        pmf = pm.unsqueeze(-1).to(dt)
        p_mean = ph.sum(dim=1) / pmf.sum(dim=1).clamp(min=1.0)
        p_mx = ph.masked_fill(~pm.unsqueeze(-1), float("-inf")).max(dim=1).values
        p_mx = torch.where(pm.any(dim=1, keepdim=True), p_mx, torch.zeros_like(p_mx))
        f_panel = torch.cat([p_grid, p_mean, p_mx], dim=-1)

        # 3. objects: mean(48) + max(48) = 96 (HP unmasked!), plus v5 separated own/opp Navi + non-Navi objects (+144)
        om = obs["mask"]["objects"]
        ox = obs["x"]["objects"]
        oh = _proj12_relu("objects", self.eval_obj)
        omf = om.unsqueeze(-1).to(dt)
        o_mean = (oh * omf).sum(dim=1) / omf.sum(dim=1).clamp(min=1.0)
        o_mx = oh.masked_fill(~om.unsqueeze(-1), float("-inf")).max(dim=1).values
        o_mx = torch.where(om.any(dim=1, keepdim=True), o_mx, torch.zeros_like(o_mx))
        f_obj = torch.cat([o_mean, o_mx], dim=-1)
        f_navi_split = None
        own_navi_emb = None
        opp_navi_emb = None
        if self.use_state_eval_v5:
            own_om = om & (ox[..., 11] > 0.5)
            opp_om = om & (ox[..., 12] > 0.5)
            oth_om = om & ~(own_om | opp_om)
            own_navi_emb = oh.masked_fill(~own_om.unsqueeze(-1), float("-inf")).max(dim=1).values
            own_navi_emb = torch.where(own_om.any(dim=1, keepdim=True), own_navi_emb, torch.zeros((B, 48), dtype=dt, device=dev))
            opp_navi_emb = oh.masked_fill(~opp_om.unsqueeze(-1), float("-inf")).max(dim=1).values
            opp_navi_emb = torch.where(opp_om.any(dim=1, keepdim=True), opp_navi_emb, torch.zeros((B, 48), dtype=dt, device=dev))
            oth_obj_emb = oh.masked_fill(~oth_om.unsqueeze(-1), float("-inf")).max(dim=1).values
            oth_obj_emb = torch.where(oth_om.any(dim=1, keepdim=True), oth_obj_emb, torch.zeros((B, 48), dtype=dt, device=dev))
            f_navi_split = torch.cat([own_navi_emb, opp_navi_emb, oth_obj_emb], dim=-1)

        # 4. hand: tok0..tok4 (5*32=160) + sum/5.0(32) + used(32) = 224
        hm = obs["mask"]["hand"]
        hh = _proj12_relu("hand", self.eval_hand) * hm.unsqueeze(-1).to(dt)
        h_sum_raw = hh.sum(dim=1) * 0.2
        um_used = obs["mask"]["used"]
        uh_used = _proj12_relu("used", self.eval_hand) * um_used.unsqueeze(-1).to(dt)

        # 5. forms: separate own_form(24) + enemy_form(24) = 48 (plus optional avail_forms sum/5.0(24))
        fm = obs["mask"]["forms"]
        fx = obs["x"]["forms"]
        fh = _proj12_relu("forms", self.eval_form)
        own_m = fm & (fx[..., 0] > 0.5)
        opp_m = fm & (fx[..., 1] > 0.5)
        own_any = own_m.any(dim=1, keepdim=True)
        opp_any = opp_m.any(dim=1, keepdim=True)
        own_mx = fh.masked_fill(~own_m.unsqueeze(-1), float("-inf")).max(dim=1).values
        own_mx = torch.where(own_any, own_mx, torch.zeros((B, 24), dtype=dt, device=dev))
        opp_mx = fh.masked_fill(~opp_m.unsqueeze(-1), float("-inf")).max(dim=1).values
        opp_mx = torch.where(opp_any, opp_mx, torch.zeros((B, 24), dtype=dt, device=dev))
        avail_any = None
        f_avail = None
        if self.use_state_eval_v2:
            avail_m = fm & (fx[..., 2] > 0.5) & (fx[..., 4] < 0.5)
            avail_any = avail_m.any(dim=1, keepdim=True)
            f_avail = (fh * avail_m.unsqueeze(-1).to(dt)).sum(dim=1) * 0.2

        # StateEval v3/v4/v5: board/status/form/hand-summary (+ v5 undiluted own/opp Navi) FiLM modulation.
        ch = None
        if self.use_state_eval_v3:
            ctx = torch.cat([f_gen, p_mean, p_mx, f_obj, own_mx, opp_mx, h_sum_raw], dim=-1)
            ch = F.relu(self.eval_film_ctx(ctx))
            if self.use_state_eval_v5 and own_navi_emb is not None and opp_navi_emb is not None:
                ch = F.relu(ch + self.eval_film_navi(torch.cat([own_navi_emb, opp_navi_emb], dim=-1)))
            fh_mod = self.eval_film_hand(ch)
            hg = 1.0 + torch.tanh(fh_mod[:, :32])
            hb = fh_mod[:, 32:]
            hh = F.relu(hh * hg.unsqueeze(1) + hb.unsqueeze(1)) * hm.unsqueeze(-1).to(dt)
            uh_used = F.relu(uh_used * hg.unsqueeze(1) + hb.unsqueeze(1)) * um_used.unsqueeze(-1).to(dt)
            ff_mod = self.eval_film_form(ch)
            fg = 1.0 + torch.tanh(ff_mod[:, :24])
            fb = ff_mod[:, 24:]
            own_mx = torch.where(own_any, F.relu(own_mx * fg + fb), torch.zeros_like(own_mx))
            opp_mx = torch.where(opp_any, F.relu(opp_mx * fg + fb), torch.zeros_like(opp_mx))
            if f_avail is not None and avail_any is not None:
                f_avail = torch.where(avail_any, F.relu(f_avail * fg + fb), torch.zeros_like(f_avail))

        h_top5 = hh[:, :5, :].reshape(B, 5 * 32)
        h_sum = hh.sum(dim=1) * 0.2
        f_hand = torch.cat([h_top5, h_sum, uh_used[:, 0, :]], dim=-1)
        f_form = torch.cat([own_mx, opp_mx], dim=-1)

        # 6. opp_used: sum/8.0(24)
        if self._fl_has_opp:
            oum = obs["mask"]["opp_used"]
            ouh = _proj12_relu("opp_used", self.eval_opp)
            f_opp = (ouh * oum.unsqueeze(-1).to(dt)).sum(dim=1) * 0.125
        else:
            f_opp = torch.zeros((B, 24), dtype=dt, device=dev)

        # 7. own_folder: sum/16.0(24) (+ v4 FiLM-modulated max(24) appended at slot 9)
        f_folder_max = None
        if self._se_has_folder:
            dfm = obs["mask"]["own_folder"]
            dfh = _proj12_relu("own_folder", self.eval_folder)
            if self.use_state_eval_v4 and ch is not None:
                fd_mod = self.eval_film_folder(ch)
                dg = 1.0 + torch.tanh(fd_mod[:, :24])
                db = fd_mod[:, 24:]
                dfh = F.relu(dfh * dg.unsqueeze(1) + db.unsqueeze(1))
            f_folder = (dfh * dfm.unsqueeze(-1).to(dt)).sum(dim=1) * 0.0625
            if self.use_state_eval_v4:
                d_mx = dfh.masked_fill(~dfm.unsqueeze(-1), float("-inf")).max(dim=1).values
                f_folder_max = torch.where(dfm.any(dim=1, keepdim=True), d_mx, torch.zeros((B, 24), dtype=dt, device=dev))
        else:
            f_folder = torch.zeros((B, 24), dtype=dt, device=dev)
            if self.use_state_eval_v4:
                f_folder_max = torch.zeros((B, 24), dtype=dt, device=dev)

        parts = [f_gen, f_panel, f_obj, f_hand, f_form, f_opp, f_folder]
        # 8. avail_forms: sum/5.0(24) over unmarked reserve form_list entries (role==2 && marked<0.5)
        if f_avail is not None:
            parts.append(f_avail)
        # 9. v4 folder_max: max(24) over FiLM-modulated own_folder tokens (appended after avail_forms for lossless v3->v4 warm-start!)
        if f_folder_max is not None:
            parts.append(f_folder_max)
        # 10. v5 navi_split: undiluted own_navi(48) + opp_navi(48) + other_obj_max(48) (appended for lossless v4->v5 warm-start!)
        if f_navi_split is not None:
            parts.append(f_navi_split)

        return torch.cat(parts, dim=-1)

    def forward_state_eval(
        self,
        obs: dict[str, dict[str, torch.Tensor]],
        name_dropout: float = 0.0,
        mlp_drop: float = 0.0,
    ) -> torch.Tensor:
        """HP-aware Spatial + 5-chip-order `StateEval` (`eval_*`) -> `[B, 3]` (`[v_screen, v_fight_win, v_fight_cf]`)."""
        feat = self._state_eval_features(obs, name_dropout=name_dropout)
        h1 = F.dropout(F.relu(self.eval_fc1(feat)), p=mlp_drop, training=self.training)
        h2 = F.dropout(F.relu(self.eval_fc2(h1)), p=mlp_drop, training=self.training)
        h3 = F.dropout(F.relu(self.eval_fc3(h2) + h2), p=mlp_drop, training=self.training)
        return self.eval_out(h3)

    def forward_state_eval_lt(
        self,
        obs: dict[str, dict[str, torch.Tensor]],
        name_dropout: float = 0.0,
        mlp_drop: float = 0.0,
        detach_feat: bool = True,
    ) -> torch.Tensor:
        """Decoupled long-term strategic trunk (`eval_lt_*`) -> `[B, 2]` (`[v_lt_screen, v_lt_fight]`)."""
        feat = self._state_eval_features(obs, name_dropout=name_dropout)
        if detach_feat:
            feat = feat.detach()
        l1 = F.dropout(F.relu(self.eval_lt_fc1(feat)), p=mlp_drop, training=self.training)
        l2 = F.dropout(F.relu(self.eval_lt_fc2(l1)), p=mlp_drop, training=self.training)
        return self.eval_lt_out(l2)

    def architecture(self) -> dict[str, Any]:
        m = dataclasses.asdict(self.cfg)
        m["pool_only"] = [name for name in self.cfg.pool_only if name in self.spec.names]
        return {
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
    """Export `model` to `.safetensors` directly readable by `Network::from_safetensors`."""
    tensors = {name: t.detach().to("cpu", dtype=torch.float32).contiguous() for name, t in model.state_dict().items()}
    meta = {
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
        # Keep exact slot positions for pointer set, spatial panels, hand draw order, & single-token sets; pack others tightly!
        keep_pos = s.name in ("slots", "panels", "hand") or s.count == 1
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
