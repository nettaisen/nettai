"""Value-bootstrapped Actor-Critic RL for Fight Policy, Opponent Prediction, and Screen Policy.

Uses a trained HP-aware spatial StateEval (eval_out[:, 1]) to compute per-leg GAE advantages
along exact `leg_lengths` trajectories from pure neural self-play (zero Heuristic Hard).
"""

from __future__ import annotations

import argparse
import json
import time
from pathlib import Path
from typing import Any

import numpy as np
import torch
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
from .paired_grpo import draw_logprob, paired_returns
from .train_state_eval import load_batch_npz, merge_npz_batches, save_batch_npz

TEMPERATURE = 0.65


def load_checkpoint(path: Path, spec, device: torch.device) -> tuple[HybridModel, dict[str, str]]:
    with safe_open(path, framework="pt") as f:
        meta = dict(f.metadata() or {})
    if meta.get("spec_hash") != spec.hash:
        raise ValueError("checkpoint and bridge have different observation specs")
    state = load_file(path)
    arch = json.loads(meta["architecture"])
    cfg = HybridModelConfig(**arch["model"])
    has_se = any(k.startswith("eval_") for k in state)
    has_se_v5 = "eval_film_navi.weight" in state
    has_se_v4 = has_se_v5 or ("eval_film_folder.weight" in state)
    has_se_v3 = has_se_v4 or ("eval_film_ctx.weight" in state)
    has_se_v2 = has_se_v3 or ("eval_lt_fc1.weight" in state)
    eval_hidden = int(state["eval_fc1.weight"].shape[0]) if "eval_fc1.weight" in state else 512
    model = HybridModel(
        spec,
        cfg,
        use_state_eval=has_se,
        use_state_eval_v2=has_se_v2,
        use_state_eval_v3=has_se_v3,
        use_state_eval_v4=has_se_v4,
        use_state_eval_v5=has_se_v5,
        eval_hidden=eval_hidden,
    )
    model.load_state_dict(state, strict=False)
    return model.to(device).eval(), meta


def compute_gae_advantages(
    model: HybridModel,
    batch: dict[str, Any],
    device: torch.device,
    *,
    gamma: float = 0.995,
    lam: float = 0.90,
    terminal_blend: float = 0.25,
    batch_size: int = 1024,
) -> np.ndarray:
    """Compute per-row GAE advantages using StateEval[:, 1] win probability along `leg_lengths`."""
    n = batch["n"]
    phase = batch["phase"]
    leg_lengths = batch["leg_lengths"].astype(np.int64)
    leg_result = batch["leg_result"].astype(np.float32)

    fight_rows = np.flatnonzero(phase == 1)
    v_all = np.zeros(n, dtype=np.float32)
    model.eval()
    with torch.no_grad():
        for s0 in range(0, len(fight_rows), batch_size):
            idx = fight_rows[s0 : s0 + batch_size]
            obs = unpack_csr_batch(batch, idx, model.spec, device)
            if model.use_state_eval_v2:
                win_logit = model.forward_state_eval_lt(obs)[:, 1]
                v = 2.0 * torch.sigmoid(win_logit) - 1.0
            elif model.use_state_eval:
                win_logit = model.forward_state_eval(obs)[:, 1]
                v = 2.0 * torch.sigmoid(win_logit) - 1.0
            else:
                v = model(obs)[0]
            v_all[idx] = v.cpu().numpy()

    adv = np.zeros(n, dtype=np.float32)
    pos = 0
    for ln in leg_lengths:
        end = pos + int(ln)
        if end > n:
            break
        sl_fight = pos + np.flatnonzero(phase[pos:end] == 1)
        if len(sl_fight):
            z = float(leg_result[sl_fight[0]])
            vs = v_all[sl_fight]
            gae = 0.0
            next_v = z
            for t in range(len(sl_fight) - 1, -1, -1):
                delta = gamma * next_v - vs[t]
                gae = delta + gamma * lam * gae
                adv[sl_fight[t]] = gae
                next_v = vs[t]
        pos = end

    if terminal_blend > 0.0 and len(fight_rows):
        pr = paired_returns(
            torch.as_tensor(batch["leg_result"][fight_rows], dtype=torch.float32),
            torch.as_tensor(batch["outcome"][fight_rows], dtype=torch.float32),
            torch.as_tensor(batch["shard"][fight_rows], dtype=torch.long),
        ).numpy()
        gae_f = adv[fight_rows]
        gae_std = float(gae_f.std()) + 1e-6
        pr_std = float(pr.std()) + 1e-6
        adv[fight_rows] = (1.0 - terminal_blend) * ((gae_f - gae_f.mean()) / gae_std) + terminal_blend * (
            (pr - pr.mean()) / pr_std
        )
    return adv


