"""Expert Iteration trainer for `nettai-hybrid-ai`.

Stage 0: Bootstrap from heuristic `nettai-ai` self-play (fair delayed views,
         zero visibility mismatch) to initialize V, hp_delta, fight, opp, screen.
Stage 1..N: Pure NN + Simulator Expert Iteration (no heuristics):
         - Rust multi-threaded `HybridPool` generates search-improved self-play games
           (latest vs latest, latest vs past snapshots, small anchor vs heuristic/bots).
         - Sliding replay buffer trains the stateless multi-head network on GPU.
         - Automated mirrored duplicate-deal evaluation against previous generation
           and heuristic `nettai-ai` across EXE4/5/6.

Usage:
    uv run --no-sync python -m nettai_ai.hybrid_train --run-dir runs/hybrid1 --config configs/hybrid_cloud.toml
"""

from __future__ import annotations

import argparse
import copy
import dataclasses
import json
import math
import time
import tomllib
from pathlib import Path
from typing import Any

import numpy as np
import torch
import torch.nn.functional as F
from torch.utils.tensorboard import SummaryWriter

import nettai_gym

from .hybrid_model import (
    DEFAULT_LEVELS,
    HybridModel,
    HybridModelConfig,
    HybridSpec,
    MODEL_SIZES,
    fit_input_norm,
    parse_hybrid_spec,
    save_hybrid_weights,
    unpack_csr_batch,
)


@dataclasses.dataclass
class HybridTrainConfig:
    games: list[str] = dataclasses.field(default_factory=lambda: ["exe6", "exe5", "exe4"])
    threads: int = 8
    size: str = "default"
    device: str = "auto"
    seed: int = 1
    k: int = 4
    delay_lo: int = 6
    delay_hi: int = 24
    max_fight_ticks: int = 18000
    randomize: float = 0.75
    full_lists: float = 0.5
    practice: float = 0.25
    judged_cost: float = 0.75

    # Stage 0 (heuristic bootstrap)
    stage0_rounds: int = 400
    stage0_bot_share: float = 0.15
    stage0_epochs: int = 8
    stage0_fight_sample_rate: float = 0.5

    # Stage 1..N (Expert Iteration)
    iterations: int = 20
    rounds_per_iter: int = 400
    selfplay_share: float = 0.70
    snapshot_share: float = 0.20
    anchor_share: float = 0.10
    fight_sample_rate: float = 0.75
    search_temp: float = 0.15
    train_candidates: int = 6
    train_opp_branches: int = 2
    train_two_ply: bool = True
    train_screen_lookahead: int = 4
    value_blend: float = 0.5  # (1 - blend) * outcome + blend * v_search

    # Optimization & replay buffer
    replay_gens: int = 5
    keep_stage0_until_gen: int = 2
    batch_size: int = 512
    epochs_per_iter: int = 4
    lr: float = 3e-4
    min_lr: float = 3e-5
    weight_decay: float = 1e-4
    grad_clip: float = 1.0
    name_dropout: float = 0.15
    w_value: float = 1.0
    res_v_ridge: float = 0.05
    res_v_cap: float = 0.03
    value2_max_norm: float = 0.055
    awr_temp: float = 0.25
    awr_clip: float = 1.5
    kl_beta: float = 0.08
    fight_kl_beta: float = 0.0
    fight_class_balance: float = 0.0
    fight_class_max_w: float = 2.5
    w_hp: float = 0.5
    w_fight: float = 1.0
    w_opp: float = 0.5
    w_screen: float = 1.0

    # Evaluation
    eval_every: int = 1
    eval_deals: int = 20


def resolve_device(spec: str) -> torch.device:
    if spec == "auto":
        if torch.cuda.is_available():
            return torch.device("cuda")
        return torch.device("cpu")
    return torch.device(spec)


def load_config(path: str | None, overrides: list[str]) -> HybridTrainConfig:
    cfg = HybridTrainConfig()
    if path:
        raw = tomllib.loads(Path(path).read_text())
        for k, v in raw.items():
            if not hasattr(cfg, k):
                raise ValueError(f"unknown hybrid config key {k!r}")
            setattr(cfg, k, v)
    for item in overrides:
        if "=" not in item:
            raise ValueError(f"--set expects key=value, got {item!r}")
        k, val = item.split("=", 1)
        if not hasattr(cfg, k):
            raise ValueError(f"unknown hybrid config key {k!r}")
        cur = getattr(cfg, k)
        if isinstance(cur, bool):
            parsed: Any = val.lower() in ("1", "true", "yes")
        elif isinstance(cur, int):
            parsed = int(val)
        elif isinstance(cur, float):
            parsed = float(val)
        elif isinstance(cur, list):
            parsed = [x.strip() for x in val.split(",") if x.strip()]
        else:
            parsed = val
        setattr(cfg, k, parsed)
    return cfg


