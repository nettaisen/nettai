"""Collect pure neural self-play data and train HP-aware Spatial StateEval + Screen/Fight heads."""

from __future__ import annotations

import argparse
import copy
import json
import math
import time
from pathlib import Path
from typing import Any

import numpy as np
import torch
import torch.nn as nn
import torch.nn.functional as F
from safetensors import safe_open
from safetensors.torch import load_file

from .evaluate import GAMES, agent
from .hybrid_model import (
    DEFAULT_LEVELS,
    HybridModel,
    HybridModelConfig,
    parse_hybrid_spec,
    save_hybrid_weights,
    unpack_csr_batch,
)
from .observations import gatherer


def save_batch_npz(path: Path, batch: dict[str, Any], extra: dict[str, Any] | None = None) -> None:
    arrays: dict[str, Any] = {}
    for k in (
        "phase", "outcome", "hp_delta", "search_value", "opp_action",
        "safe_fight_mask", "game", "shard", "leg_result", "leg_lengths",
        "draw_action", "draw_scale", "draw_logits", "legal_screen", "pi_screen",
    ):
        if k in batch:
            arrays[k] = batch[k]
    for cat in ("x", "ids", "pos", "offsets"):
        for name, arr in batch[cat].items():
            arrays[f"{cat}_{name}"] = arr
    if extra:
        arrays.update(extra)
    tmp = path.with_suffix(".tmp.npz")
    np.savez_compressed(tmp, **arrays)
    tmp.rename(path)


def load_batch_npz(path: Path, spec) -> dict[str, Any]:
    sources = list(dict.fromkeys(s.source for s in spec.sets))
    with np.load(path, allow_pickle=False) as arc:
        batch: dict[str, Any] = {}
        for k in arc.files:
            if not k.startswith(("x_", "ids_", "pos_", "offsets_")):
                batch[k] = arc[k]
        for cat in ("x", "ids", "pos", "offsets"):
            batch[cat] = {name: arc[f"{cat}_{name}"] for name in sources}
        batch["n"] = len(batch["phase"])
    return batch


def merge_npz_batches(batches: list[dict[str, Any]], spec, *, shift_gid_key: str | None = None) -> dict[str, Any]:
    sources = list(dict.fromkeys(s.source for s in spec.sets))
    out: dict[str, Any] = {}
    array_keys = [
        k for k in batches[0]
        if k not in ("x", "ids", "pos", "offsets", "n", "stats", "seed")
        and np.ndim(batches[0][k]) >= 1
    ]
    for k in array_keys:
        if k == shift_gid_key:
            parts = []
            off = 0
            for b in batches:
                arr = b[k].copy()
                if len(arr):
                    if np.issubdtype(arr.dtype, np.floating):
                        _, inv = np.unique(arr, return_inverse=True)
                        arr = (inv + off).astype(arr.dtype)
                        off += int(inv.max()) + 1
                    else:
                        _, inv = np.unique(arr, return_inverse=True)
                        arr = (inv + off).astype(arr.dtype)
                        off += int(inv.max()) + 1
                parts.append(arr)
            out[k] = np.concatenate(parts)
        else:
            out[k] = np.concatenate([b[k] for b in batches])
    for cat in ("x", "ids", "pos"):
        out[cat] = {name: np.concatenate([b[cat][name] for b in batches]) for name in sources}
    out["offsets"] = {}
    for name in sources:
        offs = [b["offsets"][name] for b in batches]
        cum = np.cumsum([0] + [int(o[-1]) for o in offs[:-1]])
        out["offsets"][name] = np.concatenate([offs[0][:1]] + [o[1:] + int(c) for o, c in zip(offs, cum)])
    out["n"] = len(out["phase"])
    return out


def group_indices(group_ids: np.ndarray) -> list[np.ndarray]:
    order = np.argsort(group_ids, kind="stable")
    g_sorted = group_ids[order]
    cuts = np.flatnonzero(np.diff(g_sorted)) + 1
    splits = np.split(order, cuts)
    return [s for s in splits if len(s) >= 2]