def build_optimizer(
    model: HybridModel,
    lr: float,
    *,
    train_screen: bool,
    unfreeze_all: bool = False,
    screen_lr_mult: float = 0.5,
) -> tuple[torch.optim.Optimizer, list[torch.nn.Parameter]]:
    fast, scr_fast, slow, backbone = [], [], [], []
    fight_heads = ("fight", "opp")
    scr_heads = ("entry", "ptr", "enc.slots.fc1.") if train_screen else ()
    last = tuple(f"blocks.{i}." for i in range(max(0, model.cfg.layers - 3), model.cfg.layers))
    projections = (
        "enc.general.fc1.",
        "enc.objects.fc1.",
        "enc.hand.fc1.",
        "enc.used.fc1.",
        "enc.opp_used.fc1.",
        "enc.own_folder.",
        "enc.forms.fc1.",
    )
    for name, p in model.named_parameters():
        if name.startswith(("eval_", "fl_", "vhand", "value", "hp1", "hp2", "hp_scale")):
            p.requires_grad_(False)
        elif scr_heads and name.startswith(scr_heads):
            scr_fast.append(p.requires_grad_())
        elif name.startswith(fight_heads + projections):
            fast.append(p.requires_grad_())
        elif name.startswith(("ln_f.", "pool_score.", "pool_out.") + last):
            slow.append(p.requires_grad_())
        elif unfreeze_all:
            backbone.append(p.requires_grad_())
        else:
            p.requires_grad_(False)
    groups = [{"params": fast, "lr": lr}, {"params": slow, "lr": lr / 5.0}]
    if scr_fast:
        groups.append({"params": scr_fast, "lr": lr * screen_lr_mult})
    if backbone:
        groups.append({"params": backbone, "lr": lr / 8.0})
    opt = torch.optim.AdamW(groups, weight_decay=1e-3)
    return opt, fast + scr_fast + slow + backbone


def collect_sp_shards(args, spec, overrides: dict[str, Any]) -> list[Path]:
    import nettai_gym

    data_dir = args.output / "data"
    data_dir.mkdir(parents=True, exist_ok=True)
    arc = str(args.competitive_archive) if getattr(args, "competitive_archive", None) else None
    pool = nettai_gym.HybridPool(
        GAMES,
        threads=args.threads,
        max_fight_ticks=72000,
        competitive_share=getattr(args, "competitive_share", 0.5),
        competitive_archive=arc,
    )

    learner_explore = agent(args.base, greedy=False, temperature=args.temperature, **overrides)
    learner_greedy = agent(args.base, **overrides)
    opponents = [learner_greedy] + [agent(p, **overrides) for p in args.league] + [
        agent(args.base, greedy=False, temperature=0.85, prior=max(0.02, float(overrides.get("prior", 0.01)) * 2.0), **overrides)
    ]

    paths = [data_dir / f"selfplay_{i}.npz" for i in range(args.shards)]
    for i, p in enumerate(paths):
        if p.exists():
            print(f"[reuse] {p}", flush=True)
            continue
        t0 = time.monotonic()
        sd = args.seed + i * 197
        mirror = (i % 2 == 1)
        b = pool.collect_paired_selfplay(
            args.deals,
            learner_explore,
            opponents[0],
            extra_opponents=opponents[1:],
            seed=sd,
            retries=3,
            delay=(8, 8),
            k=4,
            fight_sample_rate=0.35,
            judged_cost=0.0,
            mirror=mirror,
        )
        save_batch_npz(p, b, {"seed": np.int64(sd)})
        st = b["stats"]
        print(
            f"[sp {i}] {args.deals} deals (mirror={mirror}) -> {b['n']:,} rows "
            f"(completed={st['completed']}, s0={st['seat0_wins']}, s1={st['seat1_wins']}) in {time.monotonic()-t0:.1f}s",
            flush=True,
        )
    return paths


