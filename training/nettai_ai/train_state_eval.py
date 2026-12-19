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
        "draw_action", "draw_scale", "draw_logits", "legal_screen", "pi_screen", "pi_fight",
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


def eval_group_metrics(model, g_fn, indices, gids, targets, head_idx, mode: str = "state_eval") -> tuple[float, float, float]:
    """Returns (mean_chosen_adv, oracle_adv, top1_acc) over CRN groups."""
    groups = group_indices(gids)
    all_rows = np.concatenate([indices[g] for g in groups])
    preds = np.empty(len(all_rows), dtype=np.float32)
    model.eval()
    with torch.no_grad():
        for s0 in range(0, len(all_rows), 1024):
            obs = g_fn(all_rows[s0 : s0 + 1024])
            if mode == "vhand":
                model(obs)
                preds[s0 : s0 + 1024] = model._last_v_hand.cpu().numpy()
            elif mode == "fast_leaf":
                preds[s0 : s0 + 1024] = model.forward_fast_leaf(obs)[:, head_idx].cpu().numpy()
            else:
                preds[s0 : s0 + 1024] = model.forward_state_eval(obs)[:, head_idx].cpu().numpy()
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


def eval_win_metrics(model, g_fn, indices, z_targets, *, lt_col: int | None = None) -> tuple[float, float]:
    """Returns (bce_loss, accuracy) on held-out self-play states."""
    model.eval()
    preds = np.empty(len(indices), dtype=np.float32)
    with torch.no_grad():
        for s0 in range(0, len(indices), 2048):
            obs = g_fn(indices[s0 : s0 + 2048])
            if lt_col is not None:
                preds[s0 : s0 + 2048] = model.forward_state_eval_lt(obs)[:, lt_col].cpu().numpy()
            else:
                preds[s0 : s0 + 2048] = model.forward_state_eval(obs)[:, 1].cpu().numpy()
    pt = torch.from_numpy(preds)
    zt = torch.from_numpy(z_targets.astype(np.float32))
    bce = float(F.binary_cross_entropy_with_logits(pt, zt).item())
    decisive = (z_targets == 0.0) | (z_targets == 1.0)
    acc = float(((preds[decisive] > 0.0) == (z_targets[decisive] > 0.5)).mean()) if decisive.any() else 0.5
    return bce, acc


def turn_start_fight_indices(batch: dict[str, Any]) -> np.ndarray:
    """First `phase == 1` row after each custom screen (`phase == 2`) or leg start."""
    ph = batch["phase"]
    out: list[int] = []
    pos = 0
    for ln in batch["leg_lengths"].astype(np.int64):
        end = min(pos + int(ln), len(ph))
        want = True
        for i in range(pos, end):
            if ph[i] == 2:
                want = True
            elif ph[i] == 1 and want:
                out.append(i)
                want = False
        pos = end
    return np.asarray(out, dtype=np.int64)


def compute_td_lambda_win_targets(
    teacher_model: HybridModel,
    g_fn,
    batch: dict[str, Any],
    lam: float = 0.85,
) -> np.ndarray:
    """Compute per-row TD(lambda) win-probability targets in [0, 1] along exact `leg_lengths`."""
    ph = batch["phase"]
    leg_result = batch["leg_result"].astype(np.float32)
    z_raw = 0.5 * (leg_result + 1.0)
    if lam >= 0.999 or not teacher_model.use_state_eval_v2:
        return z_raw
    fight_rows = np.flatnonzero(ph == 1)
    p_boot = np.full(len(ph), 0.5, dtype=np.float32)
    teacher_model.eval()
    with torch.no_grad():
        for s0 in range(0, len(fight_rows), 2048):
            idx = fight_rows[s0 : s0 + 2048]
            logits = teacher_model.forward_state_eval_lt(g_fn(idx))[:, 1]
            p_boot[idx] = torch.sigmoid(logits).cpu().numpy()

    td = z_raw.copy()
    pos = 0
    for ln in batch["leg_lengths"].astype(np.int64):
        end = min(pos + int(ln), len(ph))
        sl = pos + np.flatnonzero(ph[pos:end] == 1)
        if len(sl) >= 2:
            z = float(z_raw[sl[0]])
            g_next = z
            td[sl[-1]] = z
            for t in range(len(sl) - 2, -1, -1):
                g_next = (1.0 - lam) * float(p_boot[sl[t + 1]]) + lam * g_next
                td[sl[t]] = g_next
        pos = end
    return td