def merge_batches(batches: list[dict[str, Any]], spec: HybridSpec) -> dict[str, Any]:
    """Concatenate multiple CSR batches from `HybridPool.collect()` into one shard."""
    non_empty = [b for b in batches if b["n"] > 0]
    if not non_empty:
        return batches[0]
    if len(non_empty) == 1:
        return non_empty[0]

    raw_names = list(dict.fromkeys(s.source for s in spec.sets))
    offsets: dict[str, np.ndarray] = {}
    pos: dict[str, np.ndarray] = {}
    x: dict[str, np.ndarray] = {}
    ids: dict[str, np.ndarray] = {}
    for name in raw_names:
        off_parts = [np.array([0], dtype=np.int32)]
        base = 0
        for b in non_empty:
            o = b["offsets"][name]
            off_parts.append(o[1:] + base)
            base += int(o[-1])
        offsets[name] = np.concatenate(off_parts)
        pos[name] = np.concatenate([b["pos"][name] for b in non_empty])
        x[name] = np.concatenate([b["x"][name] for b in non_empty], axis=0)
        ids[name] = np.concatenate([b["ids"][name] for b in non_empty], axis=0)

    return {
        "n": sum(b["n"] for b in non_empty),
        "offsets": offsets,
        "pos": pos,
        "x": x,
        "ids": ids,
        "phase": np.concatenate([b["phase"] for b in non_empty]),
        "legal_screen": np.concatenate([b["legal_screen"] for b in non_empty], axis=0),
        "pi_fight": np.concatenate([b["pi_fight"] for b in non_empty], axis=0),
        "pi_screen": np.concatenate([b["pi_screen"] for b in non_empty], axis=0),
        "opp_action": np.concatenate([b["opp_action"] for b in non_empty]),
        "hp_delta": np.concatenate([b["hp_delta"] for b in non_empty]),
        "outcome": np.concatenate([b["outcome"] for b in non_empty]),
        "search_value": np.concatenate([b["search_value"] for b in non_empty]),
        "game": np.concatenate([b["game"] for b in non_empty]),
    }


@torch.no_grad()
def constrain_value_head(model: HybridModel, max_norm: float) -> None:
    """Keep `value1` and `value2` strictly inside a bounded L2 norm ball.

    - `max_norm < 0.0`: unconstrained (disabled).
    - `max_norm == 0.0`: hard-zero `value2` so `eval_leaf` is exact noise-free `tanh(hp_scale * hp_diff)`
      (zero Winner's Curse possible), while `hp_pred` serves as the unconstrained AWR critic.
    - `max_norm > 0.0`: project `value1` rows <= 0.60 and `value2` norm <= `max_norm`.
    """
    if max_norm < 0.0:
        return
    if max_norm == 0.0:
        model.value2.weight.zero_()
        if model.value2.bias is not None:
            model.value2.bias.zero_()
        model.hp_scale.clamp_(min=2.2, max=4.0)
        return
    # Bound each row of value1 so ReLU(value1(z)) cannot scale up to bypass value2's norm cap.
    w1 = model.value1.weight
    row_norms = w1.norm(dim=1, keepdim=True)
    scale1 = (0.60 / (row_norms + 1e-8)).clamp(max=1.0)
    w1.mul_(scale1)
    if model.value1.bias is not None:
        model.value1.bias.clamp_(-0.25, 0.25)
    w2 = model.value2.weight
    n2 = w2.norm()
    if n2 > max_norm:
        w2.mul_(max_norm / (n2 + 1e-8))
    if model.value2.bias is not None:
        model.value2.bias.clamp_(-0.04, 0.04)
    model.hp_scale.clamp_(min=2.0, max=5.0)


