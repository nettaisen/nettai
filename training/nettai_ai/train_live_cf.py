"""Train Fight Policy (`fight_logits`) directly on Live-Opponent 8-Tick Delayed Causal Action CRN.

Zero Heuristic Hard, zero private inputs, zero chip/form/row heuristics:
Each sample encodes Seat 0's exact fair 8-tick delayed replay (`root_obs`), while branching
every candidate action `{stand, moves, A, rel_B, B+Back}` from the live battle state with a
live pure-neural opponent under Common Random Numbers (`branch_seed`).
"""

from __future__ import annotations

import argparse
import json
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
)
from .observations import gatherer
from .train_state_eval import load_batch_npz, merge_npz_batches, save_batch_npz


def mask_from_u32(mask_u32: np.ndarray, n_actions: int, device: torch.device) -> torch.Tensor:
    bits = (mask_u32[:, None] >> np.arange(n_actions, dtype=np.uint32)[None, :]) & 1
    return torch.as_tensor(bits.astype(np.bool_), device=device)


def live_cf_loss(
    logits: torch.Tensor,
    targets: torch.Tensor,
    mask: torch.Tensor,
    spreads: torch.Tensor,
    *,
    temp: float = 0.04,
    logit_scale: float = 12.0,
) -> torch.Tensor:
    """Weighted masked ListNet + pairwise logistic margin + centered Huber across live CRN actions."""
    # Zero out masked positions cleanly
    fmask = mask.float()
    cnt = fmask.sum(dim=1, keepdim=True).clamp_min(1.0)
    t_safe = torch.where(mask, targets, torch.zeros_like(targets))
    t_mean = (t_safe * fmask).sum(dim=1, keepdim=True) / cnt
    t_c = torch.where(mask, t_safe - t_mean, torch.zeros_like(targets))

    l_safe = torch.where(mask, logits, torch.zeros_like(logits))
    l_mean = (l_safe * fmask).sum(dim=1, keepdim=True) / cnt
    l_c = torch.where(mask, l_safe - l_mean, torch.zeros_like(logits))

    # Sample weight by outcome spread (focus on decisive tactical/dodge/conservation frames)
    w = (spreads / 0.05).clamp(0.25, 4.0)
    w = w / w.mean().clamp_min(1e-6)

    # 1. Masked ListNet cross-entropy
    t_for_sm = t_c.masked_fill(~mask, -1e9) / temp
    l_for_sm = l_c.masked_fill(~mask, -1e9)
    q = F.softmax(t_for_sm, dim=1)
    log_p = F.log_softmax(l_for_sm, dim=1).masked_fill(~mask, 0.0)
    l_list = -(q * log_p).sum(dim=1)

    # 2. Masked pairwise logistic margin on separated pairs
    dy = t_c[:, :, None] - t_c[:, None, :]
    dl = l_c[:, :, None] - l_c[:, None, :]
    pair_mask = mask[:, :, None] & mask[:, None, :] & (dy > 1e-3)
    pw = dy.clamp(min=0.0, max=0.5) * pair_mask.float()
    pair_num = (pw * F.softplus(-dl)).sum(dim=(1, 2))
    pair_den = pw.sum(dim=(1, 2)).clamp_min(1e-6)
    l_pair = pair_num / pair_den

    # 3. Calibrated Huber regression (maps 0.10 HP advantage -> ~1.2 logit units)
    l_reg = (F.smooth_l1_loss(l_c, t_c * logit_scale, beta=0.5, reduction="none") * fmask).sum(dim=1) / cnt.squeeze(1)

    return (w * (0.55 * l_list + 0.45 * l_pair + 0.15 * l_reg)).mean()


