"""Fast unseen dev evaluation (DEV_SP vs ref + DEV360 vs Heuristic Hard) on disjoint seeds.

Runs DEV_SP and DEV_HH concurrently by default (releasing the Python GIL inside Rust pools)
so idle cores never sit waiting on a single tail-straggler barrier between SP and HH.
"""

from __future__ import annotations

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import math
import time
from pathlib import Path

import nettai_gym
from nettai_ai.evaluate import GAMES, agent


def elo_diff(score: float) -> float:
    return 400.0 * math.log10(score / (1.0 - score))


DEV_HH_SEEDS = (77101, 77202, 77303)  # 20 deals x 3 seeds x 2 legs x 3 games = 360 games
DEV_SP_SEEDS = (78101, 78202)         # 10 deals x 2 seeds x 2 legs x 3 games x 2 orders = 240 legs


def summarize(rows: list[dict]) -> tuple[int, int, int, float, dict[str, tuple[int, int, int]]]:
    w = sum(r["a_wins"] for r in rows)
    l = sum(r["b_wins"] for r in rows)
    d = sum(r["draws"] for r in rows)
    per = {g: (r["a_wins"], r["b_wins"], r["draws"]) for g, r in zip(GAMES, rows)}
    score = (w + 0.5 * d) / max(w + l + d, 1)
    return w, l, d, score, per


def run_sp(pool, cand, ref, deals: int, seeds: tuple[int, ...], mirror: bool) -> dict:
    t0 = time.monotonic()
    ab, ba = pool.duel_groups(deals, cand, ref, [(list(seeds), False), (list(seeds), True)], mirror)
    w1, l1, d1, _, p1 = summarize(ab)
    # In ba, a is ref and b is cand
    l2, w2, d2, _, p2 = summarize(ba)
    w, l, d = w1 + w2, l1 + l2, d1 + d2
    tot = w + l + d
    sc = (w + 0.5 * d) / max(tot, 1)
    de = elo_diff(sc) if 0.0 < sc < 1.0 else (400.0 if sc >= 1.0 else -400.0)
    per = {}
    for g in GAMES:
        gw = p1[g][0] + p2[g][1]
        gl = p1[g][1] + p2[g][0]
        gd = p1[g][2] + p2[g][2]
        per[g] = (gw, gl, gd)
    return {
        "w": w, "l": l, "d": d, "score": sc, "elo_diff": de,
        "ab": (w1, l1, d1), "ba": (w2, l2, d2), "per": per,
        "sec": time.monotonic() - t0,
    }


def run_hh(pool, cand, deals: int, seeds: tuple[int, ...]) -> dict:
    t0 = time.monotonic()
    hh = {"kind": "heuristic", "level": "hard"}
    rows = pool.duel_seeds(deals, cand, hh, list(seeds), True)
    w, l, d, sc, per = summarize(rows)
    de = elo_diff(sc) if 0.0 < sc < 1.0 else (400.0 if sc >= 1.0 else -400.0)
    return {
        "w": w, "l": l, "d": d, "score": sc, "elo": 1500.0 + de,
        "per": per, "sec": time.monotonic() - t0,
    }


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("cand", type=Path)
    parser.add_argument("--ref", type=Path, default=Path("runs/v2spec/ref/iter5_v21.safetensors"))
    parser.add_argument("--configs", type=str, required=True, help="JSON list of {name, overrides}")
    parser.add_argument("--threads", type=int, default=96)
    parser.add_argument("--sp-deals", type=int, default=10, help="deals per seed per order (10 -> 240 legs)")
    parser.add_argument("--hh-deals", type=int, default=20, help="deals per seed (20 -> 360 legs)")
    parser.add_argument("--max-fight-ticks", type=int, default=72000)
    parser.add_argument("--no-mirror", action="store_true")
    parser.add_argument("--skip-hh", action="store_true")
    parser.add_argument("--skip-sp", action="store_true")
    parser.add_argument("--sequential", action="store_true", help="Run SP then HH sequentially instead of concurrently")
    args = parser.parse_args()

    configs = json.loads(args.configs)
    ref_a = agent(args.ref)

    both = (not args.skip_sp) and (not args.skip_hh) and (not args.sequential)
    if both:
        sp_threads = max(1, (args.threads * 52) // 100)
        hh_threads = max(1, args.threads - sp_threads)
        sp_pool = nettai_gym.HybridPool(GAMES, threads=sp_threads, max_fight_ticks=args.max_fight_ticks)
        hh_pool = nettai_gym.HybridPool(GAMES, threads=hh_threads, max_fight_ticks=args.max_fight_ticks)
    else:
        pool = nettai_gym.HybridPool(GAMES, threads=args.threads, max_fight_ticks=args.max_fight_ticks)

    for cfg in configs:
        name = cfg["name"]
        ov = cfg.get("overrides", {})
        cand_a = agent(args.cand, **ov)
        line = f"[{name}]"
        if both:
            with ThreadPoolExecutor(max_workers=2) as ex:
                f_sp = ex.submit(run_sp, sp_pool, cand_a, ref_a, args.sp_deals, DEV_SP_SEEDS, not args.no_mirror)
                f_hh = ex.submit(run_hh, hh_pool, cand_a, args.hh_deals, DEV_HH_SEEDS)
                r_sp = f_sp.result()
                r_hh = f_hh.result()
            per_sp = " ".join(f"{g}:{r_sp['per'][g][0]}-{r_sp['per'][g][1]}" for g in GAMES)
            per_hh = " ".join(f"{g}:{r_hh['per'][g][0]}-{r_hh['per'][g][1]}" for g in GAMES)
            line += (
                f" SP={r_sp['w']}-{r_sp['l']}-{r_sp['d']} ({r_sp['score']:.1%}, {r_sp['elo_diff']:+.1f} Elo; "
                f"ab={r_sp['ab'][0]}-{r_sp['ab'][1]} ba={r_sp['ba'][0]}-{r_sp['ba'][1]}; {per_sp}) [{r_sp['sec']:.0f}s]"
                f" | HH={r_hh['w']}-{r_hh['l']}-{r_hh['d']} ({r_hh['score']:.1%}, {r_hh['elo']:.1f} Elo; {per_hh}) [{r_hh['sec']:.0f}s]"
            )
        else:
            if not args.skip_sp:
                r = run_sp(pool, cand_a, ref_a, args.sp_deals, DEV_SP_SEEDS, not args.no_mirror)
                per_s = " ".join(f"{g}:{r['per'][g][0]}-{r['per'][g][1]}" for g in GAMES)
                line += f" SP={r['w']}-{r['l']}-{r['d']} ({r['score']:.1%}, {r['elo_diff']:+.1f} Elo; ab={r['ab'][0]}-{r['ab'][1]} ba={r['ba'][0]}-{r['ba'][1]}; {per_s}) [{r['sec']:.0f}s]"
            if not args.skip_hh:
                r = run_hh(pool, cand_a, args.hh_deals, DEV_HH_SEEDS)
                per_s = " ".join(f"{g}:{r['per'][g][0]}-{r['per'][g][1]}" for g in GAMES)
                line += f" | HH={r['w']}-{r['l']}-{r['d']} ({r['score']:.1%}, {r['elo']:.1f} Elo; {per_s}) [{r['sec']:.0f}s]"
        print(line, flush=True)


if __name__ == "__main__":
    main()