def group_ranking_loss(
    preds: torch.Tensor,
    targets: torch.Tensor,
    group_sizes: list[int],
    temp: float = 0.05,
    mse_weight: float = 1.0,
) -> tuple[torch.Tensor, float]:
    """Group-centered ListNet + pairwise logistic ranking + Huber MSE across variable-sized CRN groups."""
    offset = 0
    losses = []
    chosen_advs = []
    for sz in group_sizes:
        p = preds[offset : offset + sz]
        y = targets[offset : offset + sz]
        offset += sz
        y_c = y - y.mean()
        p_c = p - p.mean()
        # 1. Softmax ListNet cross-entropy with temperature-scaled target distribution
        q = F.softmax(y_c / temp, dim=0)
        l_list = -(q * F.log_softmax(p_c / temp, dim=0)).sum()
        # 2. Pairwise logistic margin on clearly separated pairs
        dy = y_c[:, None] - y_c[None, :]
        dp = p_c[:, None] - p_c[None, :]
        pos = dy > 1e-4
        if pos.any():
            w = dy[pos].clamp(max=0.5)
            l_pair = (w * F.softplus(-dp[pos] / temp)).sum() / w.sum().clamp_min(1e-6)
        else:
            l_pair = p.new_zeros(())
        # 3. Centered Huber regression to keep score scale calibrated to HP/win delta
        l_mse = F.smooth_l1_loss(p_c, y_c, beta=0.05)
        losses.append(0.5 * l_list + 0.5 * l_pair + mse_weight * l_mse)
        best_i = int(p.argmax().item())
        chosen_advs.append(float(y_c[best_i].item()))
    return torch.stack(losses).mean(), float(np.mean(chosen_advs))


def eval_group_metrics(model, batch, indices, gids, targets, head_idx, device, use_vhand=False) -> tuple[float, float, float]:
    """Returns (mean_chosen_adv, oracle_adv, top1_acc) over CRN groups."""
    groups = group_indices(gids)
    all_rows = np.concatenate([indices[g] for g in groups])
    preds = np.empty(len(all_rows), dtype=np.float32)
    model.eval()
    with torch.no_grad():
        for s0 in range(0, len(all_rows), 512):
            obs = unpack_csr_batch(batch, all_rows[s0 : s0 + 512], model.spec, device)
            if use_vhand:
                model(obs)
                preds[s0 : s0 + 512] = model._last_v_hand.cpu().numpy()
            else:
                preds[s0 : s0 + 512] = model.forward_state_eval(obs)[:, head_idx].cpu().numpy()
    off = 0
    advs, oracles, hits = [], [], []
    for g in groups:
        sz = len(g)
        p = preds[off : off + sz]
        y = targets[g]
        off += sz
        yc = y - y.mean()
        best_p = int(np.argmax(p))
        best_y = int(np.argmax(yc))
        advs.append(float(yc[best_p]))
        oracles.append(float(yc[best_y]))
        hits.append(1.0 if yc[best_p] >= yc[best_y] - 1e-5 else 0.0)
    return float(np.mean(advs)), float(np.mean(oracles)), float(np.mean(hits))


def eval_win_metrics(model, batch, indices, z_targets, device) -> tuple[float, float]:
    """Returns (bce_loss, accuracy) on held-out self-play fight states."""
    model.eval()
    preds = np.empty(len(indices), dtype=np.float32)
    with torch.no_grad():
        for s0 in range(0, len(indices), 1024):
            obs = unpack_csr_batch(batch, indices[s0 : s0 + 1024], model.spec, device)
            preds[s0 : s0 + 1024] = model.forward_state_eval(obs)[:, 1].cpu().numpy()
    pt = torch.from_numpy(preds)
    zt = torch.from_numpy(z_targets.astype(np.float32))
    bce = float(F.binary_cross_entropy_with_logits(pt, zt).item())
    decisive = (z_targets == 0.0) | (z_targets == 1.0)
    acc = float(((preds[decisive] > 0.0) == (z_targets[decisive] > 0.5)).mean()) if decisive.any() else 0.5
    return bce, acc