def eval_live_cf(model: HybridModel, g_fn, batch: dict[str, Any], device: torch.device) -> dict[str, float]:
    model.eval()
    n = batch["n"]
    mask_u32 = batch["safe_fight_mask"]
    targets = batch["draw_logits"].astype(np.float32)
    preds = np.empty((n, model.spec.fight_actions), dtype=np.float32)
    with torch.no_grad():
        for s0 in range(0, n, 512):
            obs = g_fn(np.arange(s0, min(s0 + 512, n)))
            preds[s0 : min(s0 + 512, n)] = model(obs)[2].cpu().numpy()

    bits = ((mask_u32[:, None] >> np.arange(model.spec.fight_actions, dtype=np.uint32)[None, :]) & 1).astype(bool)
    masked_p = np.where(bits, preds, -1e9)
    masked_t = np.where(bits, targets, -1e9)
    best_p = masked_p.argmax(axis=1)
    best_t = masked_t.argmax(axis=1)
    chosen_adv = targets[np.arange(n), best_p]
    oracle_adv = targets[np.arange(n), best_t]
    top1 = (chosen_adv >= oracle_adv - 1e-5).mean()
    # Action breakdown: action 0/10 = stand/stand+B, moves = dirs (1..4, 11..14), A = (5..9, 15..19)
    is_stand = np.isin(best_p, [0, 10])
    is_move = np.isin(best_p, [1, 2, 3, 4, 11, 12, 13, 14])
    is_a = np.isin(best_p, [5, 6, 7, 8, 9, 15, 16, 17, 18, 19])
    # Also compute average return of choosing stand (when stand is in mask)
    stand_vals = []
    for i in range(n):
        if bits[i, 10]:
            stand_vals.append(targets[i, 10])
        elif bits[i, 0]:
            stand_vals.append(targets[i, 0])
    return {
        "adv": float(chosen_adv.mean()),
        "oracle": float(oracle_adv.mean()),
        "stand_adv": float(np.mean(stand_vals)) if stand_vals else 0.0,
        "top1": float(top1),
        "stand_pct": float(is_stand.mean()),
        "move_pct": float(is_move.mean()),
        "a_pct": float(is_a.mean()),
        "logit_std": float(preds[bits].std()),
    }


def collect_shards(args, overrides: dict[str, Any]) -> list[Path]:
    import nettai_gym

    data_dir = args.output / "data"
    data_dir.mkdir(parents=True, exist_ok=True)
    pool = nettai_gym.HybridPool(GAMES, threads=args.threads, max_fight_ticks=4800)

    learner = agent(args.base, **overrides)
    league = [learner] + [agent(p, **overrides) for p in args.league] + [
        agent(args.base, greedy=False, temperature=0.80, prior=0.02, **overrides)
    ]
    paths = [data_dir / f"live_cf_{i}.npz" for i in range(args.shards)]
    for i, p in enumerate(paths):
        if p.exists():
            print(f"[reuse] {p}", flush=True)
            continue
        t0 = time.monotonic()
        opp = league[i % len(league)]
        sd = args.seed + i * 211
        b = pool.collect_live_fight_cf(
            args.rounds,
            learner,
            opp,
            seed=sd,
            sample_every=args.sample_every,
            rollout_ticks=args.rollout_ticks,
        )
        save_batch_npz(p, b, {"seed": np.int64(sd)})
        print(
            f"[live_cf {i}] {args.rounds}r -> {b['n']:,} groups in {time.monotonic()-t0:.1f}s "
            f"(mean_spread={float(b['outcome'].mean()):.4f}, mean_best_adv={float(b['hp_delta'].mean()):.4f})",
            flush=True,
        )
    return paths