def collect_all(args, spec, overrides: dict[str, Any]) -> tuple[list[Path], list[Path], list[Path]]:
    import nettai_gym

    data_dir = args.output / "data"
    data_dir.mkdir(parents=True, exist_ok=True)
    arc = str(args.competitive_archive) if args.competitive_archive else None
    cf_pool = nettai_gym.HybridPool(
        GAMES,
        threads=args.threads,
        max_fight_ticks=args.cf_max_ticks,
        competitive_share=args.competitive_share,
        competitive_archive=arc,
    )
    sp_pool = nettai_gym.HybridPool(
        GAMES,
        threads=args.threads,
        max_fight_ticks=args.sp_max_ticks,
        competitive_share=args.competitive_share,
        competitive_archive=arc,
    )

    learner_greedy = agent(args.base, **overrides)
    learner_explore = agent(args.base, greedy=False, temperature=0.65, **overrides)
    league_agents = [learner_greedy] + [agent(p) for p in args.league] + [
        agent(args.base, greedy=False, temperature=0.85, prior=0.02, **overrides)
    ]

    # 1. Screen CF shards (last shard strictly validation)
    scr_paths = [data_dir / f"custom_screen_cf_{i}.npz" for i in range(args.screen_shards)]
    for i, p in enumerate(scr_paths):
        if i % args.shard_mod != args.shard_rem:
            continue
        if p.exists():
            print(f"[reuse] {p}", flush=True)
            continue
        t0 = time.monotonic()
        opp = league_agents[i % len(league_agents)]
        sd = args.seed + 1000 + i * 97
        b = cf_pool.collect_custom_screen_cf(
            args.screen_rounds,
            learner_greedy,
            opp,
            seed=sd,
            max_candidates=8,
            rollout_ticks=args.screen_rollout_ticks,
            cf_temp=0.06,
        )
        save_batch_npz(p, b, {"seed": np.int64(sd)})
        print(f"[custom_screen_cf {i}] {args.screen_rounds}r -> {b['n']:,} rows ({b['stats']['screen_decisions']:,} screens) in {time.monotonic()-t0:.1f}s", flush=True)

    # 2. Fight CF shards (last shard strictly validation)
    fcf_paths = [data_dir / f"fight_cf_{i}.npz" for i in range(args.fight_cf_shards)]
    for i, p in enumerate(fcf_paths):
        if i % args.shard_mod != args.shard_rem:
            continue
        if p.exists():
            print(f"[reuse] {p}", flush=True)
            continue
        t0 = time.monotonic()
        opp = league_agents[i % len(league_agents)]
        sd = args.seed + 2000 + i * 101
        b = cf_pool.collect_fight_cf(args.fight_cf_rounds, learner_greedy, opp, seed=sd, sample_every=64, leaf_horizon=52, rollout_ticks=args.fight_cf_rollout_ticks)
        save_batch_npz(p, b, {"seed": np.int64(sd)})
        print(f"[fight_cf {i}] {args.fight_cf_rounds}r -> {b['n']:,} rows ({b['stats']['fight_decisions']:,} groups) in {time.monotonic()-t0:.1f}s", flush=True)

    # 3. Full-game self-play shards (mix independent + mirror builds, last shard strictly validation)
    sp_paths = [data_dir / f"selfplay_{i}.npz" for i in range(args.sp_shards)]
    for i, p in enumerate(sp_paths):
        if i % args.shard_mod != args.shard_rem:
            continue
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
    parser.add_argument("--screen-rounds", type=int, default=160)
    parser.add_argument("--screen-rollout-ticks", type=int, default=720)
    parser.add_argument("--cf-max-ticks", type=int, default=4500)
    parser.add_argument("--fight-cf-shards", type=int, default=4)
    parser.add_argument("--fight-cf-rounds", type=int, default=280)
    parser.add_argument("--fight-cf-rollout-ticks", type=int, default=720)
    parser.add_argument("--sp-shards", type=int, default=4)
    parser.add_argument("--sp-deals", type=int, default=160)
    parser.add_argument("--sp-max-ticks", type=int, default=24000, help="max fight ticks per self-play game during collection")
    parser.add_argument("--epochs", type=int, default=16)
    parser.add_argument("--win-weight", type=float, default=0.40, help="weight on full-game win BCE loss")
    parser.add_argument("--crn-only-select", action="store_true", help="select best checkpoint purely by scr_adv + fcf_adv")
    parser.add_argument("--distill-base", action="store_true", help="warm-start StateEval scr/fcf heads from base FastLeaf/StateEval teacher")
    parser.add_argument("--distill-scale", type=float, default=1.0, help="multiplier on teacher-distillation tether weights (lower frees CRN learning on multi-gen corpora)")
    parser.add_argument("--train-vhand", action="store_true", help="also train Transformer v_hand & screen head on custom_screen_cf")
    parser.add_argument("--skip-collect", action="store_true")
    parser.add_argument("--collect-only", action="store_true", help="collect shards and exit without GPU training")
    parser.add_argument("--shard-mod", type=int, default=1, help="parallel collector shard modulo")
    parser.add_argument("--shard-rem", type=int, default=0, help="parallel collector shard remainder")
    parser.add_argument("--extra-data-dirs", nargs="*", type=Path, default=[], help="earlier-gen data dirs to include in train split")
    parser.add_argument("--v2", action="store_true", help="StateEval v2: reserve avail_forms(24) + decoupled long-term strategic trunk (eval_lt_*)")
    parser.add_argument("--v3", action="store_true", help="StateEval v3: v2 + board/status/hand-conditioned FiLM modulation (eval_film_*)")
    parser.add_argument("--v4", action="store_true", help="StateEval v4: v3 + own_folder FiLM modulation + folder_max(24) pooling")
    parser.add_argument("--v5", action="store_true", help="StateEval v5: v4 + separated own/enemy Navi(48+48) & non-Navi max(48) + navi FiLM residual")
    parser.add_argument("--eval-hidden", type=int, default=0, choices=[0, 512, 768, 1024], help="StateEval MLP hidden width (0 = inherit from base or 512)")
    parser.add_argument("--td-lambda", type=float, default=0.85, help="TD(lambda) bootstrap for eval_lt targets (1.0 = pure Monte Carlo outcome Z)")
    parser.add_argument("--competitive-share", type=float, default=0.5, help="fraction of training deals using procedural high-synergy competitive builds (0.0 = pure random)")
    parser.add_argument("--competitive-archive", type=Path, default=None, help="directory containing evolved exe6/exe5/exe4.toml build archives")
    args = parser.parse_args()

    args.output.mkdir(parents=True, exist_ok=True)
    overrides = json.loads(args.overrides)
    spec = parse_hybrid_spec(nettai_gym.hybrid_spec())
    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    torch.manual_seed(args.seed)
    np.random.seed(args.seed)

    if args.skip_collect:
        data_dir = args.output / "data"
        scr_paths = sorted(data_dir.glob("custom_screen_cf_*.npz"))
        fcf_paths = sorted(data_dir.glob("fight_cf_*.npz"))
        sp_paths = sorted(data_dir.glob("selfplay_*.npz"))
    else:
        scr_paths, fcf_paths, sp_paths = collect_all(args, spec, overrides)
        if args.collect_only:
            print("Collect-only worker finished.", flush=True)
            return

    extra_scr, extra_fcf, extra_sp = [], [], []
    for d in args.extra_data_dirs:
        extra_scr.extend(sorted(d.glob("custom_screen_cf_*.npz")))
        extra_fcf.extend(sorted(d.glob("fight_cf_*.npz")))
        extra_sp.extend(sorted(d.glob("selfplay_*.npz")))

    print("Loading datasets...", flush=True)
    scr_train = merge_npz_batches([load_batch_npz(p, spec) for p in extra_scr + scr_paths[:-1]], spec, shift_gid_key="search_value")
    scr_val = load_batch_npz(scr_paths[-1], spec)

    fcf_train = merge_npz_batches([load_batch_npz(p, spec) for p in extra_fcf + fcf_paths[:-1]], spec, shift_gid_key="safe_fight_mask")
    fcf_val = load_batch_npz(fcf_paths[-1], spec)

    sp_train = merge_npz_batches([load_batch_npz(p, spec) for p in extra_sp + sp_paths[:-1]], spec)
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
    ts_tr_idx = turn_start_fight_indices(sp_train)
    ts_tr_z = (0.5 * (sp_train["leg_result"][ts_tr_idx] + 1.0)).astype(np.float32)

    sp_va_idx = np.flatnonzero(sp_val["phase"] == 1)
    sp_va_z = (0.5 * (sp_val["leg_result"][sp_va_idx] + 1.0)).astype(np.float32)
    ts_va_idx = turn_start_fight_indices(sp_val)
    ts_va_z = (0.5 * (sp_val["leg_result"][ts_va_idx] + 1.0)).astype(np.float32)

    print(
        f"Data summary: custom_screen_cf train={len(scr_tr_groups):,} groups ({len(scr_tr_idx):,} hands), val={len(group_indices(scr_va_gids)):,} groups | "
        f"fight_cf train={len(fcf_tr_groups):,} groups ({len(fcf_tr_idx):,} leaves), val={len(group_indices(fcf_va_gids)):,} groups | "
        f"selfplay train={len(sp_tr_idx):,} fight ({len(ts_tr_idx):,} turn-starts), val={len(sp_va_idx):,} ({len(ts_va_idx):,} turn-starts)",
        flush=True,
    )

    # Build model with StateEval (`eval_*`), copying all Transformer + StateEval weights from `base`
    with safe_open(args.base, framework="pt") as f:
        meta = f.metadata()
    base_state = load_file(args.base)
    cfg = HybridModelConfig(**json.loads(meta["architecture"])["model"])
    use_v5 = args.v5 or ("eval_film_navi.weight" in base_state)
    use_v4 = args.v4 or use_v5 or ("eval_film_folder.weight" in base_state)
    use_v3 = args.v3 or use_v4 or ("eval_film_ctx.weight" in base_state)
    use_v2 = args.v2 or use_v3 or ("eval_lt_fc1.weight" in base_state)
    base_eval_hidden = int(base_state["eval_fc1.weight"].shape[0]) if "eval_fc1.weight" in base_state else 512
    eval_hidden = args.eval_hidden if args.eval_hidden > 0 else base_eval_hidden
    model = HybridModel(
        spec,
        cfg,
        use_state_eval=True,
        use_state_eval_v2=use_v2,
        use_state_eval_v3=use_v3,
        use_state_eval_v4=use_v4,
        use_state_eval_v5=use_v5,
        eval_hidden=eval_hidden,
    ).to(device)
    # Copy all matching Transformer + StateEval tensors from base, preserving pretrained
    # weights while gently initializing any newly-added zeroed feature slices (e.g. own_bugs, own_folder, avail_forms, folder_max).
    own = model.state_dict()
    copied = 0
    copied_eval = 0
    reinit_cols = 0
    for k, v in base_state.items():
        if k not in own:
            continue
        if (
            k in ("eval_fc1.weight", "eval_lt_fc1.weight")
            and v.ndim == 2
            and own[k].shape[0] == v.shape[0]
            and own[k].shape[1] - v.shape[1] in (24, 48, 144, 168, 192)
        ):
            # Seamless v1/v2/v3/v4 -> v5 upgrade: preserve all existing columns, gently init newly added columns.
            diff = own[k].shape[1] - v.shape[1]
            v_dev = v.to(device=own[k].device, dtype=own[k].dtype)
            fresh = own[k].clone()
            own[k][:, : v.shape[1]].copy_(v_dev)
            col_zero = v_dev.abs().amax(dim=0) == 0.0
            if bool(col_zero.any()) and not bool(col_zero.all()):
                own[k][:, : v.shape[1]][:, col_zero] = fresh[:, : v.shape[1]][:, col_zero] * 0.05
                reinit_cols += int(col_zero.sum().item())
            own[k][:, v.shape[1] :] = fresh[:, v.shape[1] :] * 0.05
            reinit_cols += diff
            copied_eval += 1
            continue
        if own[k].shape != v.shape:
            # Function-preserving MLP width expansion (e.g. 512 -> 768 or 1024):
            # copy pretrained sub-block cleanly into [0..r, 0..c], gently init extra input rows
            # and near-zero extra outgoing columns so Epoch-0 predictions match the base model!
            if (
                k.startswith(("eval_fc", "eval_out", "eval_lt_"))
                and own[k].ndim == v.ndim
                and all(own[k].shape[d] >= v.shape[d] for d in range(v.ndim))
            ):
                v_dev = v.to(device=own[k].device, dtype=own[k].dtype)
                fresh = own[k].clone()
                if v.ndim == 2:
                    r0, c0 = v.shape
                    own[k].zero_()
                    if own[k].shape[0] > r0:
                        own[k][r0:, :c0] = fresh[r0:, :c0] * 0.05
                    if own[k].shape[1] > c0:
                        # Near-zero outgoing weights from new hidden units preserve base output at Ep 0.
                        own[k][:, c0:] = fresh[:, c0:] * 0.01
                    own[k][:r0, :c0].copy_(v_dev)
                elif v.ndim == 1:
                    r0 = v.shape[0]
                    own[k].zero_()
                    own[k][:r0].copy_(v_dev)
                copied_eval += 1
            continue
        if k.startswith("eval_"):
            v_dev = v.to(device=own[k].device, dtype=own[k].dtype)
            if v_dev.ndim >= 2 and float(v_dev.abs().max()) == 0.0:
                own[k].mul_(0.1)
                continue
            if v_dev.ndim == 2:
                col_zero = v_dev.abs().amax(dim=0) == 0.0
                if bool(col_zero.any()) and not bool(col_zero.all()):
                    fresh = own[k].clone()
                    own[k].copy_(v_dev)
                    own[k][:, col_zero] = fresh[:, col_zero] * 0.05
                    reinit_cols += int(col_zero.sum().item())
                    copied_eval += 1
                    continue
            own[k].copy_(v_dev)
            copied_eval += 1
        else:
            own[k].copy_(v)
            copied += 1
    print(
        f"Loaded {copied} Transformer tensors and {copied_eval} StateEval tensors from {args.base} "
        f"(v2={use_v2}, v3={use_v3}, v4={use_v4}, v5={use_v5}, gently initialized {reinit_cols} newly-added eval columns).",
        flush=True,
    )

    # Pre-cache GPU gatherers for ultra-fast training AND validation!
    g_scr = gatherer(scr_train, spec, device)
    g_fcf = gatherer(fcf_train, spec, device)
    g_sp = gatherer(sp_train, spec, device)
    g_scr_val = gatherer(scr_val, spec, device)
    g_fcf_val = gatherer(fcf_val, spec, device)
    g_sp_val = gatherer(sp_val, spec, device)

    # Evaluate legacy FastLeaf and baseline v_hand on the exact same held-out validation shards!
    has_base_se = any(k.startswith("eval_") for k in base_state)
    base_is_v5 = "eval_film_navi.weight" in base_state
    base_is_v4 = base_is_v5 or ("eval_film_folder.weight" in base_state)
    base_is_v3 = base_is_v4 or ("eval_film_ctx.weight" in base_state)
    base_is_v2 = base_is_v3 or ("eval_lt_fc1.weight" in base_state)
    base_eval_m = HybridModel(
        spec,
        cfg,
        use_state_eval=has_base_se,
        use_state_eval_v2=base_is_v2,
        use_state_eval_v3=base_is_v3,
        use_state_eval_v4=base_is_v4,
        use_state_eval_v5=base_is_v5,
        eval_hidden=base_eval_hidden,
    ).to(device)
    base_eval_m.load_state_dict(base_state, strict=False)
    base_eval_m.eval()
    base_mode = "state_eval" if has_base_se else "fast_leaf"
    base_fcf_head = 2 if has_base_se else 1
    fl_scr_adv, fl_scr_ora, fl_scr_t1 = eval_group_metrics(base_eval_m, g_scr_val, scr_va_idx, scr_va_gids, scr_va_y, 0, mode=base_mode)
    fl_fcf_adv, fl_fcf_ora, fl_fcf_t1 = eval_group_metrics(base_eval_m, g_fcf_val, fcf_va_idx, fcf_va_gids, fcf_va_y, base_fcf_head, mode=base_mode)
    vh_scr_adv0, _, vh_scr_t10 = eval_group_metrics(base_eval_m, g_scr_val, scr_va_idx, scr_va_gids, scr_va_y, 0, mode="vhand")
    print(
        f"[BASELINE {base_mode}] VAL scr_adv={fl_scr_adv:+.5f}/{fl_scr_ora:.5f}(top1={100*fl_scr_t1:.1f}%) "
        f"fcf_adv={fl_fcf_adv:+.5f}/{fl_fcf_ora:.5f}(top1={100*fl_fcf_t1:.1f}%) | "
        f"baseline v_hand scr_adv={vh_scr_adv0:+.5f}(top1={100*vh_scr_t10:.1f}%)",
        flush=True,
    )

    # Optionally pre-compute pure-neural teacher targets on all training rows for warm-start distillation
    t_scr_scr = t_fcf_fcf = t_sp_scr = t_sp_fcf = None
    if args.distill_base:
        def _teacher_preds(g_fn, rows: np.ndarray) -> tuple[torch.Tensor, torch.Tensor]:
            out0 = torch.empty(len(rows), dtype=torch.float32, device=device)
            out1 = torch.empty(len(rows), dtype=torch.float32, device=device)
            with torch.no_grad():
                for s0 in range(0, len(rows), 2048):
                    obs = g_fn(rows[s0 : s0 + 2048])
                    if has_base_se:
                        p = base_eval_m.forward_state_eval(obs)
                        out0[s0 : s0 + 2048] = p[:, 0]
                        out1[s0 : s0 + 2048] = p[:, 2]
                    else:
                        p = base_eval_m.forward_fast_leaf(obs)
                        out0[s0 : s0 + 2048] = p[:, 0]
                        out1[s0 : s0 + 2048] = p[:, 1] - 2.0
            return out0, out1

        t_scr_scr, _ = _teacher_preds(g_scr, scr_tr_idx)
        _, t_fcf_fcf = _teacher_preds(g_fcf, fcf_tr_idx)
        t_sp_scr, t_sp_fcf = _teacher_preds(g_sp, sp_tr_idx)
        print(
            f"Precomputed teacher targets: scr_std={t_scr_scr.std():.4f}, fcf_std={t_fcf_fcf.std():.4f}, "
            f"sp_scr_std={t_sp_scr.std():.4f}, sp_fcf_std={t_sp_fcf.std():.4f}",
            flush=True,
        )
    if use_v2 and base_is_v2 and args.td_lambda < 0.999:
        td_all = compute_td_lambda_win_targets(base_eval_m, g_sp, sp_train, lam=args.td_lambda)
        sp_tr_z = td_all[sp_tr_idx]
        ts_tr_z = td_all[ts_tr_idx]
        print(
            f"Computed TD(lambda={args.td_lambda:.2f}) targets for eval_lt: "
            f"sp_std={sp_tr_z.std():.4f}, ts_std={ts_tr_z.std():.4f} (val remains pure Z)",
            flush=True,
        )
    del base_eval_m

    # Train StateEval (`eval_*`) parameters only with strong regularization + EMA to prevent build-ID memorization
    se_params = [p for n, p in model.named_parameters() if n.startswith("eval_")]
    for n, p in model.named_parameters():
        p.requires_grad_(n.startswith("eval_"))
    print(f"StateEval trainable parameters: {sum(p.numel() for p in se_params):,}", flush=True)

    rng = np.random.default_rng(args.seed + 7)
    steps_per_epoch = max(len(scr_tr_groups) // 48, 80)

    print("=== Training StateEval (Unified Distill + CRN + Win-Probability) ===", flush=True)
    warm_eval = copied_eval > 0
    base_lr = (2.5e-4 if warm_eval else 7e-4) if args.distill_base else (3e-4 if warm_eval else 5e-4)
    lt_lr = 3e-4 if base_is_v2 else 7e-4
    tac_params = [p for n, p in model.named_parameters() if n.startswith("eval_") and not n.startswith("eval_lt_")]
    lt_params = [p for n, p in model.named_parameters() if n.startswith("eval_lt_")]
    param_groups = [{"params": tac_params, "lr": base_lr}]
    if lt_params:
        param_groups.append({"params": lt_params, "lr": lt_lr})
    opt = torch.optim.AdamW(param_groups, weight_decay=2.5e-2)
    sched = torch.optim.lr_scheduler.CosineAnnealingLR(opt, T_max=args.epochs * steps_per_epoch, eta_min=2e-5)

    best_score = -1e9
    best_se_state = None
    best_bce = 1e9
    best_win_state = None
    ema_state = {n: p.detach().clone() for n, p in model.named_parameters() if n.startswith("eval_")}
    ema_decay = 0.965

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
            s_local = np.concatenate(sg_list)
            s_rows = scr_tr_idx[s_local]
            s_y = torch.from_numpy(scr_tr_y[s_local]).to(device)
            s_out = model.forward_state_eval(g_scr(s_rows), name_dropout=0.25, mlp_drop=0.20)[:, 0]
            loss_scr, _ = group_ranking_loss(s_out, s_y, [len(g) for g in sg_list], temp=0.05, mse_weight=0.8)

            # 2. Fight CF batch (64 groups)
            fg_ids = fcf_perm[(step * 64) % len(fcf_tr_groups) : (step * 64) % len(fcf_tr_groups) + 64]
            if len(fg_ids) < 16:
                fg_ids = rng.choice(len(fcf_tr_groups), 64, replace=False)
            fg_list = [fcf_tr_groups[j] for j in fg_ids]
            f_local = np.concatenate(fg_list)
            f_rows = fcf_tr_idx[f_local]
            f_y = torch.from_numpy(fcf_tr_y[f_local]).to(device)
            f_out = model.forward_state_eval(g_fcf(f_rows), name_dropout=0.25, mlp_drop=0.20)[:, 2]
            loss_fcf, _ = group_ranking_loss(f_out, f_y, [len(g) for g in fg_list], temp=0.06, mse_weight=0.8)

            # 3. Full-game Win-Probability BCE + broad teacher distillation (512 diverse fight states)
            w_off = (step * 512) % max(1, len(sp_tr_idx) - 512)
            w_sel = sp_perm[w_off : w_off + 512]
            w_rows = sp_tr_idx[w_sel]
            w_z = torch.from_numpy(sp_tr_z[w_sel]).to(device)
            w_z_smooth = 0.06 * 0.5 + 0.94 * w_z
            sp_obs = g_sp(w_rows)
            sp_all = model.forward_state_eval(sp_obs, name_dropout=0.35, mlp_drop=0.25)
            if use_v2:
                # Decoupled Long-Term Strategic Trunk (`eval_lt_*`): trained on detached features so
                # full-game win BCE NEVER pollutes tactical CRN `eval_fc1..3`!
                lt_f = model.forward_state_eval_lt(sp_obs, name_dropout=0.35, mlp_drop=0.25, detach_feat=True)[:, 1]
                loss_lt_f = F.binary_cross_entropy_with_logits(lt_f, w_z_smooth)
                if len(ts_tr_idx) >= 32:
                    ts_sel = rng.choice(len(ts_tr_idx), size=min(256, len(ts_tr_idx)), replace=False)
                    ts_obs = g_sp(ts_tr_idx[ts_sel])
                    ts_z = torch.from_numpy(ts_tr_z[ts_sel]).to(device)
                    ts_z_smooth = 0.06 * 0.5 + 0.94 * ts_z
                    lt_s = model.forward_state_eval_lt(ts_obs, name_dropout=0.30, mlp_drop=0.25, detach_feat=True)[:, 0]
                    loss_lt_s = F.binary_cross_entropy_with_logits(lt_s, ts_z_smooth)
                else:
                    loss_lt_s = loss_lt_f
                loss_win = 0.5 * loss_lt_f + 0.5 * loss_lt_s
                if args.distill_base and t_sp_scr is not None:
                    l_ds = F.smooth_l1_loss(s_out, t_scr_scr[s_local], beta=0.05)
                    l_df = F.smooth_l1_loss(f_out, t_fcf_fcf[f_local], beta=0.05)
                    # Distill BOTH v_screen (head 0, preserving mid-game HP/status/panel calibration)
                    # and v_fight_cf (head 2) on diverse self-play states, scaled by `--distill-scale`.
                    l_sp_d = 0.6 * F.smooth_l1_loss(sp_all[:, 0], t_sp_scr[w_sel], beta=0.05) + F.smooth_l1_loss(sp_all[:, 2], t_sp_fcf[w_sel], beta=0.05)
                    ds = float(args.distill_scale)
                    loss = 1.0 * loss_scr + 0.9 * loss_fcf + ds * (0.8 * l_ds + 1.5 * l_df + 1.8 * l_sp_d) + 1.0 * loss_win
                else:
                    loss = 1.4 * loss_scr + 1.2 * loss_fcf + 1.0 * loss_win
            else:
                loss_win = F.binary_cross_entropy_with_logits(sp_all[:, 1], w_z_smooth)
                if args.distill_base and t_sp_scr is not None:
                    l_ds = F.smooth_l1_loss(s_out, t_scr_scr[s_local], beta=0.05)
                    l_df = F.smooth_l1_loss(f_out, t_fcf_fcf[f_local], beta=0.05)
                    l_sp_d = F.smooth_l1_loss(sp_all[:, 0], t_sp_scr[w_sel], beta=0.05) + F.smooth_l1_loss(sp_all[:, 2], t_sp_fcf[w_sel], beta=0.05)
                    loss = 1.0 * loss_scr + 0.9 * loss_fcf + args.win_weight * loss_win + 0.8 * l_ds + 1.5 * l_df + 2.5 * l_sp_d
                else:
                    loss = 1.4 * loss_scr + 1.2 * loss_fcf + args.win_weight * loss_win

            loss.backward()
            nn.utils.clip_grad_norm_(se_params, 1.5)
            opt.step()
            sched.step()
            with torch.no_grad():
                for n, p in model.named_parameters():
                    if n.startswith("eval_"):
                        ema_state[n].mul_(ema_decay).add_(p.detach(), alpha=1.0 - ema_decay)
            l_scr_sum += float(loss_scr.item())
            l_fcf_sum += float(loss_fcf.item())
            l_win_sum += float(loss_win.item())

        # Evaluate EMA weights on validation shards
        live_backup = {n: p.detach().clone() for n, p in model.named_parameters() if n.startswith("eval_")}
        with torch.no_grad():
            for n, p in model.named_parameters():
                if n.startswith("eval_"):
                    p.copy_(ema_state[n])
        va_scr_adv, va_scr_ora, va_scr_top1 = eval_group_metrics(model, g_scr_val, scr_va_idx, scr_va_gids, scr_va_y, 0)
        va_fcf_adv, va_fcf_ora, va_fcf_top1 = eval_group_metrics(model, g_fcf_val, fcf_va_idx, fcf_va_gids, fcf_va_y, 2)
        if use_v2:
            va_bce, va_acc = eval_win_metrics(model, g_sp_val, sp_va_idx, sp_va_z, lt_col=1)
            va_ts_bce, va_ts_acc = (
                eval_win_metrics(model, g_sp_val, ts_va_idx, ts_va_z, lt_col=0) if len(ts_va_idx) >= 16 else (va_bce, va_acc)
            )
            lt_sel_bce = 0.5 * va_bce + 0.5 * va_ts_bce
        else:
            va_bce, va_acc = eval_win_metrics(model, g_sp_val, sp_va_idx, sp_va_z)
            va_ts_bce, va_ts_acc = va_bce, va_acc
            lt_sel_bce = va_bce
        # Composite normalized validation score
        if args.crn_only_select or use_v2:
            score = 1.2 * (va_scr_adv / max(va_scr_ora, 1e-4)) + 1.5 * (va_fcf_adv / max(va_fcf_ora, 1e-4))
        else:
            score = 1.2 * (va_scr_adv / max(va_scr_ora, 1e-4)) + 1.5 * (va_fcf_adv / max(va_fcf_ora, 1e-4)) + 1.2 * (0.693 - va_bce)
        mark = ""
        if score > best_score:
            best_score = score
            best_se_state = {n: p.detach().cpu().clone() for n, p in ema_state.items() if not n.startswith("eval_lt_")}
            mark = " *BEST*"
        if lt_sel_bce < best_bce:
            best_bce = lt_sel_bce
            best_win_state = {n: p.detach().cpu().clone() for n, p in ema_state.items()}
            mark += " *WIN*"
        with torch.no_grad():
            for n, p in model.named_parameters():
                if n.startswith("eval_"):
                    p.copy_(live_backup[n])
        lt_extra = f" lt_scr={va_ts_bce:.4f}({100*va_ts_acc:.1f}%)" if use_v2 else ""
        print(
            f"[Ep {ep:2d}/{args.epochs} {time.monotonic()-t0:4.1f}s] "
            f"loss(scr={l_scr_sum/steps_per_epoch:.4f} fcf={l_fcf_sum/steps_per_epoch:.4f} win={l_win_sum/steps_per_epoch:.4f}) | "
            f"VAL scr_adv={va_scr_adv:+.5f}/{va_scr_ora:.5f}(top1={100*va_scr_top1:.1f}%) "
            f"fcf_adv={va_fcf_adv:+.5f}/{va_fcf_ora:.5f}(top1={100*va_fcf_top1:.1f}%) "
            f"win_bce={va_bce:.4f}(acc={100*va_acc:.1f}%){lt_extra}{mark}",
            flush=True,
        )

    assert best_se_state is not None
    levels = json.loads(meta["levels"]) if "levels" in meta else DEFAULT_LEVELS
    k_val = int(meta.get("k", 4))
    if best_win_state is not None and not use_v2:
        with torch.no_grad():
            st = model.state_dict()
            for k, v in best_win_state.items():
                st[k].copy_(v.to(device))
        win_path = args.output / "state_eval_win.safetensors"
        save_hybrid_weights(model.cpu(), win_path, levels=levels, k=k_val)
        model.to(device)
        print(f"Saved best win critic (bce={best_bce:.4f}) to {win_path}", flush=True)
    with torch.no_grad():
        st = model.state_dict()
        for k, v in best_se_state.items():
            st[k].copy_(v.to(device))
        if use_v2 and best_win_state is not None:
            for k, v in best_win_state.items():
                if k.startswith("eval_lt_"):
                    st[k].copy_(v.to(device))
            ver = "v5" if use_v5 else ("v4" if use_v4 else ("v3" if use_v3 else "v2"))
            print(f"Merged peak decoupled long-term trunk eval_lt_* (bce={best_bce:.4f}) into unified StateEval {ver}.", flush=True)

    # Calibrate StateEval screen (0 -> 0.080 on custom_screen_cf) and fight_cf (2 -> 0.024 on fight_cf)
    # matching g4_plus_lt's proven natural scales (0.0835 / 0.0236) so leaf_v_weight=0.50 stays balanced!
    model.eval()
    with torch.no_grad():
        sample_scr = scr_tr_idx[: min(4096, len(scr_tr_idx))]
        p_scr = model.forward_state_eval(unpack_csr_batch(scr_train, sample_scr, spec, device))[:, 0]
        scr_std = float(p_scr.std().item())
        scr_mean = float(p_scr.mean().item())
        if scr_std > 1e-5:
            scale_s = 0.080 / scr_std
            model.eval_out.weight[0].mul_(scale_s)
            model.eval_out.bias[0].sub_(scr_mean).mul_(scale_s)
        sample_fcf = fcf_tr_idx[: min(8192, len(fcf_tr_idx))]
        p_fcf = model.forward_state_eval(unpack_csr_batch(fcf_train, sample_fcf, spec, device))[:, 2]
        fcf_std = float(p_fcf.std().item())
        fcf_mean = float(p_fcf.mean().item())
        if fcf_std > 1e-5:
            scale_f = 0.024 / fcf_std
            model.eval_out.weight[2].mul_(scale_f)
            model.eval_out.bias[2].sub_(fcf_mean).mul_(scale_f)
        print(f"Calibrated StateEval: screen_std_raw={scr_std:.4f}->0.0800 | fight_cf_std_raw={fcf_std:.4f}->0.0240", flush=True)

    # Optionally fine-tune Transformer v_hand (cross-attention over hand x own_folder x avail_forms x opp_used x own_bugs)
    # on BOTH custom_screen_cf (CRN hand ranking) AND full-game turn-start outcomes (Z), calibrated to std=0.072.
    if args.train_vhand:
        print("\n=== Fine-tuning Transformer Cross-Attention v_hand (CRN + Full-Game Turn-Start Z) ===", flush=True)
        vh_params = []
        for n, p in model.named_parameters():
            if n.startswith(("vhand",)):
                p.requires_grad_(True)
                vh_params.append(p)
            else:
                p.requires_grad_(False)
        opt_v = torch.optim.AdamW(vh_params, lr=6e-4, weight_decay=2e-3)
        best_vh = -1e9
        best_vh_state = None
        for ep in range(1, 9):
            t0 = time.monotonic()
            model.train()
            sp_g = rng.permutation(len(scr_tr_groups))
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
                if len(ts_tr_idx) >= 32:
                    ts_sel = rng.choice(len(ts_tr_idx), size=min(128, len(ts_tr_idx)), replace=False)
                    model(g_sp(ts_tr_idx[ts_sel]), name_dropout=0.25)
                    ts_z = torch.from_numpy(ts_tr_z[ts_sel]).to(device)
                    ts_z_smooth = 0.06 * 0.5 + 0.94 * ts_z
                    l_ts = F.binary_cross_entropy_with_logits(model._last_v_hand * 6.0, ts_z_smooth)
                    loss = loss + 0.35 * l_ts
                loss.backward()
                nn.utils.clip_grad_norm_(vh_params, 1.0)
                opt_v.step()
            va_adv, va_ora, va_t1 = eval_group_metrics(model, g_scr_val, scr_va_idx, scr_va_gids, scr_va_y, 0, mode="vhand")
            mark = ""
            if va_adv > best_vh:
                best_vh = va_adv
                best_vh_state = {k: v.detach().cpu().clone() for k, v in model.state_dict().items()}
                mark = " *BEST*"
            print(f"[v_hand Ep {ep}/8 {time.monotonic()-t0:.1f}s] VAL v_hand_adv={va_adv:+.5f}/{va_ora:.5f}(top1={100*va_t1:.1f}%){mark}", flush=True)
        if best_vh_state is not None:
            model.load_state_dict({k: v.to(device) for k, v in best_vh_state.items()})
        # Calibrate v_hand to std=0.072 (matching StateEval[0]) so vhand_custom_screen_weight is cleanly scaled.
        model.eval()
        with torch.no_grad():
            sample_scr = scr_tr_idx[: min(2048, len(scr_tr_idx))]
            model(unpack_csr_batch(scr_train, sample_scr, spec, device))
            p_vh = model._last_v_hand
            vh_std = float(p_vh.std().item())
            vh_mean = float(p_vh.mean().item())
            if vh_std > 1e-5:
                sc_vh = 0.072 / vh_std
                model.vhand2.weight.mul_(sc_vh)
                model.vhand2.bias.sub_(vh_mean).mul_(sc_vh)
                print(f"Calibrated Transformer v_hand: std={vh_std:.4f}->0.0720", flush=True)

    # Export checkpoint with updated levels metadata
    levels = json.loads(meta["levels"])
    levels["hard"].update(overrides)
    levels["hard"].setdefault("leaf_v_weight", 0.50)
    out_path = args.output / "state_eval.safetensors"
    save_hybrid_weights(model.cpu(), out_path, levels=levels)
    print(f"Saved trained StateEval model to {out_path}", flush=True)


if __name__ == "__main__":
    main()
