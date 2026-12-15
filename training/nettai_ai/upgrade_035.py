"""Losslessly upgrade a 0.35 (18eba7b7b72681da) checkpoint to own_bugs + own_folder (be5f81b6b538a7d5).

1. Appends 16 zero-weight columns for `general.own_bugs` (NaviCust/Patch Card bugs + emotion_window.glitch)
   to `enc.general` and inserts 16 zero-weight columns at index 101 of `fl_fc1` / `fl2_fc1` / `eval_fc1`.
2. Adds the `own_folder` (`count=16, width=42, ids=2`) pool_only token set to `enc.own_folder.*` and
   appends `eval_folder` (24 dims) to `StateEval` when `eval_fc1.weight` is present.
3. With `--suppress-folder` (for fixed reference checkpoints like `0.35-r1`), solves `enc.own_folder.type_emb`
   so `pool_score(ln_f(t))` is strongly negative and `own_folder` receives ~0 softmax pool weight.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path

import torch
import torch.nn.functional as F
from safetensors import safe_open
from safetensors.torch import load_file, save_file

OLD_HASH = "18eba7b7b72681da"
NEW_HASH = "be5f81b6b538a7d5"
OLD_GEN_WIDTH = 101
EXTRA_BUG_COLS = 16
OWN_FOLDER_COUNT = 16
OWN_FOLDER_WIDTH = 42
OWN_FOLDER_IDS = 2
STATE_EVAL_FOLDER_DIM = 24


def _suppress_type_emb(tensors: dict[str, torch.Tensor], d: int) -> torch.Tensor:
    """Choose a constant token vector whose LayerNorm output gets strongly negative pool_score on all pool heads."""
    ln_w = tensors["ln_f.weight"].float()
    ln_b = tensors["ln_f.bias"].float()
    ps_w = tensors["pool_score.weight"].float()  # [P, d]
    # Optimize a unit-scale vector v in R^d to minimize max_p pool_score(ln_f(v))_p.
    v = torch.zeros(d, dtype=torch.float32, requires_grad=True)
    with torch.no_grad():
        mean_dir = -(ps_w * ln_w).mean(dim=0)
        mean_dir = mean_dir - mean_dir.mean()
        v.copy_(mean_dir / mean_dir.norm().clamp_min(1e-6))
    opt = torch.optim.Adam([v], lr=0.2)
    for _ in range(150):
        opt.zero_grad()
        y = F.layer_norm(v, (d,), ln_w, ln_b, 1e-5)
        scores = ps_w @ y
        loss = torch.logsumexp(scores, dim=0)
        loss.backward()
        opt.step()
    return v.detach()


def upgrade(src: Path, dst: Path, *, overwrite: bool = False, suppress_folder: bool = False) -> None:
    if dst.exists() and not overwrite:
        raise FileExistsError(dst)
    with safe_open(src, framework="pt") as f:
        meta = dict(f.metadata() or {})
    arch = json.loads(meta["architecture"])
    spec = arch["spec"]
    model_cfg = arch["model"]
    if meta.get("spec_hash") != OLD_HASH or spec.get("hash") != OLD_HASH:
        raise ValueError(f"expected {OLD_HASH}, got meta={meta.get('spec_hash')} spec={spec.get('hash')}")
    tensors = load_file(src)
    sets = {s["name"]: s for s in spec["sets"]}
    if sets["general"]["width"] != OLD_GEN_WIDTH:
        raise ValueError(f"unexpected general width {sets['general']['width']}")

    # 1. Pad `general` (+16 own_bugs columns)
    for suffix in ("fc1.weight", "norm_mean", "norm_inv_std"):
        k = f"enc.general.{suffix}"
        t = tensors[k]
        if t.size(-1) != OLD_GEN_WIDTH:
            raise ValueError(f"unexpected width for {k}: {t.shape}")
        fill = 1.0 if suffix == "norm_inv_std" else 0.0
        pad = torch.full((*t.shape[:-1], EXTRA_BUG_COLS), fill, dtype=t.dtype)
        tensors[k] = torch.cat((t, pad), dim=-1)

    for leaf_k in ("fl_fc1.weight", "fl2_fc1.weight", "eval_fc1.weight"):
        if leaf_k in tensors:
            t = tensors[leaf_k]
            pad = torch.zeros((*t.shape[:-1], EXTRA_BUG_COLS), dtype=t.dtype)
            tensors[leaf_k] = torch.cat((t[..., :OLD_GEN_WIDTH], pad, t[..., OLD_GEN_WIDTH:]), dim=-1)

    sets["general"]["width"] = OLD_GEN_WIDTH + EXTRA_BUG_COLS

    # 2. Add `own_folder` pool_only set encoder + optional StateEval `eval_folder`
    d = int(model_cfg["d"])
    th = int(model_cfg["token_hidden"])
    dt = tensors["enc.general.fc1.weight"].dtype
    if suppress_folder:
        tensors["enc.own_folder.fc1.weight"] = torch.zeros((th, OWN_FOLDER_WIDTH), dtype=dt)
        tensors["enc.own_folder.fc1.bias"] = torch.zeros((th,), dtype=dt)
        tensors["enc.own_folder.fc2.weight"] = torch.zeros((d, th), dtype=dt)
        tensors["enc.own_folder.fc2.bias"] = torch.zeros((d,), dtype=dt)
        tensors["enc.own_folder.type_emb"] = _suppress_type_emb(tensors, d).to(dt)
    else:
        g = torch.Generator().manual_seed(35001)
        tensors["enc.own_folder.fc1.weight"] = torch.randn((th, OWN_FOLDER_WIDTH), generator=g, dtype=dt) * 0.05
        tensors["enc.own_folder.fc1.bias"] = torch.zeros((th,), dtype=dt)
        tensors["enc.own_folder.fc2.weight"] = torch.zeros((d, th), dtype=dt)
        tensors["enc.own_folder.fc2.bias"] = torch.zeros((d,), dtype=dt)
        tensors["enc.own_folder.type_emb"] = torch.zeros((d,), dtype=dt)
    tensors["enc.own_folder.norm_mean"] = torch.zeros((OWN_FOLDER_WIDTH,), dtype=dt)
    tensors["enc.own_folder.norm_inv_std"] = torch.ones((OWN_FOLDER_WIDTH,), dtype=dt)

    if "eval_fc1.weight" in tensors:
        tensors["eval_folder.weight"] = torch.zeros((STATE_EVAL_FOLDER_DIM, OWN_FOLDER_WIDTH), dtype=dt)
        tensors["eval_folder.bias"] = torch.zeros((STATE_EVAL_FOLDER_DIM,), dtype=dt)
        t = tensors["eval_fc1.weight"]
        pad = torch.zeros((*t.shape[:-1], STATE_EVAL_FOLDER_DIM), dtype=dt)
        tensors["eval_fc1.weight"] = torch.cat((t, pad), dim=-1)

    if "own_folder" not in sets:
        spec["sets"].append(
            {"name": "own_folder", "count": OWN_FOLDER_COUNT, "width": OWN_FOLDER_WIDTH, "ids": OWN_FOLDER_IDS}
        )
    pool_only = list(model_cfg.get("pool_only", ["rules"]))
    if "own_folder" not in pool_only:
        pool_only.append("own_folder")
    model_cfg["pool_only"] = pool_only

    spec["hash"] = meta["spec_hash"] = NEW_HASH
    meta["architecture"] = json.dumps(arch, separators=(",", ":"))
    dst.parent.mkdir(parents=True, exist_ok=True)
    save_file(tensors, dst, metadata=meta)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("src", type=Path)
    parser.add_argument("dst", type=Path)
    parser.add_argument("--overwrite", action="store_true")
    parser.add_argument("--suppress-folder", action="store_true", help="Suppress own_folder pool weight (for fixed 0.35-r1 ref)")
    args = parser.parse_args()
    upgrade(args.src, args.dst, overwrite=args.overwrite, suppress_folder=args.suppress_folder)
    print(f"Upgraded {args.src} -> {args.dst} ({OLD_HASH} -> {NEW_HASH}, suppress_folder={args.suppress_folder})")


if __name__ == "__main__":
    main()