def main() -> None:
    import nettai_gym

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--league", nargs="*", type=Path, default=[])
    parser.add_argument("--reuse-dir", type=Path, default=None, help="Reuse selfplay_*.npz from an existing data dir")
    parser.add_argument("--critic-weights", type=Path, default=None, help="Optional separate StateEval checkpoint for GAE win_logit")
    parser.add_argument("--overrides", type=str, default="{}")
    parser.add_argument("--threads", type=int, default=96)
    parser.add_argument("--seed", type=int, default=510000)
    parser.add_argument("--shards", type=int, default=4)
    parser.add_argument("--deals", type=int, default=160)
    parser.add_argument("--temperature", type=float, default=TEMPERATURE)
    parser.add_argument("--gamma", type=float, default=0.995)
    parser.add_argument("--lam", type=float, default=0.90)
    parser.add_argument("--terminal-blend", type=float, default=0.25)
    parser.add_argument("--lr", type=float, default=8e-5)
    parser.add_argument("--kl", type=float, default=0.04)
    parser.add_argument("--ppo-weight", type=float, default=1.0, help="weight on GAE-PPO policy gradient loss")
    parser.add_argument("--distill-search-weight", type=float, default=0.0, help="AlphaZero search-policy distillation weight on winning pi_fight rows")
    parser.add_argument("--opp-move-weight", type=float, default=0.0, help="conditional directional opp_logits CE weight on moving frames (olbl >= 4, keeps stand/move marginal calibrated)")
    parser.add_argument("--screen-kl", type=float, default=0.05, help="KL anchor on legal screen logits to prevent screen-head drift")
    parser.add_argument("--screen-lr-mult", type=float, default=0.5, help="LR multiplier for screen heads (entry/ptr/slots)")
    parser.add_argument("--epochs", type=int, default=4)
    parser.add_argument("--batch-size", type=int, default=256)
    parser.add_argument("--train-screen", action="store_true")
    parser.add_argument("--unfreeze-all", action="store_true", help="Also fine-tune lower Transformer blocks, encoders, and names at lr/8")
    parser.add_argument("--extra-aux-dirs", nargs="*", type=Path, default=[], help="Earlier-gen data dirs to include in opp/screen supervised aux training")
    parser.add_argument("--competitive-share", type=float, default=0.5, help="Fraction of self-play deals using procedural high-synergy competitive builds")
    parser.add_argument("--competitive-archive", type=Path, default=None, help="Directory containing evolved exe6/exe5/exe4.toml build archives")
    args = parser.parse_args()

    args.output.mkdir(parents=True, exist_ok=True)
    overrides = json.loads(args.overrides)
    spec = parse_hybrid_spec(nettai_gym.hybrid_spec())
    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    torch.manual_seed(args.seed)
    np.random.seed(args.seed)

    if args.reuse_dir is not None:
        sp_paths = sorted(args.reuse_dir.glob("selfplay_*.npz"))
        if not sp_paths:
            raise FileNotFoundError(f"no selfplay_*.npz found in {args.reuse_dir}")
        print(f"Reusing {len(sp_paths)} selfplay shards from {args.reuse_dir}", flush=True)
    else:
        sp_paths = collect_sp_shards(args, spec, overrides)

    if len(sp_paths) >= 2:
        train_batch = merge_npz_batches([load_batch_npz(p, spec) for p in sp_paths[:-1]], spec)
        val_batch = load_batch_npz(sp_paths[-1], spec)
    else:
        train_batch = load_batch_npz(sp_paths[0], spec)
        val_batch = train_batch

    model, meta = load_checkpoint(args.base, spec, device)
    print(f"Loaded {args.base} on {device} (use_state_eval={model.use_state_eval})", flush=True)

    # Compute value-bootstrapped GAE advantages on train batch
    t0 = time.monotonic()
    if args.critic_weights is not None:
        critic_m, _ = load_checkpoint(args.critic_weights, spec, device)
    else:
        critic_m = model
    adv_all = compute_gae_advantages(
        critic_m,
        train_batch,
        device,
        gamma=args.gamma,
        lam=args.lam,
        terminal_blend=args.terminal_blend,
    )
    if args.critic_weights is not None:
        del critic_m
    print(f"Computed GAE advantages in {time.monotonic()-t0:.1f}s", flush=True)

    aux_batches = [train_batch]
    for d in args.extra_aux_dirs:
        for p in sorted(d.glob("selfplay_*.npz")):
            aux_batches.append(load_batch_npz(p, spec))
    aux_batch = merge_npz_batches(aux_batches, spec) if len(aux_batches) > 1 else train_batch
    aux_gather = gatherer(aux_batch, spec, device) if len(aux_batches) > 1 else None

    varied = np.exp(train_batch["draw_logits"]).sum(1) > 1.001
    rows = np.flatnonzero((train_batch["phase"] == 1) & (train_batch["draw_scale"] > 0) & varied)
    aux_opp = np.flatnonzero((aux_batch["phase"] == 1) & (aux_batch["opp_action"] >= 0))
    scr_rows = np.flatnonzero((aux_batch["phase"] == 2) & (aux_batch["pi_screen"].sum(1) > 0.5))
    has_pi_fight = "pi_fight" in aux_batch and "pi_fight" in val_batch
    if has_pi_fight:
        # Positive-filtered AlphaZero Expert Iteration: distill search decisions from non-losing legs
        # so tactical search improvements (`fire_a`, dodges, `B+Back`, spacing) transfer cleanly without
        # imitating losing blunders.
        fdist_rows = np.flatnonzero(
            (aux_batch["phase"] == 1)
            & (aux_batch["pi_fight"].sum(1) > 0.5)
            & (aux_batch["leg_result"] >= 0.0)
        )
        val_fdist = np.flatnonzero(
            (val_batch["phase"] == 1)
            & (val_batch["pi_fight"].sum(1) > 0.5)
            & (val_batch["leg_result"] >= 0.0)
        )
    else:
        fdist_rows = np.empty(0, dtype=np.int64)
        val_fdist = np.empty(0, dtype=np.int64)
    val_opp = np.flatnonzero((val_batch["phase"] == 1) & (val_batch["opp_action"] >= 0))
    val_scr = np.flatnonzero((val_batch["phase"] == 2) & (val_batch["pi_screen"].sum(1) > 0.5))
    print(
        f"Train stochastic fight rows: {len(rows):,} | search-distill fight rows: {len(fdist_rows):,} | "
        f"aux opp rows: {len(aux_opp):,} | aux screen rows: {len(scr_rows):,}",
        flush=True,
    )
    if not len(rows):
        raise ValueError("no stochastic fight rows available")

    scale = torch.as_tensor(train_batch["draw_scale"][rows], dtype=torch.float32, device=device)[:, None]
    draws = torch.as_tensor(train_batch["draw_logits"][rows], dtype=torch.float32, device=device)
    actions = torch.as_tensor(train_batch["draw_action"][rows], dtype=torch.long, device=device)
    raw_adv = adv_all[rows]
    adv_t = torch.as_tensor(
        np.clip((raw_adv - raw_adv.mean()) / (raw_adv.std() + 1e-6), -3.0, 3.0),
        dtype=torch.float32,
        device=device,
    )
    old_lp = draws.log_softmax(1).gather(1, actions[:, None]).squeeze(1)

    gather = gatherer(train_batch, spec, device)
    if aux_gather is None:
        aux_gather = gather
    model.eval()
    ref_logits = torch.empty_like(draws)
    with torch.no_grad():
        for s0 in range(0, len(rows), 512):
            sl = slice(s0, s0 + 512)
            ref_logits[sl] = model(gather(rows[sl]))[2]
    ref_std = ref_logits.std().detach()

    # Precompute reference screen probabilities on scr_rows for screen KL anchoring
    ref_scr_probs = None
    if args.train_screen and len(scr_rows) and args.screen_kl > 0.0:
        n_scr_cols = aux_batch["pi_screen"].shape[1]
        ref_scr_probs = torch.empty((len(scr_rows), n_scr_cols), dtype=torch.float32, device=device)
        with torch.no_grad():
            for s0 in range(0, len(scr_rows), 512):
                sl = slice(s0, s0 + 512)
                idx = scr_rows[sl]
                r_sl = model(aux_gather(idx))[4]
                r_leg = torch.as_tensor(aux_batch["legal_screen"][idx], dtype=torch.bool, device=device)
                r_sl = r_sl.masked_fill(~r_leg, -1e9)
                ref_scr_probs[sl] = F.softmax(r_sl, dim=-1)

    # Check initial val opp, search-distill fight, & screen accuracy
    def eval_val() -> tuple[float, float, float, float, float, float]:
        model.eval()
        g_val = gatherer(val_batch, spec, device)
        ce_sum, hits, tot = 0.0, 0, 0
        dir_hits, dir_tot = 0, 0
        f_ce, f_hits, f_tot = 0.0, 0, 0
        with torch.no_grad():
            for s0 in range(0, len(val_opp), 512):
                idx = val_opp[s0 : s0 + 512]
                opp = model(g_val(idx))[3]
                lbl = torch.as_tensor(val_batch["opp_action"][idx], dtype=torch.long, device=device)
                ce_sum += float(F.cross_entropy(opp, lbl, reduction="sum").item())
                hits += int((opp.argmax(-1) == lbl).sum().item())
                tot += len(idx)
                mv = lbl >= 4
                if bool(mv.any()):
                    pred_dir = (opp[mv, 4:].argmax(-1) // 4)
                    true_dir = ((lbl[mv] - 4) // 4)
                    dir_hits += int((pred_dir == true_dir).sum().item())
                    dir_tot += int(mv.sum().item())
            for s0 in range(0, len(val_fdist), 512):
                idx = val_fdist[s0 : s0 + 512]
                fl = model(g_val(idx))[2]
                f_pi = torch.as_tensor(val_batch["pi_fight"][idx], dtype=torch.float32, device=device)
                f_lsm = F.log_softmax(fl, dim=-1)
                f_ce += float((-(f_pi * f_lsm.clamp(min=-20.0)).sum(dim=-1)).sum().item())
                f_hits += int((fl.argmax(-1) == f_pi.argmax(-1)).sum().item())
                f_tot += len(idx)
            s_ce, s_tot = 0.0, 0
            for s0 in range(0, len(val_scr), 512):
                idx = val_scr[s0 : s0 + 512]
                sl = model(g_val(idx))[4]
                s_pi = torch.as_tensor(val_batch["pi_screen"][idx], dtype=torch.float32, device=device)
                s_leg = torch.as_tensor(val_batch["legal_screen"][idx], dtype=torch.bool, device=device)
                sl = sl.masked_fill(~s_leg, -1e9)
                s_lsm = F.log_softmax(sl, dim=-1)
                s_ce += float((-(s_pi * s_lsm.clamp(min=-20.0)).sum(dim=-1)).sum().item())
                s_tot += len(idx)
        return (
            ce_sum / max(tot, 1),
            hits / max(tot, 1),
            dir_hits / max(dir_tot, 1),
            s_ce / max(s_tot, 1),
            f_ce / max(f_tot, 1),
            f_hits / max(f_tot, 1),
        )

    v_ce0, v_acc0, v_dacc0, v_sce0, v_fce0, v_facc0 = eval_val()
    print(
        f"Baseline val opp: ce={v_ce0:.4f} acc={v_acc0:.3%} dir_acc={v_dacc0:.3%} | val scr_ce={v_sce0:.4f} | "
        f"val f_ce={v_fce0:.4f} f_acc={v_facc0:.3%}",
        flush=True,
    )

    opt, params = build_optimizer(
        model,
        args.lr,
        train_screen=args.train_screen,
        unfreeze_all=args.unfreeze_all,
        screen_lr_mult=args.screen_lr_mult,
    )
    rng = np.random.default_rng(args.seed + 7)
    bs = args.batch_size
    steps_per_ep = (len(rows) + bs - 1) // bs
    sched = torch.optim.lr_scheduler.CosineAnnealingLR(
        opt, T_max=max(1, args.epochs * steps_per_ep), eta_min=args.lr * 0.15
    )
    # Step screen loss at 1.0x pass per epoch (avoid 8x+ oversampling overfit of entry/ptr heads)
    scr_steps_per_ep = max(1, (len(scr_rows) + bs - 1) // bs) if (args.train_screen and len(scr_rows)) else 0
    scr_stride = max(1, steps_per_ep // scr_steps_per_ep) if scr_steps_per_ep else 0

    best_score = float("inf")
    best_state: dict[str, torch.Tensor] | None = None

    for ep in range(1, args.epochs + 1):
        model.train()
        order = rng.permutation(len(rows))
        opp_order = rng.choice(aux_opp, size=len(rows), replace=len(aux_opp) < len(rows))
        use_fdist = args.distill_search_weight > 0.0 and len(fdist_rows) > 0
        fdist_order = rng.choice(fdist_rows, size=len(rows), replace=len(fdist_rows) < len(rows)) if use_fdist else None
        scr_perm = rng.permutation(len(scr_rows)) if scr_steps_per_ep else None
        scr_cursor = 0
        kls, clips, pols, opps, skls, fds = [], [], [], [], [], []
        for step_i, s0 in enumerate(range(0, len(rows), bs)):
            idx = order[s0 : s0 + bs]
            obs = gather(rows[idx])
            logits = model(obs)[2]
            ref = ref_logits[idx]
            lp = draw_logprob(draws[idx], actions[idx], scale[idx], logits, ref)
            ratio = (lp - old_lp[idx]).clamp(-5.0, 5.0).exp()
            a = adv_t[idx]
            pol_loss = -torch.minimum(ratio * a, ratio.clamp(0.85, 1.15) * a).mean()
            kl_loss = F.kl_div(logits.log_softmax(-1), ref.softmax(-1), reduction="batchmean")
            scale_loss = (logits.std() - ref_std).square()

            # Auxiliary opponent prediction + name-dropout invariance
            orows = opp_order[s0 : s0 + bs]
            oobs = aux_gather(orows)
            olbl = torch.as_tensor(aux_batch["opp_action"][orows], dtype=torch.long, device=device)
            with torch.no_grad():
                teacher = model(oobs)[2].softmax(-1)
            _, _, dropped, opp_out, _ = model(oobs, name_dropout=0.25)
            inv_loss = F.kl_div(dropped.log_softmax(-1), teacher, reduction="batchmean")
            opp_loss = F.cross_entropy(opp_out, olbl)
            if args.opp_move_weight > 0.0:
                mv = olbl >= 4
                if bool(mv.any()):
                    opp_dir_loss = F.cross_entropy(opp_out[mv, 4:], olbl[mv] - 4)
                    opp_loss = opp_loss + args.opp_move_weight * opp_dir_loss

            loss = args.ppo_weight * pol_loss + args.kl * kl_loss + 0.015 * scale_loss + 0.25 * opp_loss + 0.08 * inv_loss

            if fdist_order is not None:
                fdrows = fdist_order[s0 : s0 + bs]
                fdobs = aux_gather(fdrows)
                fd_logits = model(fdobs)[2]
                fd_pi = torch.as_tensor(aux_batch["pi_fight"][fdrows], dtype=torch.float32, device=device)
                fd_lsm = F.log_softmax(fd_logits, dim=-1)
                fd_loss = -(fd_pi * fd_lsm.clamp(min=-20.0)).sum(dim=-1).mean()
                fds.append(float(fd_loss.detach().item()))
                loss = loss + args.distill_search_weight * fd_loss

            if scr_perm is not None and (step_i % scr_stride == 0) and scr_cursor < len(scr_perm):
                s_loc = scr_perm[scr_cursor : scr_cursor + bs]
                scr_cursor += bs
                srows = scr_rows[s_loc]
                sobs = aux_gather(srows)
                s_logits = model(sobs)[4]
                s_pi = torch.as_tensor(aux_batch["pi_screen"][srows], dtype=torch.float32, device=device)
                s_leg = torch.as_tensor(aux_batch["legal_screen"][srows], dtype=torch.bool, device=device)
                s_logits = s_logits.masked_fill(~s_leg, -1e9)
                s_lsm = F.log_softmax(s_logits, dim=-1)
                s_loss = -(s_pi * s_lsm.clamp(min=-20.0)).sum(dim=-1).mean()
                s_kl_term = 0.0
                if ref_scr_probs is not None:
                    r_p = ref_scr_probs[s_loc]
                    s_kl = (r_p * (r_p.clamp(min=1e-8).log() - s_lsm.clamp(min=-20.0))).sum(dim=-1).mean()
                    skls.append(float(s_kl.detach().item()))
                    s_kl_term = args.screen_kl * s_kl
                loss = loss + 0.35 * s_loss + s_kl_term

            opt.zero_grad(set_to_none=True)
            loss.backward()
            torch.nn.utils.clip_grad_norm_(params, 1.0, error_if_nonfinite=True)
            opt.step()
            sched.step()

            kls.append(float(kl_loss.detach().item()))
            clips.append(float(((ratio.detach() - 1.0).abs() > 0.15).float().mean().item()))
            pols.append(float(pol_loss.detach().item()))
            opps.append(float(opp_loss.detach().item()))

        v_ce, v_acc, v_dacc, v_sce, v_fce, v_facc = eval_val()
        sel_score = (
            v_ce
            + (0.5 * v_sce if args.train_screen else 0.0)
            + (0.4 * v_fce if (args.distill_search_weight > 0.0 and len(val_fdist) > 0) else 0.0)
        )
        mark = ""
        if sel_score < best_score:
            best_score = sel_score
            best_state = {k: v.detach().cpu().clone() for k, v in model.state_dict().items()}
            mark = " *BEST*"
        skl_str = f" skl={np.mean(skls):.4f}" if skls else ""
        fd_str = f" fd={np.mean(fds):.4f}" if fds else ""
        vf_str = f" f_ce={v_fce:.4f}({v_facc:.2%})" if len(val_fdist) else ""
        print(
            f"ep {ep:2d}/{args.epochs} | pol={np.mean(pols):+.4f} kl={np.mean(kls):.5f}{skl_str}{fd_str} "
            f"clip={np.mean(clips):.2%} opp_ce={np.mean(opps):.4f} | VAL opp ce={v_ce:.4f} acc={v_acc:.3%} dir={v_dacc:.3%} scr_ce={v_sce:.4f}{vf_str}{mark}",
            flush=True,
        )

    if best_state is not None:
        model.load_state_dict(best_state)
        print(f"Restored best val checkpoint (score={best_score:.4f})", flush=True)

    levels = json.loads(meta["levels"]) if "levels" in meta else DEFAULT_LEVELS
    k_val = int(meta.get("k", 4))
    out_path = args.output / "policy_ac.safetensors"
    save_hybrid_weights(model.cpu(), out_path, levels=levels, k=k_val)
    print(f"Saved {out_path}", flush=True)


if __name__ == "__main__":
    main()