def main() -> None:
    import nettai_gym

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--league", nargs="*", type=Path, default=[])
    parser.add_argument("--overrides", type=str, default="{}")
    parser.add_argument("--threads", type=int, default=112)
    parser.add_argument("--seed", type=int, default=610000)
    parser.add_argument("--shards", type=int, default=8)
    parser.add_argument("--rounds", type=int, default=320)
    parser.add_argument("--sample-every", type=int, default=56)
    parser.add_argument("--rollout-ticks", type=int, default=240)
    parser.add_argument("--epochs", type=int, default=14)
    parser.add_argument("--lr", type=float, default=2.5e-4)
    parser.add_argument("--kl", type=float, default=0.01)
    parser.add_argument("--batch-size", type=int, default=256)
    parser.add_argument("--head-only", action="store_true", help="Freeze encoder/blocks (0% screen/opp drift!) and train only fight1/fight2")
    parser.add_argument("--skip-collect", action="store_true")
    args = parser.parse_args()

    args.output.mkdir(parents=True, exist_ok=True)
    overrides = json.loads(args.overrides)
    spec = parse_hybrid_spec(nettai_gym.hybrid_spec())
    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    torch.manual_seed(args.seed)
    np.random.seed(args.seed)

    if args.skip_collect:
        paths = sorted((args.output / "data").glob("live_cf_*.npz"))
    else:
        paths = collect_shards(args, overrides)

    train_batch = merge_npz_batches([load_batch_npz(p, spec) for p in paths[:-1]], spec)
    val_batch = load_batch_npz(paths[-1], spec)
    print(f"Loaded live_cf: train={train_batch['n']:,} groups, val={val_batch['n']:,} groups", flush=True)

    with safe_open(args.base, framework="pt") as f:
        meta = dict(f.metadata() or {})
    state = load_file(args.base)
    cfg = HybridModelConfig(**json.loads(meta["architecture"])["model"])
    has_se = any(k.startswith("eval_") for k in state)
    model = HybridModel(spec, cfg, use_state_eval=has_se).to(device)
    model.load_state_dict(state, strict=False)

    g_tr = gatherer(train_batch, spec, device)
    g_va = gatherer(val_batch, spec, device)

    base_m = eval_live_cf(model, g_va, val_batch, device)
    print(
        f"[BASELINE {args.base.name}] VAL adv={base_m['adv']:+.5f}/{base_m['oracle']:.5f} "
        f"(stand_adv={base_m['stand_adv']:+.5f}, top1={100*base_m['top1']:.1f}%) | "
        f"act(stand={100*base_m['stand_pct']:.1f}% move={100*base_m['move_pct']:.1f}% A={100*base_m['a_pct']:.1f}%) "
        f"std={base_m['logit_std']:.2f}",
        flush=True,
    )

    # Precompute reference fight/opp distributions for gentle KL anchor (zero drift on opp head!)
    n_tr = train_batch["n"]
    ref_probs = torch.empty((n_tr, spec.fight_actions), dtype=torch.float32, device=device)
    ref_opp_probs = torch.empty((n_tr, spec.opp_actions), dtype=torch.float32, device=device)
    model.eval()
    with torch.no_grad():
        for s0 in range(0, n_tr, 512):
            sl = slice(s0, min(s0 + 512, n_tr))
            _, _, rf, ro, _ = model(g_tr(np.arange(sl.start, sl.stop)))
            ref_probs[sl] = rf.softmax(-1)
            ref_opp_probs[sl] = ro.softmax(-1)

    # Train fight head (+ optionally top 3 transformer blocks + token projections)
    fast_p, slow_p = [], []
    last_blocks = tuple(f"blocks.{i}." for i in range(max(0, cfg.layers - 3), cfg.layers))
    projs = tuple(f"enc.{name}.fc1." for name in ("objects", "hand", "slots", "used", "opp_used"))
    for name, p in model.named_parameters():
        if args.head_only:
            if name.startswith("fight"):
                fast_p.append(p.requires_grad_())
            else:
                p.requires_grad_(False)
        elif name.startswith(("fl_", "eval_", "vhand", "entry", "ptr", "opp")):
            p.requires_grad_(False)
        elif name.startswith(("fight",) + projs):
            fast_p.append(p.requires_grad_())
        elif name.startswith(("ln_f.", "pool_score.", "pool_out.") + last_blocks):
            slow_p.append(p.requires_grad_())
        else:
            p.requires_grad_(False)
    all_p = fast_p + slow_p
    param_groups = [{"params": fast_p, "lr": args.lr}]
    if slow_p:
        param_groups.append({"params": slow_p, "lr": args.lr / 4.0})
    opt = torch.optim.AdamW(param_groups, weight_decay=1.5e-2)
    steps_per_ep = max(1, (n_tr + args.batch_size - 1) // args.batch_size)
    sched = torch.optim.lr_scheduler.CosineAnnealingLR(opt, T_max=args.epochs * steps_per_ep, eta_min=1e-5)

    tr_mask_all = mask_from_u32(train_batch["safe_fight_mask"], spec.fight_actions, device)
    tr_y_all = torch.as_tensor(train_batch["draw_logits"].astype(np.float32), device=device)
    tr_sp_all = torch.as_tensor(train_batch["outcome"].astype(np.float32), device=device)

    ema = {n: p.detach().clone() for n, p in model.named_parameters() if p.requires_grad}
    best_adv = -1e9
    best_state = None
    rng = np.random.default_rng(args.seed + 13)

    for ep in range(1, args.epochs + 1):
        t0 = time.monotonic()
        model.train()
        order = rng.permutation(n_tr)
        loss_sum = 0.0
        n_steps = 0
        for s0 in range(0, n_tr, args.batch_size):
            idx = order[s0 : s0 + args.batch_size]
            if len(idx) < 16:
                continue
            obs = g_tr(idx)
            _, _, logits, opp_out, _ = model(obs, name_dropout=0.25)
            loss = live_cf_loss(logits, tr_y_all[idx], tr_mask_all[idx], tr_sp_all[idx])
            if args.kl > 0.0:
                kl = F.kl_div(logits.log_softmax(-1), ref_probs[idx], reduction="batchmean")
                loss = loss + args.kl * kl
            if not args.head_only:
                kl_opp = F.kl_div(opp_out.log_softmax(-1), ref_opp_probs[idx], reduction="batchmean")
                loss = loss + 0.25 * kl_opp
            opt.zero_grad(set_to_none=True)
            loss.backward()
            nn.utils.clip_grad_norm_(all_p, 1.0)
            opt.step()
            sched.step()
            with torch.no_grad():
                for n, p in model.named_parameters():
                    if p.requires_grad:
                        ema[n].mul_(0.98).add_(p.detach(), alpha=0.02)
            loss_sum += float(loss.item())
            n_steps += 1

        # Evaluate EMA on validation shard
        bak = {n: p.detach().clone() for n, p in model.named_parameters() if p.requires_grad}
        with torch.no_grad():
            for n, p in model.named_parameters():
                if p.requires_grad:
                    p.copy_(ema[n])
        vm = eval_live_cf(model, g_va, val_batch, device)
        mark = ""
        if vm["adv"] > best_adv:
            best_adv = vm["adv"]
            best_state = {n: p.detach().cpu().clone() for n, p in ema.items()}
            mark = " *BEST*"
        with torch.no_grad():
            for n, p in model.named_parameters():
                if p.requires_grad:
                    p.copy_(bak[n])
        print(
            f"[Ep {ep:2d}/{args.epochs} {time.monotonic()-t0:4.1f}s] loss={loss_sum/max(n_steps,1):.4f} | "
            f"VAL adv={vm['adv']:+.5f}/{vm['oracle']:.5f} (top1={100*vm['top1']:.1f}%) "
            f"act(stand={100*vm['stand_pct']:.1f}% move={100*vm['move_pct']:.1f}% A={100*vm['a_pct']:.1f}%) "
            f"std={vm['logit_std']:.2f}{mark}",
            flush=True,
        )

    assert best_state is not None
    with torch.no_grad():
        st = model.state_dict()
        for k, v in best_state.items():
            st[k].copy_(v.to(device))
    out_path = args.output / "live_cf.safetensors"
    levels = json.loads(meta["levels"]) if "levels" in meta else DEFAULT_LEVELS
    k_val = int(meta.get("k", 4))
    save_hybrid_weights(model.cpu(), out_path, levels=levels, k=k_val)
    print(f"Saved {out_path}", flush=True)


if __name__ == "__main__":
    main()
