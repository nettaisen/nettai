"""Paired-deal fight policy updates with a frozen FastLeaf and a self-play league."""

from __future__ import annotations

import argparse
import json
from pathlib import Path

import numpy as np
import torch
import torch.nn.functional as F
from safetensors import safe_open
from safetensors.torch import load_file, save_file

from .evaluate import GAMES, SP, agent, evaluate
from .exposure import exposure
from .hybrid_model import HybridModel, HybridModelConfig, parse_hybrid_spec
from .observations import gatherer

TEMPERATURE = 0.65


def load_policy(path, spec, device):
    with safe_open(path, framework="pt") as f:
        meta = f.metadata()
    if meta["spec_hash"] != spec.hash:
        raise ValueError("checkpoint and bridge have different observations")
    state = load_file(path)
    config = HybridModelConfig(**json.loads(meta["architecture"])["model"])
    model = HybridModel(spec, config)
    model.load_state_dict(state)
    return model.to(device).eval().requires_grad_(False), meta


def collect(pool, incumbent, league, seed, deals, cadence, *, terminal=False, mirror=False):
    learner = agent(incumbent, greedy=False, temperature=TEMPERATURE)
    # Sample several previous champions without replacement.
    history = np.random.default_rng(seed).permutation(league)[:3]
    opponents = [agent(incumbent), *(agent(p) for p in history),
                 agent(incumbent, greedy=False, temperature=0.85, prior=0.02)]
    batch = pool.collect_paired_selfplay(
        deals, learner, opponents[0], extra_opponents=opponents[1:], seed=seed, retries=3,
        delay=(8, 8), k=cadence, fight_sample_rate=0.35 if terminal else 0.30,
        judged_cost=0.0 if terminal else 0.75, mirror=mirror,
    )
    if batch["stats"]["completed"] != deals * 2:
        raise RuntimeError(f"incomplete paired deals for seed {seed}: {batch['stats']}")
    if batch["stats"].get("truncated", 0):
        print(f"Discarded incomplete pairs and drew replacements: {batch['stats']}", flush=True)
    counts = np.bincount(batch["shard"], minlength=len(opponents))
    for i, opponent in enumerate(opponents):
        n = deals // len(opponents) + (i < deals % len(opponents))
        if n:
            print(f"{n} paired deals vs {opponent}, {counts[i]} samples", flush=True)
    return batch


def action_logprob(logits, mask, action):
    values = (logits / TEMPERATURE).masked_fill(~mask, -torch.inf)
    return F.log_softmax(values, -1).gather(1, action[:, None]).squeeze(1)


def fight_optimizer(model, rate, *, predict_opponent):
    fast, slow = [], []
    heads = ("fight", "opp") if predict_opponent else ("fight",)
    last = tuple(f"blocks.{i}." for i in range(max(0, model.cfg.layers - 3), model.cfg.layers))
    projections = tuple(f"enc.{name}.fc1." for name in ("objects", "hand", "slots", "used", "opp_used"))
    for name, p in model.named_parameters():
        if name.startswith(heads + projections):
            fast.append(p.requires_grad_())
        elif name.startswith(("ln_f.", "pool_score.", "pool_out.") + last):
            slow.append(p.requires_grad_())
        else:
            p.requires_grad_(False)
    opt = torch.optim.AdamW([{"params": fast, "lr": rate}, {"params": slow, "lr": rate / 5}], weight_decay=1e-3)
    return opt, fast + slow