def collect_all(args, spec, overrides: dict[str, Any]) -> tuple[list[Path], list[Path], list[Path]]:
    import nettai_gym

    data_dir = args.output / "data"
    data_dir.mkdir(parents=True, exist_ok=True)
    cf_pool = nettai_gym.HybridPool(GAMES, threads=args.threads, max_fight_ticks=6000)
    sp_pool = nettai_gym.HybridPool(GAMES, threads=args.threads, max_fight_ticks=72000)

    learner_greedy = agent(args.base, **overrides)
    learner_explore = agent(args.base, greedy=False, temperature=0.65, **overrides)
    league_agents = [learner_greedy] + [agent(p, **overrides) for p in args.league] + [
        agent(args.base, greedy=False, temperature=0.85, prior=0.02, **overrides)
    ]

    # 1. Screen CF shards (last shard strictly validation)
    scr_paths = [data_dir / f"screen_cf_{i}.npz" for i in range(args.screen_shards)]
    for i, p in enumerate(scr_paths):
        if p.exists():
            print(f"[reuse] {p}", flush=True)
            continue
        t0 = time.monotonic()
        opp = league_agents[i % len(league_agents)]
        sd = args.seed + 1000 + i * 97
        b = cf_pool.collect_screen_cf(args.screen_rounds, learner_greedy, opp, seed=sd, max_candidates=6, rollout_ticks=1080, cf_temp=0.06)
        save_batch_npz(p, b, {"seed": np.int64(sd)})
        print(f"[screen_cf {i}] {args.screen_rounds}r -> {b['n']:,} rows ({b['stats']['screen_decisions']:,} screens) in {time.monotonic()-t0:.1f}s", flush=True)

    # 2. Fight CF shards (last shard strictly validation)
    fcf_paths = [data_dir / f"fight_cf_{i}.npz" for i in range(args.fight_cf_shards)]
    for i, p in enumerate(fcf_paths):
        if p.exists():
            print(f"[reuse] {p}", flush=True)
            continue
        t0 = time.monotonic()
        opp = league_agents[i % len(league_agents)]
        sd = args.seed + 2000 + i * 101
        b = cf_pool.collect_fight_cf(args.fight_cf_rounds, learner_greedy, opp, seed=sd, sample_every=64, leaf_horizon=52, rollout_ticks=420)
        save_batch_npz(p, b, {"seed": np.int64(sd)})
        print(f"[fight_cf {i}] {args.fight_cf_rounds}r -> {b['n']:,} rows ({b['stats']['fight_decisions']:,} groups) in {time.monotonic()-t0:.1f}s", flush=True)

    # 3. Full-game self-play shards (mix independent + mirror builds, last shard strictly validation)
    sp_paths = [data_dir / f"selfplay_{i}.npz" for i in range(args.sp_shards)]
    for i, p in enumerate(sp_paths):
        if p.exists():
            print(f"[reuse] {p}", flush=True)
            continue
        t0 = time.monotonic()
        sd = args.seed + 3000 + i * 131
        mirror = (i % 2 == 1)
        b = sp_pool.collect_paired_selfplay(
            args.sp_deals,
            learner_explore,
            league_agents[0],
            extra_opponents=league_agents[1:],
            seed=sd,
            retries=3,
            delay=(8, 8),
            k=4,
            fight_sample_rate=0.35,
            judged_cost=0.0,
            mirror=mirror,
        )
        save_batch_npz(p, b, {"seed": np.int64(sd)})
        print(f"[selfplay {i}] {args.sp_deals} deals (mirror={mirror}) -> {b['n']:,} rows ({b['stats']['completed']} games) in {time.monotonic()-t0:.1f}s", flush=True)

    return scr_paths, fcf_paths, sp_paths


