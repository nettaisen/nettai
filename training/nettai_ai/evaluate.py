"""Mirrored duplicate deals for the three-game hybrid AI ladder."""

from __future__ import annotations

import argparse
import math
import time
from pathlib import Path

GAMES = ("exe6", "exe5", "exe4")
HARD = (9000, 24680, 97531)
REST = (13579, 54321, 86420)
UNSEEN = (31415, 27182, 16180, 62831)
SP = (19001, 29002)
CONFIRM = (("HARD360", HARD), ("REST360", REST), ("UNSEEN480", UNSEEN))


def agent(weights: Path, **overrides) -> dict:
    return dict(kind="hybrid", weights=str(weights), level="hard", overrides=dict(delay=8, **overrides))


def ratings(matches, anchor="hard"):
    """Joint Bradley–Terry MLE from (player, opponent, W, L, D) rows, anchored at 1500.

    Include each deal once per matchup. In particular, REST180 is a subset of REST360.
    Draws contribute half a point per player.
    """
    import numpy as np

    matches = list(matches)
    names = sorted({p for a, b, *_ in matches for p in (a, b)} - {anchor})
    index = {p: i for i, p in enumerate(names)}
    design = np.zeros((len(matches), len(names)))
    points = np.zeros(len(matches))
    games = np.zeros(len(matches))
    for i, (a, b, w, l, d) in enumerate(matches):
        if a == b or min(w, l, d) < 0 or w + l + d == 0:
            raise ValueError("invalid match record")
        if a != anchor:
            design[i, index[a]] = 1
        if b != anchor:
            design[i, index[b]] = -1
        points[i], games[i] = w + d * 0.5, w + l + d
    strength = np.zeros(len(names))
    for _ in range(100):
        p = 1 / (1 + np.exp(-design @ strength))
        info = (design.T * (games * p * (1 - p))) @ design
        try:
            step = np.linalg.solve(info, design.T @ (points - games * p))
        except np.linalg.LinAlgError as exc:
            raise ValueError("ratings require a connected ladder with finite estimates") from exc
        strength += step
        if np.max(np.abs(step)) < 1e-9:
            return {anchor: 1500.0, **dict(zip(names, (1500 + 400 / math.log(10) * strength).tolist()))}
    raise ValueError("no finite rating fit")


def report(label: str, wins: int, losses: int, draws: int, *, anchor: bool) -> None:
    score = (wins + draws / 2) / (wins + losses + draws)
    delta = 400 * math.log10(score / (1 - score)) if 0 < score < 1 else math.copysign(math.inf, score - 0.5)
    rating = f"{1500 + delta:.1f} direct Elo" if anchor else f"{delta:+.1f} Elo vs opponent"
    print(f"{label}  {wins}-{losses}-{draws}  {score:.2%}  {rating}", flush=True)


def evaluate(pool, candidate, opponent, label, seeds, deals):
    start = time.monotonic()
    rows = pool.duel_seeds(deals, candidate, opponent, seeds, mirror=True)
    totals = [0, 0, 0]
    if [row["game"] for row in rows] != list(GAMES):
        raise ValueError("unexpected games or game order")
    anchor = opponent["kind"] == "heuristic"
    for row in rows:
        counts = [row[key] for key in ("a_wins", "b_wins", "draws")]
        if row["truncated"] or sum(counts) != 2 * deals * len(seeds):
            raise RuntimeError(f"incomplete {label} results: {row}")
        report(f"  {row['game']}", *counts, anchor=anchor)
        totals = [a + b for a, b in zip(totals, counts)]
    report(f"{label} ({time.monotonic() - start:.1f}s)", *totals, anchor=anchor)
    return totals


def reciprocal_sp(pool, candidate, opponent):
    """Keep SP120 intact, then exchange policies on both of its random streams.

    The mirror already swaps seats, but the two legs draw different policy RNGs.
    Reverse the perspective of the second record before adding it. These are
    repeat plays of the same deals, not an independent sample of 240 games.
    """
    first = evaluate(pool, candidate, opponent, "SP120", SP, 10)
    w, l, d = evaluate(pool, opponent, candidate, "SP120 reverse (opponent first)", SP, 10)
    combined = [first[0] + l, first[1] + w, first[2] + d]
    report("Both orders (candidate first)", *combined, anchor=False)
    return first, combined


def main() -> None:
    import nettai_gym

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--against", type=Path, help="run SP120 against this checkpoint first")
    parser.add_argument("--both-orders", action="store_true", help="also exchange policies on the original SP120 deals")
    parser.add_argument("--threads", type=int, default=8)
    parser.add_argument("--cadence", type=int, choices=(2, 3, 4))
    parser.add_argument("--suite", choices=("sp", "diagnostic", "confirm"), default="confirm")
    args = parser.parse_args()
    if args.suite == "sp" and not args.against:
        parser.error("--suite sp requires --against")
    if args.both_orders and not args.against:
        parser.error("--both-orders requires --against")
    # Allow long games to reach their in-game judgment. Still reject unfinished legs.
    pool = nettai_gym.HybridPool(GAMES, threads=args.threads, max_fight_ticks=72000)
    candidate = agent(args.candidate, **({"k": args.cadence} if args.cadence else {}))
    print(candidate, "vs", args.against, flush=True)
    if args.against:
        opponent = agent(args.against)
        if args.both_orders:
            (w, l, _), combined = reciprocal_sp(pool, candidate, opponent)
            if combined[0] <= combined[1]:
                raise SystemExit("did not beat the opponent across both player orders")
        else:
            w, l, _ = evaluate(pool, candidate, opponent, "SP120", SP, 10)
        if w <= l:
            raise SystemExit("SP120 did not beat the opponent")
    if args.suite == "sp":
        return
    heuristic = dict(kind="heuristic", level="hard")
    if args.suite == "diagnostic":
        evaluate(pool, candidate, heuristic, "REST180", REST, 10)
        evaluate(pool, candidate, heuristic, "HARD180", HARD, 10)
        return
    results = [evaluate(pool, candidate, heuristic, label, seeds, 20) for label, seeds in CONFIRM]
    report("TOTAL", *map(sum, zip(*results)), anchor=True)


if __name__ == "__main__":
    main()