def update(model, anchor, batch, seed, rate=1e-4, epochs=3, size=256):
    device = next(model.parameters()).device
    spec = model.spec
    opt, parameters = fight_optimizer(model, rate, predict_opponent=True)
    safe = batch["safe_fight_mask"]
    fight = batch["phase"] == 1
    on = np.flatnonzero(fight & (safe != 0))
    aux = np.flatnonzero(fight & (batch["opp_action"] >= 0))
    if not len(on) or not len(aux):
        raise ValueError("no eligible paired fight decisions")
    masks = (safe[on, None] >> np.arange(spec.fight_actions, dtype=np.uint32)) & 1
    actions = batch["pi_fight"][on].argmax(1)
    if not masks[np.arange(len(actions)), actions].all():
        raise ValueError("recorded action outside the sampling mask")
    masks = torch.as_tensor(masks, device=device, dtype=torch.bool)
    actions = torch.as_tensor(actions, device=device)
    raw = 0.55 * batch["outcome"][on] + 0.45 * np.clip(batch["hp_delta"][on] / 0.08, -1.5, 1.5)
    adv = torch.as_tensor(np.clip((raw - raw.mean()) / (raw.std() + 1e-6), -2.5, 2.5), device=device)

    # The starting policy generated these exact samples. Cache both fixed distributions once.
    model.eval()
    gather = gatherer(batch, spec, device)
    old = torch.empty(len(on), device=device)
    reference = torch.empty((len(on), spec.fight_actions), device=device)
    with torch.no_grad():
        for start in range(0, len(on), size):
            sl = slice(start, start + size)
            obs = gather(on[sl])
            old[sl] = action_logprob(model(obs)[2], masks[sl], actions[sl])
            reference[sl] = anchor(obs)[2].softmax(-1)
    rng = np.random.default_rng(seed)
    for epoch in range(epochs):
        model.train()
        order = rng.permutation(len(on))
        opponents = rng.choice(aux, len(on), replace=len(aux) < len(on))
        stats = []
        for start in range(0, len(on), size):
            idx = order[start:start + size]
            obs = gather(on[idx])
            logits = model(obs)[2]
            lp = action_logprob(logits, masks[idx], actions[idx])
            ratio = (lp - old[idx]).clamp(-5, 5).exp()
            policy = -torch.minimum(ratio * adv[idx], ratio.clamp(0.85, 1.15) * adv[idx]).mean()
            kl = F.kl_div(logits.log_softmax(-1), reference[idx], reduction="batchmean")
            scale = (logits.std() - 11.28).square()

            # Drop names only for the auxiliary opponent prediction and consistency loss.
            rows = opponents[start:start + size]
            extra = gather(rows)
            labels = torch.as_tensor(batch["opp_action"][rows], device=device, dtype=torch.long)
            with torch.no_grad():
                teacher = model(extra)[2].softmax(-1)
            _, _, dropped, opp, _ = model(extra, name_dropout=0.30)
            invariant = F.kl_div(dropped.log_softmax(-1), teacher, reduction="batchmean")
            loss = policy + 0.14 * kl + 0.02 * scale + 0.20 * F.cross_entropy(opp, labels) + 0.10 * invariant
            opt.zero_grad(set_to_none=True)
            loss.backward()
            torch.nn.utils.clip_grad_norm_(parameters, 1.0, error_if_nonfinite=True)
            opt.step()
            stats.append(torch.stack((kl.detach(), ((ratio.detach() - 1).abs() > 0.15).float().mean())))
        kl, clip = torch.stack(stats).mean(0).tolist()
        print(f"epoch {epoch + 1}, KL={kl:.5f}, clipped={clip:.2%}", flush=True)


def paired_returns(leg, paired, shard):
    """Use the other leg as a control variate without erasing every split result.

    The other leg shares the builds and has independent decisions. Estimate its
    coefficient from different deal seeds to avoid fitting a sample to itself.
    """
    other = 2 * paired - leg
    if not ((leg.abs() <= 1) & (other.abs() <= 1)).all():
        raise ValueError("invalid leg outcome")
    result = leg.clone()
    for k in torch.unique(shard):
        off = shard != k
        if off.any():
            x = other[off] - other[off].mean()
            coefficient = -(x * leg[off]).mean() / x.square().mean().clamp_min(1e-6)
            result[~off] += coefficient * other[~off]
    # In a tiny batch all pairs can split (or all can sweep), giving a
    # perfect correlation and cancelling every gradient. Retain raw results.
    if result.numel() and result.amin() == result.amax():
        return leg
    return result


def draw_logprob(draws, actions, scale, logits, reference):
    """Hold the sampled support and rollout values fixed for a policy update.

    A change in policy logits changes the search logits by prior/temperature
    times that difference, up to a constant. Neutral draws use 1/temperature.
    """
    adjusted = draws + scale * (logits - reference)
    return adjusted.log_softmax(1).gather(1, actions[:, None]).squeeze(1)