def train_epochs(
    model: HybridModel,
    optimizer: torch.optim.Optimizer,
    shards: list[dict[str, Any]],
    cfg: HybridTrainConfig,
    device: torch.device,
    epochs: int,
    rng: np.random.Generator,
    ref_model: HybridModel | None = None,
) -> dict[str, float]:
    """Run `epochs` of shuffled minibatch multi-task updates across `shards`."""
    model.train()
    merged = merge_batches(shards, model.spec)
    N = int(merged["n"])
    if N == 0:
        return {}

    metric_keys = (
        "loss",
        "value_loss",
        "value_mae",
        "res_v_std",
        "hp_loss",
        "fight_loss",
        "fight_acc",
        "opp_loss",
        "opp_acc",
        "screen_loss",
        "screen_acc",
    )
    all_sums = {k: 0.0 for k in metric_keys}
    all_cnts = {k: 0 for k in metric_keys}

    phase_all = merged["phase"]
    legal_screen_all = merged["legal_screen"]
    pi_fight_all = merged["pi_fight"]
    pi_screen_all = merged["pi_screen"]
    opp_all = merged["opp_action"]
    hp_all = merged["hp_delta"]
    outcome_all = merged["outcome"]
    sv_all = merged["search_value"]

    # Optional inverse-frequency class weighting on fight actions to prevent argmax mode collapse
    # onto the dominant `Stand+HoldB` class (Menon et al. / standard class-balanced cross-entropy).
    fight_class_w: torch.Tensor | None = None
    if cfg.fight_class_balance > 0.0:
        f_mask = phase_all == 1
        if f_mask.any():
            f_acts = pi_fight_all[f_mask].argmax(axis=-1)
            counts = np.bincount(f_acts, minlength=model.spec.fight_actions).astype(np.float64)
            freq = counts / max(1.0, counts.sum())
            max_f = max(1e-9, float(freq.max()))
            w = np.where(counts > 0, np.power(max_f / np.maximum(freq, 1e-9), cfg.fight_class_balance), 1.0)
            w = np.clip(w, 1.0, cfg.fight_class_max_w).astype(np.float32)
            fight_class_w = torch.from_numpy(w).to(device)

    use_amp = device.type == "cuda"
    scaler = torch.amp.GradScaler("cuda", enabled=use_amp)

    for ep in range(epochs):
        ep_t0 = time.time()
        perm = rng.permutation(N)
        ep_sums = {k: torch.zeros((), device=device, dtype=torch.float32) for k in metric_keys}
        ep_cnts = {k: 0 for k in metric_keys}
        for start in range(0, N, cfg.batch_size):
            idx = perm[start : start + cfg.batch_size]
            if len(idx) < 4:
                continue
            obs = unpack_csr_batch(merged, idx, model.spec, device)
            phase = torch.from_numpy(phase_all[idx]).to(device, non_blocking=True)
            legal_screen = torch.from_numpy(legal_screen_all[idx]).to(device, non_blocking=True)
            pi_fight = torch.from_numpy(pi_fight_all[idx]).to(device, non_blocking=True)
            pi_screen = torch.from_numpy(pi_screen_all[idx]).to(device, non_blocking=True)
            opp_tgt = torch.from_numpy(opp_all[idx]).to(device, dtype=torch.long, non_blocking=True)
            hp_tgt = torch.from_numpy(hp_all[idx]).to(device, non_blocking=True)
            outcome = torch.from_numpy(outcome_all[idx]).to(device, non_blocking=True)
            sv = torch.from_numpy(sv_all[idx]).to(device, non_blocking=True)

            with torch.amp.autocast("cuda", dtype=torch.float16, enabled=use_amp):
                value, hp_pred, fight_logits, opp_logits, screen_logits = model(obs, name_dropout=cfg.name_dropout)
                if ref_model is not None and cfg.kl_beta > 0.0:
                    with torch.no_grad():
                        _, _, ref_fight_logits, _, ref_screen_logits = ref_model(obs, name_dropout=0.0)
                else:
                    ref_fight_logits = None
                    ref_screen_logits = None

            # Compute multi-task losses in float32 for numerical stability (masked -inf softmax, MSE).
            value = value.float()
            hp_pred = hp_pred.float()
            fight_logits = fight_logits.float()
            opp_logits = opp_logits.float()
            screen_logits = screen_logits.float()
            res_v = model._last_res_v.float()

            # Pure-RL discounted future HP-return + outcome value target:
            # `hp_tgt` is the exact exponentially discounted future HP-fraction return over the next
            # 300 fight ticks (~5s, gamma=0.992/tick). Combining it with the current visible HP lead
            # and final round outcome gives `res_v` a low-variance, causally unconfounded tactical
            # signal (closing distance in melee forms like SlashCross, dodging slow attacks, chip
            # conservation, AreaGrab/Aura/Invis/forms) with zero hand-tuned heuristics.
            gen_x = obs["x"]["general"][:, 0].float()
            gen_m = obs["mask"]["general"][:, 0].float()
            hp_diff = gen_m * gen_x[:, 17] * (gen_x[:, 16] - gen_x[:, 20])
            has_hp = torch.isfinite(hp_tgt)
            v_mc = torch.where(
                has_hp,
                0.70 * torch.tanh(2.5 * (hp_diff + hp_tgt)) + 0.30 * outcome,
                outcome,
            )
            has_sv = torch.isfinite(sv)
            v_target = torch.where(has_sv, (1.0 - cfg.value_blend) * v_mc + cfg.value_blend * sv, v_mc)
            hinge_v = 50.0 * F.relu(res_v.abs() - cfg.res_v_cap).pow(2).mean() if cfg.res_v_cap > 0.0 else 0.0
            loss_v = F.mse_loss(value, v_target) + cfg.res_v_ridge * res_v.pow(2).mean() + hinge_v
            total_loss = cfg.w_value * loss_v

            # Advantage-Weighted Regression (AWR) weights for Expert Iteration policy improvement:
            # Upweight decisions whose realized 300-tick discounted HP return + outcome (`v_mc`)
            # beat the full-capacity critic baseline (`v_critic`, backed by `hp_pred` so it stays
            # expressive even when `value2` is tightly bounded against Winner's Curse!).
            if cfg.awr_temp > 0.0:
                v_critic = torch.where(
                    has_hp,
                    0.70 * torch.tanh(2.5 * (hp_diff + hp_pred.detach())) + 0.30 * value.detach(),
                    value.detach(),
                )
                adv = (v_mc - v_critic).clamp(-1.0, 1.0)
                # Strict positive-advantage-gated AWR: weight 0.0 on adv <= 0 (zero corruption from
                # bad/exploratory moves!), smoothly upweighting genuine improvements up to exp(awr_clip).
                awr_raw = torch.where(
                    adv > 0.0,
                    torch.exp((adv / cfg.awr_temp).clamp(0.0, cfg.awr_clip)),
                    torch.zeros_like(adv),
                )
                awr_w = torch.where(has_sv, awr_raw, torch.ones_like(awr_raw))
            else:
                awr_w = torch.ones_like(value)

            # Realized 300-tick discounted HP-return critic head (trains on BOTH fight and screen!)
            if has_hp.any():
                loss_hp = F.smooth_l1_loss(hp_pred[has_hp], hp_tgt[has_hp])
                total_loss = total_loss + cfg.w_hp * loss_hp
                with torch.no_grad():
                    ep_sums["hp_loss"] += loss_hp.detach()
                    ep_cnts["hp_loss"] += 1

            with torch.no_grad():
                ep_sums["value_loss"] += loss_v.detach()
                ep_cnts["value_loss"] += 1
                ep_sums["value_mae"] += (value.detach() - outcome).abs().mean()
                ep_cnts["value_mae"] += 1
                ep_sums["res_v_std"] += res_v.detach().std()
                ep_cnts["res_v_std"] += 1

            # Fight heads (phase == 1)
            is_fight = phase == 1
            if is_fight.any():
                fl = fight_logits[is_fight]
                pf = pi_fight[is_fight]
                log_p = F.log_softmax(fl, dim=-1)
                per_f = -(pf * log_p).sum(dim=-1)
                wf = awr_w[is_fight]
                if fight_class_w is not None:
                    wf = wf * fight_class_w[pf.argmax(dim=-1)]
                loss_f = (per_f * wf).sum() / wf.sum().clamp_min(1.0)
                if ref_fight_logits is not None:
                    f_kl_b = cfg.fight_kl_beta if cfg.fight_kl_beta > 0.0 else cfg.kl_beta
                    ref_log_p = F.log_softmax(ref_fight_logits[is_fight].float(), dim=-1)
                    kl_f = (ref_log_p.exp() * (ref_log_p - log_p)).sum(dim=-1).mean()
                    loss_f = loss_f + f_kl_b * kl_f
                total_loss = total_loss + cfg.w_fight * loss_f
                with torch.no_grad():
                    ep_sums["fight_loss"] += loss_f.detach()
                    ep_cnts["fight_loss"] += 1
                    ep_sums["fight_acc"] += (fl.detach().argmax(-1) == pf.argmax(-1)).float().mean()
                    ep_cnts["fight_acc"] += 1

                # Opponent action prediction
                valid_opp = is_fight & (opp_tgt >= 0) & (opp_tgt < model.spec.opp_actions)
                if valid_opp.any():
                    ol = opp_logits[valid_opp]
                    ot = opp_tgt[valid_opp]
                    loss_o = F.cross_entropy(ol, ot)
                    total_loss = total_loss + cfg.w_opp * loss_o
                    with torch.no_grad():
                        ep_sums["opp_loss"] += loss_o.detach()
                        ep_cnts["opp_loss"] += 1
                        ep_sums["opp_acc"] += (ol.detach().argmax(-1) == ot).float().mean()
                        ep_cnts["opp_acc"] += 1

            # Custom screen head (phase == 2)
            is_screen = phase == 2
            if is_screen.any():
                sl = screen_logits[is_screen]
                ls = legal_screen[is_screen]
                ps = pi_screen[is_screen]
                valid_row = ls.any(dim=-1) & (ps.sum(dim=-1) > 0.5)
                if valid_row.any():
                    sl_v = sl[valid_row].masked_fill(~ls[valid_row], float("-inf"))
                    ps_v = ps[valid_row]
                    log_ps = F.log_softmax(sl_v, dim=-1)
                    log_ps = torch.where(ls[valid_row], log_ps, torch.zeros_like(log_ps))
                    per_row = -(ps_v * log_ps).sum(dim=-1)
                    row_w = awr_w[is_screen][valid_row]
                    loss_s = (per_row * row_w).sum() / row_w.sum().clamp_min(1.0)
                    if ref_screen_logits is not None:
                        rsl = ref_screen_logits[is_screen][valid_row].float().masked_fill(~ls[valid_row], float("-inf"))
                        ref_log_ps = F.log_softmax(rsl, dim=-1)
                        ref_p = ref_log_ps.exp()
                        diff_s = torch.where(ls[valid_row], ref_p * (ref_log_ps - log_ps), torch.zeros_like(log_ps))
                        kl_s = diff_s.sum(dim=-1).mean()
                        loss_s = loss_s + cfg.kl_beta * kl_s
                    total_loss = total_loss + cfg.w_screen * loss_s
                    with torch.no_grad():
                        ep_sums["screen_loss"] += loss_s.detach()
                        ep_cnts["screen_loss"] += 1
                        ep_sums["screen_acc"] += (sl_v.detach().argmax(-1) == ps_v.argmax(-1)).float().mean()
                        ep_cnts["screen_acc"] += 1

            optimizer.zero_grad(set_to_none=True)
            if use_amp:
                scaler.scale(total_loss).backward()
                scaler.unscale_(optimizer)
                torch.nn.utils.clip_grad_norm_(model.parameters(), cfg.grad_clip)
                scaler.step(optimizer)
                scaler.update()
            else:
                total_loss.backward()
                torch.nn.utils.clip_grad_norm_(model.parameters(), cfg.grad_clip)
                optimizer.step()
            constrain_value_head(model, cfg.value2_max_norm)
            with torch.no_grad():
                ep_sums["loss"] += total_loss.detach()
                ep_cnts["loss"] += 1

        # Sync metrics once per epoch (no per-batch GPU sync stalls).
        ep_avg = {k: (float(ep_sums[k].item()) / ep_cnts[k] if ep_cnts[k] else 0.0) for k in metric_keys}
        for k in metric_keys:
            all_sums[k] += float(ep_sums[k].item())
            all_cnts[k] += ep_cnts[k]
        v2_norm = float(model.value2.weight.detach().norm().item())
        hp_sc = float(model.hp_scale.detach()[0].item())
        print(
            f"    epoch {ep + 1}/{epochs} ({time.time() - ep_t0:.1f}s): "
            f"loss={ep_avg['loss']:.4f} v_mae={ep_avg['value_mae']:.4f} res_std={ep_avg['res_v_std']:.3f} "
            f"fight_acc={ep_avg['fight_acc']:.3f} opp_acc={ep_avg['opp_acc']:.3f} screen_acc={ep_avg['screen_acc']:.3f} "
            f"v2_norm={v2_norm:.3f} hp_s={hp_sc:.2f}",
            flush=True,
        )

    return {k: (all_sums[k] / all_cnts[k] if all_cnts[k] else 0.0) for k in metric_keys}


