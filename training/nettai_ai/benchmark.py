"""Time a fixed CPU simulation workload across worker counts. No ratings or training."""

import argparse
import statistics
import time
from pathlib import Path

from .evaluate import GAMES, agent


def benchmark(factory, weights, workers, deals, ticks, repeats, seed, hourly=None):
    policy = agent(weights)
    legs = 2 * deals * len(GAMES)
    baseline = None
    timings = {}
    for threads in workers:
        pool = factory(GAMES, threads=threads, max_fight_ticks=ticks)
        # Warm the model cache without reusing a timed deal.
        pool.duel(1, policy, policy, seed=seed + deals, mirror=True)
        durations = []
        for _ in range(repeats):
            start = time.monotonic()
            rows = pool.duel(deals, policy, policy, seed=seed, mirror=True)
            durations.append(time.monotonic() - start)
            if [r["game"] for r in rows] != list(GAMES) or any(
                sum(r[k] for k in ("a_wins", "b_wins", "draws", "truncated")) != deals * 2 for r in rows
            ):
                raise RuntimeError("incomplete benchmark")
            if baseline is None:
                baseline = rows
            elif rows != baseline:
                raise RuntimeError("results changed between benchmark runs")
        seconds = statistics.median(durations)
        timings[threads] = seconds
        limited = sum(r["truncated"] for r in rows)
        cost = "" if hourly is None else f", ${seconds * hourly / 3600:.4f} per batch"
        print(f"{threads} workers, {seconds:.2f}s median for {legs} legs, {limited} unfinished{cost}", flush=True)
        del pool
    return timings


def main():
    import nettai_gym

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("weights", type=Path)
    parser.add_argument("--threads", nargs="+", type=int, required=True)
    parser.add_argument("--deals", type=int, default=20, help="mirrored deals per game")
    parser.add_argument("--ticks", type=int, default=240, help="active tick limit for timing only")
    parser.add_argument("--repeats", type=int, default=1)
    parser.add_argument("--seed", type=int, default=5061893)
    parser.add_argument("--hourly", type=float, help="machine cost in dollars per hour")
    args = parser.parse_args()
    if min(*args.threads, args.deals, args.ticks, args.repeats) < 1:
        parser.error("worker counts, deals, ticks and repeats must be positive")
    if max(args.threads) > 2 * len(GAMES) * args.deals:
        parser.error("increase --deals so every worker can receive a leg")
    timings = benchmark(nettai_gym.HybridPool, args.weights, args.threads, args.deals,
                        args.ticks, args.repeats, args.seed, args.hourly)
    print(f"Fastest tested setting for this workload was --threads {min(timings, key=timings.get)}")


if __name__ == "__main__":
    main()
