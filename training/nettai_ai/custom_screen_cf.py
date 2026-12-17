"""Fit the screen row of FastLeaf on paired, same-RNG self-play hands.

Each dataset is a separate seed. Reserve the last one for validation so even
different screens from the same round cannot cross the split.
"""

from __future__ import annotations

import argparse
from pathlib import Path

import numpy as np
import torch
from safetensors.torch import save_file

from .evaluate import GAMES, agent
from .hybrid_model import parse_hybrid_spec, unpack_csr_batch
from .paired_grpo import load_policy


def collect(pool, path, weights, seed, rounds):
    """Collect only from neural self-play. Preserve seed boundaries on disk."""
    policy = agent(weights)
    batch = pool.collect_custom_screen_cf(rounds, policy, policy, seed, 6, 720, 0.08)
    arrays = {k: batch[k] for k in ("phase", "outcome", "search_value")}
    for key in ("x", "ids", "pos", "offsets"):
        for name, arr in batch[key].items():
            arrays[f"{key}_{name}"] = arr
    np.savez_compressed(path, **arrays, seed=seed)


def features(model, batch, device):
    indices = np.flatnonzero(batch["phase"] == 1)
    if not len(indices):
        raise ValueError("no paired hands")
    blocks = []
    with torch.no_grad():
        for at in range(0, len(indices), 512):
            obs = unpack_csr_batch(batch, indices[at:at + 512], model.spec, device)
            hidden = model.fast_leaf_hidden(obs)
            blocks.append(hidden.cpu().numpy())
    x = np.concatenate(blocks).astype(np.float64)
    group = np.unique(batch["search_value"][indices], return_inverse=True)[1]
    y = batch["outcome"][indices].astype(np.float64)
    return x, y, group


def center(x, group):
    counts = np.bincount(group)
    if counts.min() < 2:
        raise ValueError("each screen needs at least two different hands")
    sums = np.zeros((len(counts), x.shape[1]), dtype=np.float64)
    np.add.at(sums, group, x)
    return x - (sums / counts[:, None])[group]


def fit(train, initial, ridge):
    """Regularized least squares around the incumbent, giving each screen equal weight."""
    x, y, group = train
    design = center(x, group)
    weights = 1 / np.bincount(group)[group]
    gram = (design.T * weights) @ design
    rhs = design.T @ (weights * (y - design @ initial))
    w = initial + np.linalg.solve(gram + ridge * np.eye(len(initial)), rhs)
    pred = x @ w
    std = pred.std()
    if not np.isfinite(std) or std < 1e-9:
        raise ValueError("degenerate screen predictions")
    scale = 0.059 / std
    return scale * w, -scale * pred.mean()


def metrics(data, w):
    x, y, group = data
    scores = x @ w
    order = np.lexsort((-scores, group))
    best = order[np.r_[True, np.diff(group[order]) != 0]]
    print(f"{len(best)} screens, mean chosen advantage {y[best].mean():+.5f}")
    return y[best].mean()


def read_shard(path, model, device):
    with np.load(path, allow_pickle=False) as archive:
        batch = {key: archive[key] for key in ("phase", "search_value", "outcome")}
        for key in ("x", "ids", "pos", "offsets"):
            batch[key] = {name: archive[f"{key}_{name}"] for name in dict.fromkeys(s.source for s in model.spec.sets)}
    return features(model, batch, device)


def check_seeds(paths):
    seeds = set()
    for path in paths:
        with np.load(path, allow_pickle=False) as archive:
            seed = int(archive["seed"])
        if seed in seeds:
            raise ValueError(f"duplicate self-play seed {seed} in {path}")
        seeds.add(seed)


def merge(shards):
    groups = []
    offset = 0
    for _, _, group in shards:
        groups.append(group + offset)
        offset += group.max() + 1
    return np.concatenate([s[0] for s in shards]), np.concatenate([s[1] for s in shards]), np.concatenate(groups)


def main():
    import nettai_gym

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("shards", type=Path, nargs="+", help="last shard is validation only")
    parser.add_argument("--collect", type=int, metavar="SEED", help="collect fresh shards starting at this seed")
    parser.add_argument("--threads", type=int, default=8)
    args = parser.parse_args()
    paths = args.shards
    if len({p.resolve() for p in paths}) != len(paths) or len(args.shards) < 2:
        parser.error("provide at least two distinct shards per dataset")
    if args.output.exists():
        parser.error("output already exists")
    spec = parse_hybrid_spec(nettai_gym.hybrid_spec())
    if spec.hash != "18eba7b7b72681da":
        raise ValueError("expected 0.35 observations")
    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    model, meta = load_policy(args.base, spec, device)
    state = {k: v.detach().cpu().clone() for k, v in model.state_dict().items()}
    if args.collect is not None:
        if any(p.exists() or p.suffix != ".npz" for p in paths):
            parser.error("collect needs new .npz paths")
        pool = nettai_gym.HybridPool(GAMES, threads=args.threads)
        for i, path in enumerate(paths):
            collect(pool, path, args.base, args.collect + i, 96)
    check_seeds(paths)
    *shards, val = [read_shard(p, model, device) for p in paths]
    train = merge(shards)
    initial = state["fl_out.weight"][0].numpy().astype(np.float64)
    print("Incumbent on train and validation")
    metrics(train, initial)
    baseline = metrics(val, initial)
    # Select regularization by leave-one-shard-out on the training split alone.
    ridge = 30.
    if len(shards) >= 2:
        def gain(r):
            print(f"CV ridge={r}")
            return np.mean([metrics(part, fit(merge(shards[:i] + shards[i + 1:]), initial, r)[0])
                            for i, part in enumerate(shards)])
        ridge = max((3., 30., 300.), key=gain)
    w, bias = fit(train, initial, ridge)
    print(f"Candidate ridge={ridge}, validation")
    if not metrics(val, w) > baseline:
        raise SystemExit("screen choices did not improve on the held-out self-play seed")
    print(f"Screen train std={(train[0] @ w).std():.6f}, mean={(train[0] @ w + bias).mean():.6f}")
    state["fl_out.weight"][0].copy_(torch.tensor(w))
    state["fl_out.bias"][0] = float(bias)
    save_file(state, args.output, metadata=meta)


if __name__ == "__main__":
    main()