def main() -> None:
    import nettai_gym

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--league", nargs="*", type=Path, default=[])
    parser.add_argument("--overrides", type=str, default="{}", help="JSON dict of search overrides")
    parser.add_argument("--threads", type=int, default=96)
    parser.add_argument("--seed", type=int, default=410000)
    parser.add_argument("--screen-shards", type=int, default=4)
    parser.add_argument("--screen-rounds", type=int, default=280)
    parser.add_argument("--fight-cf-shards", type=int, default=4)
    parser.add_argument("--fight-cf-rounds", type=int, default=280)
    parser.add_argument("--sp-shards", type=int, default=4)
    parser.add_argument("--sp-deals", type=int, default=160)
    parser.add_argument("--epochs", type=int, default=16)
    parser.add_argument("--train-vhand", action="store_true", help="also train Transformer v_hand & screen head on screen_cf")
    parser.add_argument("--skip-collect", action="store_true")
    args = parser.parse_args()

    args.output.mkdir(parents=True, exist_ok=True)
    overrides = json.loads(args.overrides)
    spec = parse_hybrid_spec(nettai_gym.hybrid_spec())
    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    torch.manual_seed(args.seed)
    np.random.seed(args.seed)

    if args.skip_collect:
        data_dir = args.output / "data"
        scr_paths = sorted(data_dir.glob("screen_cf_*.npz"))
        fcf_paths = sorted(data_dir.glob("fight_cf_*.npz"))
        sp_paths = sorted(data_dir.glob("selfplay_*.npz"))
    else:
        scr_paths, fcf_paths, sp_paths = collect_all(args, spec, overrides)

    print("Loading datasets...", flush=True)
    scr_train = merge_npz_batches([load_batch_npz(p, spec) for p in scr_paths[:-1]], spec, shift_gid_key="search_value")
    scr_val = load_batch_npz(scr_paths[-1], spec)

    fcf_train = merge_npz_batches([load_batch_npz(p, spec) for p in fcf_paths[:-1]], spec, shift_gid_key="safe_fight_mask")
    fcf_val = load_batch_npz(fcf_paths[-1], spec)

    sp_train = merge_npz_batches([load_batch_npz(p, spec) for p in sp_paths[:-1]], spec)
    sp_val = load_batch_npz(sp_paths[-1], spec)

    # Extract index sets
    scr_tr_idx = np.flatnonzero(scr_train["phase"] == 1)
    scr_tr_gids = scr_train["search_value"][scr_tr_idx]
    scr_tr_y = scr_train["outcome"][scr_tr_idx].astype(np.float32)
    scr_tr_groups = group_indices(scr_tr_gids)

    scr_va_idx = np.flatnonzero(scr_val["phase"] == 1)
    scr_va_gids = scr_val["search_value"][scr_va_idx]
    scr_va_y = scr_val["outcome"][scr_va_idx].astype(np.float32)

    fcf_tr_idx = np.flatnonzero(fcf_train["phase"] == 1)
    fcf_tr_gids = fcf_train["safe_fight_mask"][fcf_tr_idx]
    fcf_tr_y = fcf_train["hp_delta"][fcf_tr_idx].astype(np.float32)
    fcf_tr_groups = group_indices(fcf_tr_gids)

    fcf_va_idx = np.flatnonzero(fcf_val["phase"] == 1)
    fcf_va_gids = fcf_val["safe_fight_mask"][fcf_va_idx]
    fcf_va_y = fcf_val["hp_delta"][fcf_va_idx].astype(np.float32)

    sp_tr_idx = np.flatnonzero(sp_train["phase"] == 1)
    sp_tr_z = (0.5 * (sp_train["leg_result"][sp_tr_idx] + 1.0)).astype(np.float32)

    sp_va_idx = np.flatnonzero(sp_val["phase"] == 1)
    sp_va_z = (0.5 * (sp_val["leg_result"][sp_va_idx] + 1.0)).astype(np.float32)

    print(
        f"Data summary: screen_cf train={len(scr_tr_groups):,} groups ({len(scr_tr_idx):,} hands), val={len(group_indices(scr_va_gids)):,} groups | "
        f"fight_cf train={len(fcf_tr_groups):,} groups ({len(fcf_tr_idx):,} leaves), val={len(group_indices(fcf_va_gids)):,} groups | "
        f"selfplay train={len(sp_tr_idx):,} fight states, val={len(sp_va_idx):,}",
        flush=True,
    )

    # Build model with StateEval (`eval_*`), copying all Transformer weights from `base`
    with safe_open(args.base, framework="pt") as f:
        meta = f.metadata()
    base_state = load_file(args.base)
    cfg = HybridModelConfig(**json.loads(meta["architecture"])["model"])
    model = HybridModel(spec, cfg, use_state_eval=True).to(device)
    # Copy all matching non-fl_* tensors from base
    own = model.state_dict()
    copied = 0
    for k, v in base_state.items():
        if k in own and own[k].shape == v.shape:
            own[k].copy_(v)
            copied += 1
    print(f"Loaded {copied} Transformer tensors from {args.base}; initialized fresh StateEval (eval_*).", flush=True)

    # Train StateEval (`eval_*`) parameters only
    se_params = [p for n, p in model.named_parameters() if n.startswith("eval_")]
    for n, p in model.named_parameters():
        p.requires_grad_(n.startswith("eval_"))
    print(f"StateEval trainable parameters: {sum(p.numel() for p in se_params):,}", flush=True)

    # Pre-cache GPU gatherers for ultra-fast training!
    g_scr = gatherer(scr_train, spec, device)
    g_fcf = gatherer(fcf_train, spec, device)
    g_sp = gatherer(sp_train, spec, device)

    opt = torch.optim.AdamW(se_params, lr=1.2e-3, weight_decay=2e-3)
    steps_per_epoch = max(len(scr_tr_groups) // 48, len(fcf_tr_groups) // 64, 200)
    sched = torch.optim.lr_scheduler.CosineAnnealingLR(opt, T_max=args.epochs * steps_per_epoch, eta_min=5e-5)

    rng = np.random.default_rng(args.seed + 7)
    best_score = -1e9
    best_se_state = None

    for ep in range(1, args.epochs + 1):
        t0 = time.monotonic()
        model.train()
        scr_perm = rng.permutation(len(scr_tr_groups))
        fcf_perm = rng.permutation(len(fcf_tr_groups))
        sp_perm = rng.permutation(len(sp_tr_idx))
        l_scr_sum = l_fcf_sum = l_win_sum = 0.0

        for step in range(steps_per_epoch):
            opt.zero_grad(set_to_none=True)

            # 1. Screen CF batch (48 groups)
            sg_ids = scr_perm[(step * 48) % len(scr_tr_groups) : (step * 48) % len(scr_tr_groups) + 48]
            if len(sg_ids) < 16:
                sg_ids = rng.choice(len(scr_tr_groups), 48, replace=False)
            sg_list = [scr_tr_groups[j] for j in sg_ids]
            s_rows = np.concatenate([scr_tr_idx[g] for g in sg_list])
            s_y = torch.from_numpy(np.concatenate([scr_tr_y[g] for g in sg_list])).to(device)
            s_out = model.forward_state_eval(g_scr(s_rows), name_dropout=0.25, mlp_drop=0.10)[:, 0]
            loss_scr, _ = group_ranking_loss(s_out, s_y, [len(g) for g in sg_list], temp=0.05, mse_weight=1.0)

            # 2. Fight CF batch (64 groups)
            fg_ids = fcf_perm[(step * 64) % len(fcf_tr_groups) : (step * 64) % len(fcf_tr_groups) + 64]
            if len(fg_ids) < 16:
                fg_ids = rng.choice(len(fcf_tr_groups), 64, replace=False)
            fg_list = [fcf_tr_groups[j] for j in fg_ids]
            f_rows = np.concatenate([fcf_tr_idx[g] for g in fg_list])
            f_y = torch.from_numpy(np.concatenate([fcf_tr_y[g] for g in fg_list])).to(device)
            f_out = model.forward_state_eval(g_fcf(f_rows), name_dropout=0.25, mlp_drop=0.10)[:, 2]
            loss_fcf, _ = group_ranking_loss(f_out, f_y, [len(g) for g in fg_list], temp=0.06, mse_weight=1.0)

            # 3. Full-game Win-Probability BCE batch (512 fight states)
            w_off = (step * 512) % max(1, len(sp_tr_idx) - 512)
            w_sel = sp_perm[w_off : w_off + 512]
            w_rows = sp_tr_idx[w_sel]
            w_z = torch.from_numpy(sp_tr_z[w_sel]).to(device)
            w_logit = model.forward_state_eval(g_sp(w_rows), name_dropout=0.25, mlp_drop=0.10)[:, 1]
            loss_win = F.binary_cross_entropy_with_logits(w_logit, w_z)

            loss = 1.2 * loss_scr + 1.0 * loss_fcf + 0.8 * loss_win
            loss.backward()
            nn.utils.clip_grad_norm_(se_params, 2.0)
            opt.step()
            sched.step()
            l_scr_sum += float(loss_scr.item())
            l_fcf_sum += float(loss_fcf.item())
            l_win_sum += float(loss_win.item())

        va_scr_adv, va_scr_ora, va_scr_top1 = eval_group_metrics(model, scr_val, scr_va_idx, scr_va_gids, scr_va_y, 0, device)
        va_fcf_adv, va_fcf_ora, va_fcf_top1 = eval_group_metrics(model, fcf_val, fcf_va_idx, fcf_va_gids, fcf_va_y, 2, device)
        va_bce, va_acc = eval_win_metrics(model, sp_val, sp_va_idx, sp_va_z, device)
        # Composite normalized validation score
        score = (va_scr_adv / max(va_scr_ora, 1e-4)) + (va_fcf_adv / max(va_fcf_ora, 1e-4)) + (0.693 - va_bce)
        mark = ""
        if score > best_score:
            best_score = score
            best_se_state = {n: p.detach().cpu().clone() for n, p in model.state_dict().items() if n.startswith("eval_")}
            mark = " *BEST*"
        print(
            f"[Ep {ep:2d}/{args.epochs} {time.monotonic()-t0:4.1f}s] "
            f"loss(scr={l_scr_sum/steps_per_epoch:.4f} fcf={l_fcf_sum/steps_per_epoch:.4f} win={l_win_sum/steps_per_epoch:.4f}) | "
            f"VAL scr_adv={va_scr_adv:+.5f}/{va_scr_ora:.5f}(top1={100*va_scr_top1:.1f}%) "
            f"fcf_adv={va_fcf_adv:+.5f}/{va_fcf_ora:.5f}(top1={100*va_fcf_top1:.1f}%) "
            f"win_bce={va_bce:.4f}(acc={100*va_acc:.1f}%){mark}",
            flush=True,
        )

    assert best_se_state is not None
    with torch.no_grad():
        st = model.state_dict()
        for k, v in best_se_state.items():
            st[k].copy_(v.to(device))

    # Calibrate StateEval screen head scale (output 0) cleanly to match screen_prior scale (~0.06 std)
    model.eval()
    with torch.no_grad():
        sample_scr = scr_tr_idx[: min(4096, len(scr_tr_idx))]
        p_scr = model.forward_state_eval(unpack_csr_batch(scr_train, sample_scr, spec, device))[:, 0]
        scr_std = float(p_scr.std().item())
        scr_mean = float(p_scr.mean().item())
        if scr_std > 1e-5:
            scale_s = 0.06 / scr_std
            model.eval_out.weight[0].mul_(scale_s)
            model.eval_out.bias[0].sub_(scr_mean).mul_(scale_s)
        sample_fcf = fcf_tr_idx[: min(4096, len(fcf_tr_idx))]
        p_fcf = model.forward_state_eval(unpack_csr_batch(fcf_train, sample_fcf, spec, device))[:, 2]
        print(f"Calibrated StateEval: screen_std_raw={scr_std:.4f}->0.0600 | fight_cf_std={float(p_fcf.std().item()):.4f}", flush=True)

    # Optionally fine-tune Transformer v_hand + screen policy on screen_cf
    if args.train_vhand:
        print("\n=== Fine-tuning Transformer v_hand + screen policy on screen_cf ===", flush=True)
        vh_params = []
        for n, p in model.named_parameters():
            if n.startswith(("vhand", "entry", "ptr")):
                p.requires_grad_(True)
                vh_params.append(p)
            else:
                p.requires_grad_(False)
        opt_v = torch.optim.AdamW(vh_params, lr=5e-4, weight_decay=1e-3)
        scr_pol_idx = np.flatnonzero((scr_train["phase"] == 2) | (scr_train["phase"] == 3))
        scr_pol_pi = scr_train["pi_screen"][scr_pol_idx].astype(np.float32)
        scr_pol_leg = scr_train["legal_screen"][scr_pol_idx].astype(np.bool_)
        scr_pol_w = np.clip(scr_train["outcome"][scr_pol_idx].astype(np.float32) / 0.05, 0.25, 3.0)
        best_vh = -1e9
        best_vh_state = None
        for ep in range(1, 9):
            t0 = time.monotonic()
            model.train()
            sp_g = rng.permutation(len(scr_tr_groups))
            pp = rng.permutation(len(scr_pol_idx))
            n_st = max(len(scr_tr_groups) // 32, 100)
            for st_i in range(n_st):
                opt_v.zero_grad(set_to_none=True)
                sg_ids = sp_g[(st_i * 32) % len(scr_tr_groups) : (st_i * 32) % len(scr_tr_groups) + 32]
                if len(sg_ids) < 8:
                    sg_ids = rng.choice(len(scr_tr_groups), 32, replace=False)
                sg_list = [scr_tr_groups[j] for j in sg_ids]
                s_rows = np.concatenate([scr_tr_idx[g] for g in sg_list])
                s_y = torch.from_numpy(np.concatenate([scr_tr_y[g] for g in sg_list])).to(device)
                model(g_scr(s_rows), name_dropout=0.20)
                l_vh, _ = group_ranking_loss(model._last_v_hand, s_y, [len(g) for g in sg_list], temp=0.05, mse_weight=1.0)
                loss = l_vh
                if len(scr_pol_idx) >= 128:
                    po = (st_i * 128) % max(1, len(scr_pol_idx) - 128)
                    psel = pp[po : po + 128]
                    _, _, _, _, scr_logits = model(g_scr(scr_pol_idx[psel]), name_dropout=0.20)
                    leg_t = torch.from_numpy(scr_pol_leg[psel]).to(device)
                    pi_t = torch.from_numpy(scr_pol_pi[psel]).to(device)
                    wt_t = torch.from_numpy(scr_pol_w[psel]).to(device)
                    lp = F.log_softmax(scr_logits.masked_fill(~leg_t, -1e9), dim=-1)
                    l_pol = (-(pi_t * lp.masked_fill(~leg_t, 0.0)).sum(-1) * wt_t).mean()
                    loss = loss + 0.30 * l_pol
                loss.backward()
                nn.utils.clip_grad_norm_(vh_params, 1.0)
                opt_v.step()
            va_adv, va_ora, va_t1 = eval_group_metrics(model, scr_val, scr_va_idx, scr_va_gids, scr_va_y, 0, device, use_vhand=True)
            mark = ""
            if va_adv > best_vh:
                best_vh = va_adv
                best_vh_state = {k: v.detach().cpu().clone() for k, v in model.state_dict().items()}
                mark = " *BEST*"
            print(f"[v_hand Ep {ep}/8 {time.monotonic()-t0:.1f}s] VAL v_hand_adv={va_adv:+.5f}/{va_ora:.5f}(top1={100*va_t1:.1f}%){mark}", flush=True)
        if best_vh_state is not None:
            model.load_state_dict({k: v.to(device) for k, v in best_vh_state.items()})

    # Export checkpoint with updated levels metadata
    levels = json.loads(meta["levels"])
    levels["hard"].update(overrides)
    levels["hard"].setdefault("eval_win_weight", 0.30)
    levels["hard"].setdefault("leaf_v_weight", 0.60)
    levels["hard"].setdefault("leaf_v_clamp", 1.50)
    out_path = args.output / "state_eval.safetensors"
    save_hybrid_weights(model.cpu(), out_path, levels=levels)
    print(f"Saved trained StateEval model to {out_path}", flush=True)


if __name__ == "__main__":
    main()