def summarize_duel(rows: list[dict[str, Any]]) -> dict[str, Any]:
    a_wins = sum(r["a_wins"] for r in rows)
    b_wins = sum(r["b_wins"] for r in rows)
    draws = sum(r["draws"] for r in rows)
    a_both = sum(r["a_both"] for r in rows)
    b_both = sum(r["b_both"] for r in rows)
    split = sum(r["split"] for r in rows)
    trunc = sum(r["truncated"] for r in rows)
    total = max(1, a_wins + b_wins + draws)
    wr = (a_wins + 0.5 * draws) / total
    return {
        "win_rate": wr,
        "a_wins": a_wins,
        "b_wins": b_wins,
        "draws": draws,
        "a_both": a_both,
        "b_both": b_both,
        "split": split,
        "truncated": trunc,
        "per_game": rows,
    }


def collect_stage0(pool: Any, cfg: HybridTrainConfig, seed: int) -> dict[str, Any]:
    """Collect Stage 0 bootstrap games played by heuristic `nettai-ai`."""
    bot_rounds = max(0, int(round(cfg.stage0_rounds * cfg.stage0_bot_share)))
    h_rounds = max(1, cfg.stage0_rounds - bot_rounds)
    batches = []
    b_main = pool.collect(
        rounds=h_rounds,
        seat0={"kind": "heuristic", "level": "hard"},
        seat1={"kind": "heuristic", "level": "hard"},
        seed=seed,
        delay=(cfg.delay_lo, cfg.delay_hi),
        k=cfg.k,
        record_seats=(True, True),
        fight_sample_rate=cfg.stage0_fight_sample_rate,
        judged_cost=cfg.judged_cost,
    )
    batches.append(b_main)
    if bot_rounds > 0:
        for bi, bname in enumerate(("masher", "shooter")):
            r = max(1, bot_rounds // 2)
            batches.append(
                pool.collect(
                    rounds=r,
                    seat0={"kind": "heuristic", "level": "hard"},
                    seat1={"kind": "bot", "name": bname},
                    seed=seed + 1000 * (bi + 1),
                    delay=(cfg.delay_lo, cfg.delay_hi),
                    k=cfg.k,
                    record_seats=(True, False),
                    fight_sample_rate=cfg.stage0_fight_sample_rate,
                    judged_cost=cfg.judged_cost,
                )
            )
    return merge_batches(batches, parse_hybrid_spec(nettai_gym.hybrid_spec()))


def collect_expert_iteration(
    pool: Any,
    weights_path: Path,
    snapshots: list[Path],
    cfg: HybridTrainConfig,
    gen: int,
    seed: int,
    rng: np.random.Generator,
) -> dict[str, Any]:
    """Collect one generation of pure NN + Simulator self-play games."""
    # Clean greedy + 3% exploration (strictly gated by adv > 0 in AWR so bad moves get 0.0 weight!)
    train_overrides = {
        "temperature": cfg.search_temp,
        "greedy": True,
        "epsilon": 0.03,
        "candidates": cfg.train_candidates,
        "opp_branches": cfg.train_opp_branches,
        "horizon": DEFAULT_LEVELS["hard"]["horizon"],
        "prior": DEFAULT_LEVELS["hard"]["prior"],
        "two_ply": cfg.train_two_ply,
        "screen_lookahead": cfg.train_screen_lookahead,
    }
    learner = {"kind": "hybrid", "weights": str(weights_path), "level": "hard", "search_temp": cfg.search_temp, "overrides": train_overrides}

    n_total = cfg.rounds_per_iter
    n_anchor = max(0, int(round(n_total * cfg.anchor_share)))
    n_snap = max(0, int(round(n_total * cfg.snapshot_share))) if snapshots else 0
    n_self = max(1, n_total - n_anchor - n_snap)

    batches = []
    # 1. Self-play (both seats record search-improved targets)
    batches.append(
        pool.collect(
            rounds=n_self,
            seat0=learner,
            seat1=learner,
            seed=seed,
            delay=(cfg.delay_lo, cfg.delay_hi),
            k=cfg.k,
            record_seats=(True, True),
            fight_sample_rate=cfg.fight_sample_rate,
            judged_cost=cfg.judged_cost,
        )
    )
    # 2. Past snapshot league opponents (only learner seat records)
    if n_snap > 0 and snapshots:
        chosen = list(rng.choice(len(snapshots), size=min(2, len(snapshots)), replace=False))
        per = max(1, n_snap // len(chosen))
        for si, sidx in enumerate(chosen):
            opp = {"kind": "hybrid", "weights": str(snapshots[int(sidx)]), "level": "hard"}
            batches.append(
                pool.collect(
                    rounds=per,
                    seat0=learner,
                    seat1=opp,
                    seed=seed + 10_000 + si * 1000,
                    delay=(cfg.delay_lo, cfg.delay_hi),
                    k=cfg.k,
                    record_seats=(True, False),
                    fight_sample_rate=cfg.fight_sample_rate,
                    judged_cost=cfg.judged_cost,
                )
            )
    # 3. Anchor matches vs heuristic (mirrored 50/50 across Side 0 & Side 1, only learner seat records!)
    if n_anchor > 0:
        n_a0 = max(1, n_anchor // 2)
        n_a1 = max(0, n_anchor - n_a0)
        batches.append(
            pool.collect(
                rounds=n_a0,
                seat0=learner,
                seat1={"kind": "heuristic", "level": "hard"},
                seed=seed + 20_000,
                delay=(cfg.delay_lo, cfg.delay_hi),
                k=cfg.k,
                record_seats=(True, False),
                fight_sample_rate=cfg.fight_sample_rate,
                judged_cost=cfg.judged_cost,
            )
        )
        if n_a1 > 0:
            batches.append(
                pool.collect(
                    rounds=n_a1,
                    seat0={"kind": "heuristic", "level": "hard"},
                    seat1=learner,
                    seed=seed + 25_000,
                    delay=(cfg.delay_lo, cfg.delay_hi),
                    k=cfg.k,
                    record_seats=(False, True),
                    fight_sample_rate=cfg.fight_sample_rate,
                    judged_cost=cfg.judged_cost,
                )
            )
    return merge_batches(batches, parse_hybrid_spec(nettai_gym.hybrid_spec()))


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--run-dir", required=True, help="output directory for checkpoints, weights, and TensorBoard logs")
    ap.add_argument("--config", default=None, help="TOML config file")
    ap.add_argument("--size", default=None, choices=list(MODEL_SIZES), help="model size preset")
    ap.add_argument("--device", default=None, help="auto, cpu, or cuda")
    ap.add_argument("--set", dest="overrides", action="append", default=[], help="override config key=value")
    ap.add_argument("--resume", action="store_true", help="resume from latest checkpoint in --run-dir")
    args = ap.parse_args()

    cfg = load_config(args.config, args.overrides)
    if args.size:
        cfg.size = args.size
    if args.device:
        cfg.device = args.device

    run_dir = Path(args.run_dir).resolve()
    ckpt_dir = run_dir / "checkpoints"
    weights_dir = run_dir / "weights"
    ckpt_dir.mkdir(parents=True, exist_ok=True)
    weights_dir.mkdir(parents=True, exist_ok=True)
    (run_dir / "config.json").write_text(json.dumps(dataclasses.asdict(cfg), indent=2))

    device = resolve_device(cfg.device)
    torch.manual_seed(cfg.seed)
    rng = np.random.default_rng(cfg.seed)

    spec = parse_hybrid_spec(nettai_gym.hybrid_spec())
    mcfg = copy.deepcopy(MODEL_SIZES[cfg.size])
    model = HybridModel(spec, mcfg).to(device)
    n_params = sum(p.numel() for p in model.parameters())
    print(f"hybrid_train: device={device} size={cfg.size} params={n_params:,} spec_hash={spec.hash}")

    optimizer = torch.optim.AdamW(model.parameters(), lr=cfg.lr, weight_decay=cfg.weight_decay)
    writer = SummaryWriter(log_dir=str(run_dir / "tb"))

    pool = nettai_gym.HybridPool(
        games=cfg.games,
        threads=cfg.threads,
        randomize=cfg.randomize,
        full_lists=cfg.full_lists,
        max_fight_ticks=cfg.max_fight_ticks,
        practice=cfg.practice,
    )

    start_gen = 0
    best_wr = -1.0
    snapshots: list[Path] = []
    if args.resume:
        ckpts = sorted(ckpt_dir.glob("ckpt_*.pt"))
        if ckpts:
            latest = ckpts[-1]
            state = torch.load(latest, map_location=device, weights_only=False)
            model.load_state_dict(state["model"])
            optimizer.load_state_dict(state["optimizer"])
            constrain_value_head(model, cfg.value2_max_norm)
            start_gen = int(state["gen"]) + 1
            best_wr = float(state.get("best_wr", -1.0))
            snapshots = sorted(weights_dir.glob("gen_*.safetensors"))
            print(f"hybrid_train: resumed from {latest.name} (next gen={start_gen}, best_wr={best_wr:.3f})")

    replay: list[tuple[int, dict[str, Any]]] = []
    if start_gen > 0 and cfg.keep_stage0_until_gen >= start_gen:
        # Collect a compact Stage-0 anchor (~20-25% of replay) so resumed RL never drifts or forgets fundamentals.
        anchor_cfg = copy.deepcopy(cfg)
        anchor_cfg.stage0_rounds = min(cfg.stage0_rounds, 450)
        t0 = time.time()
        print(f"\n[Resume Anchor] Collecting {anchor_cfg.stage0_rounds} Stage-0 anchor rounds across {cfg.games}...", flush=True)
        s0_anchor = collect_stage0(pool, anchor_cfg, seed=cfg.seed * 1000 + 77)
        print(f"  collected {s0_anchor['n']:,} anchor decisions in {time.time() - t0:.1f}s", flush=True)
        replay.append((0, s0_anchor))
        # Ensure latest exported snapshot uses current DEFAULT_LEVELS (horizon=52, prior=0.0015, opp_branches=0).
        refreshed = weights_dir / f"gen_{start_gen - 1:03d}.safetensors"
        save_hybrid_weights(model, refreshed, levels=DEFAULT_LEVELS, k=cfg.k, extra_meta={"gen": str(start_gen - 1)})
        snapshots = sorted(weights_dir.glob("gen_*.safetensors"))

    def export_gen(gen: int) -> Path:
        wpath = weights_dir / f"gen_{gen:03d}.safetensors"
        save_hybrid_weights(model, wpath, levels=DEFAULT_LEVELS, k=cfg.k, extra_meta={"gen": str(gen)})
        save_hybrid_weights(model, run_dir / "latest.safetensors", levels=DEFAULT_LEVELS, k=cfg.k, extra_meta={"gen": str(gen)})
        torch.save(
            {
                "format": "nettai-hybrid-ai",
                "gen": gen,
                "best_wr": best_wr,
                "model": model.state_dict(),
                "optimizer": optimizer.state_dict(),
                "model_cfg": dataclasses.asdict(mcfg),
                "spec": nettai_gym.hybrid_spec(),
                "levels": DEFAULT_LEVELS,
                "k": cfg.k,
                "screen_decisions": 24,
            },
            ckpt_dir / f"ckpt_{gen:03d}.pt",
        )
        return wpath

    # ---- Stage 0: Heuristic bootstrap ----
    if start_gen == 0:
        t0 = time.time()
        print(f"\n[Gen 0 / Bootstrap] Collecting {cfg.stage0_rounds} heuristic rounds across {cfg.games}...")
        s0 = collect_stage0(pool, cfg, seed=cfg.seed * 1000)
        print(f"  collected {s0['n']:,} decisions in {time.time() - t0:.1f}s")
        fit_input_norm(model, [s0])
        constrain_value_head(model, cfg.value2_max_norm)
        replay.append((0, s0))

        t1 = time.time()
        m0 = train_epochs(model, optimizer, [s0], cfg, device, epochs=cfg.stage0_epochs, rng=rng)
        print(f"  trained {cfg.stage0_epochs} epochs in {time.time() - t1:.1f}s: " + " ".join(f"{k}={v:.4f}" for k, v in m0.items()))
        for k, v in m0.items():
            writer.add_scalar(f"train/{k}", v, 0)

        w0 = export_gen(0)
        snapshots.append(w0)

        if cfg.eval_deals > 0:
            rows_9000 = pool.duel(
                cfg.eval_deals,
                {"kind": "hybrid", "weights": str(w0), "level": "hard"},
                {"kind": "heuristic", "level": "hard"},
                seed=9000,
                mirror=True,
            )
            rows_7777 = pool.duel(
                cfg.eval_deals,
                {"kind": "hybrid", "weights": str(w0), "level": "hard"},
                {"kind": "heuristic", "level": "hard"},
                seed=77777,
                mirror=True,
            )
            duel_9000 = summarize_duel(rows_9000)
            duel_7777 = summarize_duel(rows_7777)
            duel_h = summarize_duel(rows_9000 + rows_7777)
            g_tot: dict[str, list[int]] = {}
            for r in rows_9000 + rows_7777:
                acc = g_tot.setdefault(r["game"], [0, 0])
                acc[0] += r["a_wins"]
                acc[1] += r["b_wins"]
            per_h = " ".join(f"{gn}:{w}-{l}" for gn, (w, l) in g_tot.items())
            print(
                f"  [Eval Gen 0 vs Heuristic Hard (240r)] wr={duel_h['win_rate']:.3f} "
                f"(W={duel_h['a_wins']} L={duel_h['b_wins']} D={duel_h['draws']}, both={duel_h['a_both']}-{duel_h['b_both']}) "
                f"[s9000={duel_9000['win_rate']:.3f} s77777={duel_7777['win_rate']:.3f}] [{per_h}]",
                flush=True,
            )
            writer.add_scalar("eval/vs_heuristic_wr", duel_h["win_rate"], 0)
            writer.add_scalar("eval/vs_heuristic_s9000", duel_9000["win_rate"], 0)
            writer.add_scalar("eval/vs_heuristic_s77777", duel_7777["win_rate"], 0)
            best_wr = duel_h["win_rate"]
            save_hybrid_weights(model, run_dir / "best.safetensors", levels=DEFAULT_LEVELS, k=cfg.k, extra_meta={"gen": "0"})
        # Replace huge Stage 0 buffer with a compact 500-round anchor so RL self-play dominates Gens 1..N!
        if cfg.stage0_rounds > 600:
            anchor_cfg = copy.deepcopy(cfg)
            anchor_cfg.stage0_rounds = 500
            t_anc = time.time()
            s0_anchor = collect_stage0(pool, anchor_cfg, seed=cfg.seed * 1000 + 77)
            print(f"  [Compact Anchor] collected {s0_anchor['n']:,} anchor decisions in {time.time() - t_anc:.1f}s", flush=True)
            replay = [(0, s0_anchor)]
        start_gen = 1

    # ---- Stage 1..N: Pure NN + Simulator Expert Iteration ----
    ref_model: HybridModel | None = None
    if cfg.kl_beta > 0.0:
        ref_model = copy.deepcopy(model).to(device).eval()
        ckpt0 = ckpt_dir / "ckpt_000.pt"
        if ckpt0.exists():
            st0 = torch.load(ckpt0, map_location=device, weights_only=False)
            ref_model.load_state_dict(st0["model"])
        for p in ref_model.parameters():
            p.requires_grad_(False)
        print(f"hybrid_train: frozen KL reference model loaded (kl_beta={cfg.kl_beta})", flush=True)

    for gen in range(start_gen, cfg.iterations + 1):
        # Cosine LR schedule (RL uses 0.45x of Stage-0 LR for stable policy improvement)
        prog = (gen - 1) / max(1, cfg.iterations)
        rl_lr_hi = cfg.lr * 0.45
        lr = cfg.min_lr + 0.5 * (rl_lr_hi - cfg.min_lr) * (1.0 + math.cos(math.pi * prog))
        for pg in optimizer.param_groups:
            pg["lr"] = lr

        prev_weights = snapshots[-1] if snapshots else (run_dir / "latest.safetensors")
        t0 = time.time()
        print(f"\n[Gen {gen}/{cfg.iterations}] Collecting {cfg.rounds_per_iter} Hybrid self-play rounds (lr={lr:.2e})...")
        batch = collect_expert_iteration(pool, prev_weights, snapshots[:-1], cfg, gen, seed=cfg.seed * 100_000 + gen * 1000, rng=rng)
        print(f"  collected {batch['n']:,} decisions in {time.time() - t0:.1f}s")

        replay.append((gen, batch))
        anchor_entries = [(g, b) for (g, b) in replay if g == 0 and gen <= cfg.keep_stage0_until_gen]
        rl_entries = [(g, b) for (g, b) in replay if g > 0]
        max_rl = max(1, cfg.replay_gens - len(anchor_entries))
        replay = anchor_entries + rl_entries[-max_rl:]

        t1 = time.time()
        metrics = train_epochs(model, optimizer, [b for _, b in replay], cfg, device, epochs=cfg.epochs_per_iter, rng=rng, ref_model=ref_model)
        print(f"  trained {cfg.epochs_per_iter} epochs on {sum(b['n'] for _, b in replay):,} samples in {time.time() - t1:.1f}s: " + " ".join(f"{k}={v:.4f}" for k, v in metrics.items()))
        for k, v in metrics.items():
            writer.add_scalar(f"train/{k}", v, gen)
        writer.add_scalar("train/lr", lr, gen)

        wpath = export_gen(gen)
        snapshots.append(wpath)

        if cfg.eval_deals > 0 and gen % cfg.eval_every == 0:
            # Evaluate on TWO fixed disjoint benchmarks (seed=9000 + seed=77777 = 240 mirrored rounds)
            # for low-variance (~2.5% SE) out-of-sample tracking across EXE6, EXE5, and EXE4!
            rows_9000 = pool.duel(
                cfg.eval_deals,
                {"kind": "hybrid", "weights": str(wpath), "level": "hard"},
                {"kind": "heuristic", "level": "hard"},
                seed=9000,
                mirror=True,
            )
            rows_7777 = pool.duel(
                cfg.eval_deals,
                {"kind": "hybrid", "weights": str(wpath), "level": "hard"},
                {"kind": "heuristic", "level": "hard"},
                seed=77777,
                mirror=True,
            )
            duel_9000 = summarize_duel(rows_9000)
            duel_7777 = summarize_duel(rows_7777)
            duel_h = summarize_duel(rows_9000 + rows_7777)
            # Combine per-game totals across both seeds
            g_tot: dict[str, list[int]] = {}
            for r in rows_9000 + rows_7777:
                acc = g_tot.setdefault(r["game"], [0, 0])
                acc[0] += r["a_wins"]
                acc[1] += r["b_wins"]
            per_h = " ".join(f"{gn}:{w}-{l}" for gn, (w, l) in g_tot.items())
            print(
                f"  [Eval Gen {gen} vs Heuristic Hard (240r)] wr={duel_h['win_rate']:.3f} "
                f"(W={duel_h['a_wins']} L={duel_h['b_wins']} D={duel_h['draws']}, both={duel_h['a_both']}-{duel_h['b_both']}) "
                f"[s9000={duel_9000['win_rate']:.3f} s77777={duel_7777['win_rate']:.3f}] [{per_h}]",
                flush=True,
            )
            writer.add_scalar("eval/vs_heuristic_wr", duel_h["win_rate"], gen)
            writer.add_scalar("eval/vs_heuristic_s9000", duel_9000["win_rate"], gen)
            writer.add_scalar("eval/vs_heuristic_s77777", duel_7777["win_rate"], gen)
            if duel_h["win_rate"] >= best_wr:
                best_wr = duel_h["win_rate"]
                save_hybrid_weights(model, run_dir / "best.safetensors", levels=DEFAULT_LEVELS, k=cfg.k, extra_meta={"gen": str(gen)})
                print(f"  -> new best weights saved (vs heuristic 240r wr={best_wr:.3f})", flush=True)

    writer.close()
    print(f"\nhybrid_train: finished {cfg.iterations} iterations; best weights at {run_dir / 'best.safetensors'}")


if __name__ == "__main__":
    main()
