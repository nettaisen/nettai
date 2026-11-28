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
    res_v_ridge: float = 0.5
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


def train_epochs(
    model: HybridModel,
    optimizer: torch.optim.Optimizer,
    shards: list[dict[str, Any]],
    cfg: HybridTrainConfig,
    device: torch.device,
    epochs: int,
    rng: np.random.Generator,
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

            # Compute multi-task losses in float32 for numerical stability (masked -inf softmax, MSE).
            value = value.float()
            hp_pred = hp_pred.float()
            fight_logits = fight_logits.float()
            opp_logits = opp_logits.float()
            screen_logits = screen_logits.float()
            res_v = model._last_res_v.float()

            # Value target: blend outcome with search root value when finite, plus strong ridge
            # regularization on the non-HP residual logit so `res_v` stays calibrated and cannot
            # overpower realized damage with spurious Stage-0 correlations.
            has_sv = torch.isfinite(sv)
            v_target = torch.where(has_sv, (1.0 - cfg.value_blend) * outcome + cfg.value_blend * sv, outcome)
            loss_v = F.mse_loss(value, v_target) + cfg.res_v_ridge * res_v.pow(2).mean()
            total_loss = cfg.w_value * loss_v

            with torch.no_grad():
                ep_sums["value_loss"] += loss_v.detach()
                ep_cnts["value_loss"] += 1
                ep_sums["value_mae"] += (value.detach() - outcome).abs().mean()
                ep_cnts["value_mae"] += 1

            # Fight heads (phase == 1)
            is_fight = phase == 1
            if is_fight.any():
                fl = fight_logits[is_fight]
                pf = pi_fight[is_fight]
                log_p = F.log_softmax(fl, dim=-1)
                loss_f = -(pf * log_p).sum(dim=-1).mean()
                total_loss = total_loss + cfg.w_fight * loss_f
                with torch.no_grad():
                    ep_sums["fight_loss"] += loss_f.detach()
                    ep_cnts["fight_loss"] += 1
                    ep_sums["fight_acc"] += (fl.detach().argmax(-1) == pf.argmax(-1)).float().mean()
                    ep_cnts["fight_acc"] += 1

                # Realized 40-tick HP delta auxiliary target
                valid_hp = is_fight & torch.isfinite(hp_tgt)
                if valid_hp.any():
                    loss_hp = F.smooth_l1_loss(hp_pred[valid_hp], hp_tgt[valid_hp])
                    total_loss = total_loss + cfg.w_hp * loss_hp
                    with torch.no_grad():
                        ep_sums["hp_loss"] += loss_hp.detach()
                        ep_cnts["hp_loss"] += 1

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
                sv_s = sv[is_screen]
                out_s = outcome[is_screen]
                valid_row = ls.any(dim=-1) & (ps.sum(dim=-1) > 0.5)
                if valid_row.any():
                    sl_v = sl[valid_row].masked_fill(~ls[valid_row], float("-inf"))
                    ps_v = ps[valid_row]
                    log_ps = F.log_softmax(sl_v, dim=-1)
                    log_ps = torch.where(ls[valid_row], log_ps, torch.zeros_like(log_ps))
                    per_row = -(ps_v * log_ps).sum(dim=-1)
                    # During Expert Iteration (finite search value), reinforce winning-round screen
                    # choices slightly more strongly than losing-round choices.
                    is_ei = torch.isfinite(sv_s[valid_row])
                    row_w = torch.where(is_ei, (1.0 + 0.35 * out_s[valid_row]).clamp(0.5, 1.5), torch.ones_like(per_row))
                    loss_s = (per_row * row_w).sum() / row_w.sum().clamp_min(1.0)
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
            with torch.no_grad():
                ep_sums["loss"] += total_loss.detach()
                ep_cnts["loss"] += 1

        # Sync metrics once per epoch (no per-batch GPU sync stalls).
        ep_avg = {k: (float(ep_sums[k].item()) / ep_cnts[k] if ep_cnts[k] else 0.0) for k in metric_keys}
        for k in metric_keys:
            all_sums[k] += float(ep_sums[k].item())
            all_cnts[k] += ep_cnts[k]
        print(
            f"    epoch {ep + 1}/{epochs} ({time.time() - ep_t0:.1f}s): "
            f"loss={ep_avg['loss']:.4f} v_mae={ep_avg['value_mae']:.4f} "
            f"fight_acc={ep_avg['fight_acc']:.3f} opp_acc={ep_avg['opp_acc']:.3f} screen_acc={ep_avg['screen_acc']:.3f}",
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
    train_overrides = {
        "temperature": cfg.search_temp,
        "greedy": False,
        "epsilon": 0.03,
        "candidates": cfg.train_candidates,
        "opp_branches": cfg.train_opp_branches,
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
    # 3. Anchor matches vs heuristic (only learner seat records!)
    if n_anchor > 0:
        batches.append(
            pool.collect(
                rounds=n_anchor,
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
            start_gen = int(state["gen"]) + 1
            best_wr = float(state.get("best_wr", -1.0))
            snapshots = sorted(weights_dir.glob("gen_*.safetensors"))
            print(f"hybrid_train: resumed from {latest.name} (next gen={start_gen}, best_wr={best_wr:.3f})")

    replay: list[tuple[int, dict[str, Any]]] = []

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
        replay.append((0, s0))

        t1 = time.time()
        m0 = train_epochs(model, optimizer, [s0], cfg, device, epochs=cfg.stage0_epochs, rng=rng)
        print(f"  trained {cfg.stage0_epochs} epochs in {time.time() - t1:.1f}s: " + " ".join(f"{k}={v:.4f}" for k, v in m0.items()))
        for k, v in m0.items():
            writer.add_scalar(f"train/{k}", v, 0)

        w0 = export_gen(0)
        snapshots.append(w0)

        if cfg.eval_deals > 0:
            duel_h = summarize_duel(
                pool.duel(
                    cfg.eval_deals,
                    {"kind": "hybrid", "weights": str(w0), "level": "hard"},
                    {"kind": "heuristic", "level": "hard"},
                    seed=9000,
                    mirror=True,
                )
            )
            print(
                f"  [Eval Gen 0 vs Heuristic Hard] wr={duel_h['win_rate']:.3f} "
                f"(W={duel_h['a_wins']} L={duel_h['b_wins']} D={duel_h['draws']}, "
                f"both={duel_h['a_both']}-{duel_h['b_both']}, split={duel_h['split']})"
            )
            writer.add_scalar("eval/vs_heuristic_wr", duel_h["win_rate"], 0)
            best_wr = duel_h["win_rate"]
            save_hybrid_weights(model, run_dir / "best.safetensors", levels=DEFAULT_LEVELS, k=cfg.k, extra_meta={"gen": "0"})
        start_gen = 1

    # ---- Stage 1..N: Pure NN + Simulator Expert Iteration ----
    for gen in range(start_gen, cfg.iterations + 1):
        # Cosine LR schedule
        prog = (gen - 1) / max(1, cfg.iterations)
        lr = cfg.min_lr + 0.5 * (cfg.lr - cfg.min_lr) * (1.0 + math.cos(math.pi * prog))
        for pg in optimizer.param_groups:
            pg["lr"] = lr

        prev_weights = snapshots[-1] if snapshots else (run_dir / "latest.safetensors")
        t0 = time.time()
        print(f"\n[Gen {gen}/{cfg.iterations}] Collecting {cfg.rounds_per_iter} Hybrid self-play rounds (lr={lr:.2e})...")
        batch = collect_expert_iteration(pool, prev_weights, snapshots[:-1], cfg, gen, seed=cfg.seed * 100_000 + gen * 1000, rng=rng)
        print(f"  collected {batch['n']:,} decisions in {time.time() - t0:.1f}s")

        replay.append((gen, batch))
        # Drop Stage 0 bootstrap data once we've moved past `keep_stage0_until_gen`
        replay = [(g, b) for (g, b) in replay if not (g == 0 and gen > cfg.keep_stage0_until_gen)]
        if len(replay) > cfg.replay_gens:
            replay = replay[-cfg.replay_gens :]

        t1 = time.time()
        metrics = train_epochs(model, optimizer, [b for _, b in replay], cfg, device, epochs=cfg.epochs_per_iter, rng=rng)
        print(f"  trained {cfg.epochs_per_iter} epochs on {sum(b['n'] for _, b in replay):,} samples in {time.time() - t1:.1f}s: " + " ".join(f"{k}={v:.4f}" for k, v in metrics.items()))
        for k, v in metrics.items():
            writer.add_scalar(f"train/{k}", v, gen)
        writer.add_scalar("train/lr", lr, gen)

        wpath = export_gen(gen)
        snapshots.append(wpath)

        if cfg.eval_deals > 0 and gen % cfg.eval_every == 0:
            duel_h = summarize_duel(
                pool.duel(
                    cfg.eval_deals,
                    {"kind": "hybrid", "weights": str(wpath), "level": "hard"},
                    {"kind": "heuristic", "level": "hard"},
                    seed=9000 + gen,
                    mirror=True,
                )
            )
            per_h = " ".join(f"{g['game']}:{g['a_wins']}-{g['b_wins']}" for g in duel_h["per_game"])
            print(
                f"  [Eval Gen {gen} vs Heuristic Hard] wr={duel_h['win_rate']:.3f} "
                f"(W={duel_h['a_wins']} L={duel_h['b_wins']} D={duel_h['draws']}, both={duel_h['a_both']}-{duel_h['b_both']}) [{per_h}]",
                flush=True,
            )
            duel_prev = summarize_duel(
                pool.duel(
                    cfg.eval_deals,
                    {"kind": "hybrid", "weights": str(wpath), "level": "hard"},
                    {"kind": "hybrid", "weights": str(prev_weights), "level": "hard"},
                    seed=19000 + gen,
                    mirror=True,
                )
            )
            print(
                f"  [Eval Gen {gen} vs Gen {gen-1}]      wr={duel_prev['win_rate']:.3f} "
                f"(W={duel_prev['a_wins']} L={duel_prev['b_wins']} D={duel_prev['draws']}, both={duel_prev['a_both']}-{duel_prev['b_both']})",
                flush=True,
            )
            writer.add_scalar("eval/vs_heuristic_wr", duel_h["win_rate"], gen)
            writer.add_scalar("eval/vs_prev_wr", duel_prev["win_rate"], gen)
            if duel_h["win_rate"] >= best_wr:
                best_wr = duel_h["win_rate"]
                save_hybrid_weights(model, run_dir / "best.safetensors", levels=DEFAULT_LEVELS, k=cfg.k, extra_meta={"gen": str(gen)})
                print(f"  -> new best weights saved (vs heuristic wr={best_wr:.3f})")

    writer.close()
    print(f"\nhybrid_train: finished {cfg.iterations} iterations; best weights at {run_dir / 'best.safetensors'}")


if __name__ == "__main__":
    main()