def update_terminal(model, batch, seed, rate=6e-5, epochs=3, size=256):
    device = next(model.parameters()).device
    # The collector stores max-centered scores at the draw, before command overrides.
    # Exclude effectively deterministic decisions using only pre-sampling probabilities.
    varied = np.exp(batch["draw_logits"]).sum(1) > 1.001
    rows = np.flatnonzero((batch["phase"] == 1) & (batch["draw_scale"] > 0) & varied)
    if not len(rows):
        raise ValueError("no stochastic fight decisions")

    def tensor(key, dtype=torch.float32):
        return torch.as_tensor(batch[key][rows], dtype=dtype, device=device)

    scale = tensor("draw_scale")[:, None]
    draws = tensor("draw_logits")
    actions = tensor("draw_action", torch.long)
    returns = paired_returns(tensor("leg_result"), tensor("outcome"), tensor("shard", torch.long))
    std = returns.std(unbiased=False)
    if not std > 0:
        raise ValueError("no variation in outcomes")
    advantage = (returns - returns.mean()) / std.clamp_min(0.01)
    old = draws.log_softmax(1).gather(1, actions[:, None]).squeeze(1)
    if not old.isfinite().all():
        raise ValueError("invalid sampled action or logits")
    model.eval()
    gather = gatherer(batch, model.spec, device)
    reference = torch.empty_like(draws)
    with torch.no_grad():
        for start in range(0, len(rows), size):
            sl = slice(start, start + size)
            obs = gather(rows[sl])
            reference[sl] = model(obs)[2]
    neutral = tensor("safe_fight_mask", torch.long) != 0
    if neutral.any():
        fresh = (reference[neutral] * scale[neutral]).masked_fill(~draws[neutral].isfinite(), -torch.inf)
        error = (fresh.softmax(1) - draws[neutral].softmax(1)).abs().max().item()
        if not error < 0.001:
            raise ValueError(f"collector and training probabilities differ by {error}")

    opt, parameters = fight_optimizer(model, rate, predict_opponent=False)
    rng = np.random.default_rng(seed)
    for epoch in range(epochs):
        order = rng.permutation(len(rows))
        stats = []
        for start in range(0, len(rows), size):
            idx = order[start:start + size]
            obs = gather(rows[idx])
            logits = model(obs)[2]
            ref = reference[idx]
            lp = draw_logprob(draws[idx], actions[idx], scale[idx], logits, ref)
            ratio = (lp - old[idx]).clamp(-5, 5).exp()
            adv = advantage[idx]
            policy = -torch.minimum(ratio * adv, ratio.clamp(0.85, 1.15) * adv).mean()
            kl = F.kl_div(logits.log_softmax(-1), ref.softmax(-1), reduction="batchmean")
            loss = policy + 0.14 * kl + 0.02 * (logits.std() - ref.std()).square()
            opt.zero_grad(set_to_none=True)
            loss.backward()
            torch.nn.utils.clip_grad_norm_(parameters, 1.0, error_if_nonfinite=True)
            opt.step()
            stats.append(torch.stack((kl.detach(), ((ratio.detach() - 1).abs() > 0.15).float().mean())))
        kl, clip = torch.stack(stats).mean(0).tolist()
        print(f"epoch {epoch + 1}, KL={kl:.5f}, clipped={clip:.2%}", flush=True)


def main():
    import nettai_gym

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--league", nargs="*", type=Path, default=[])
    parser.add_argument("--threads", type=int, default=8)
    parser.add_argument("--iterations", type=int, default=1)
    parser.add_argument("--deals", type=int, default=490)
    parser.add_argument("--seed", type=int, default=931000)
    parser.add_argument("--terminal", action="store_true", help="learn neutral and tactical choices from match outcomes alone")
    parser.add_argument("--mirror", action="store_true", help="give both players the same build in each self-play deal")
    args = parser.parse_args()
    if min(args.deals, args.threads, args.iterations) < 1:
        parser.error("deals, threads and iterations must be positive")
    args.output.mkdir(parents=True, exist_ok=True)
    spec = parse_hybrid_spec(nettai_gym.hybrid_spec())
    device = torch.device("cuda" if torch.cuda.is_available() else "cpu")
    torch.manual_seed(args.seed)
    anchor, _ = load_policy(args.base, spec, device)
    pool = nettai_gym.HybridPool(GAMES, threads=args.threads, max_fight_ticks=72000)
    incumbent, league = args.base, list(args.league)
    for i in range(args.iterations):
        seed = args.seed + i * 1000
        candidate = args.output / f"iter{i + 1}.safetensors"
        if candidate.exists():
            raise FileExistsError(candidate)
        # Always recreate both model and optimizer from the promoted checkpoint. Rejected
        # iterations never supply the log probabilities for the next incumbent's rollouts.
        model, meta = load_policy(incumbent, spec, device)
        cadence = json.loads(meta["levels"])["hard"]["k"]
        batch = collect(pool, incumbent, league, seed, args.deals, cadence, terminal=args.terminal, mirror=args.mirror)
        counts = exposure(batch, GAMES.index("exe6"))
        print("EXE6 sampled opportunities (legs, decisions)", counts, flush=True)
        candidate.with_suffix(".exposure.json").write_text(
            json.dumps(dict(seed=seed, incumbent=str(incumbent), mirror=args.mirror, legs_and_decisions=counts), indent=2) + "\n"
        )
        if args.terminal:
            update_terminal(model, batch, seed)
        else:
            update(model, anchor, batch, seed)
        del batch
        save_file(model.cpu().state_dict(), candidate, metadata=meta)
        wins, losses, _ = evaluate(pool, agent(candidate), agent(incumbent), "SP120", SP, 10)
        if wins > losses:
            league.append(incumbent)
            incumbent = candidate
        print(f"incumbent after iteration {i + 1}: {incumbent}", flush=True)
    print("Run the full confirmation before publication.", flush=True)


if __name__ == "__main__":
    main()
