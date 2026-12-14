# Nettai AI checklist

Updated December 14, 2026. The target is **2160 Elo** across EXE6, EXE5 and EXE4. The working reference is **1594 Elo** with [0.35-r1](https://github.com/nettaisen/nettai-ai/releases/tag/0.35-r1) weights and the corrected eight-tick controller. No new weights have replaced the reference.

## Open requests

| | Requested behavior | Evidence to keep with each candidate |
|---|---|---|
| [ ] | **Save WindRack** if using it now would waste a later answer to LifeAura. | Count early spends on matched hands and successful clears after the aura appears. Check how often spending early leaves no other answer. Include cases with no later aura to measure the cost of waiting. |
| [ ] | **Remove active LifeAura** when the opportunity is good. | Report WindRack selection, TenguCross selection and use, and time to clear separately. Distinguish an aura already up on the custom screen from one raised later. |
| [ ] | **Use SlashCross coverage** with one extra column. | Measure moving into the middle from either outer row, staying in the middle, release location, damage and misses against stationary and moving opponents. Also measure ordinary self-play opportunities. |
| [ ] | **Take favorable HP trades** when they help win. | Compare damage dealt and taken, survival and eventual wins against the alternatives. Check both profitable trades and cases where the immediate trade would lose the game. |
| [ ] | **Learn these decisions through self-play.** | Track how often the relevant state and alternative actions occur in training. Vary starting positions and legal hands. Keep named scenarios in diagnostics. No chip, form, row or trade-specific bonuses or controller rules. |
| [ ] | **Reach 2160 Elo** and keep optimizing. | Track W–L–D and Elo, including the per-game breakdown. Compare held-out play, controller latency and training throughput. Surface any tactical regression even when the aggregate score improves. |
| [ ] | **Keep EXE5 removal faithful to the original game.** | The linked-game checks found that GyroSoul's charged shot and NorthWind strip LifeAura. WindRack and several other wind attacks did not. The proposed EXE5 content correction is separate and has not been applied to the content repository. |

## Comparisons

The published controller originally scored 785–415–0 (1611 Elo). The opening fallback could use fresh observations. With delayed history and private inputs cleared during freezes, the same weights scored 759–441–0 (1594 Elo), including 315–165–0 on UNSEEN480 (1612 Elo). Compare new candidates with the corrected controller on both neural seats. Keep the historical Heuristic Hard opponent fixed at 1500.

| Candidate | WindRack spent early / 187 | Aura cleared / 187 | Moved from edge and released in middle / 66 | Hit moving target from a middle start / 120 |
|---|---:|---:|---:|---:|
| 0.35-r1 with corrected controller | 40 | 128 | 55 | 73 |
| New policy from ordinary self-play | 39 | 128 | 55 | 75 |
| Same new policy with half the action prior | 39 | 119 | 56 | 86 |

The early-spend count should fall while clears increase. Clearing can use any method. The 187 hands are drawn from 202 delayed-aura cases where the stationary opponent raises LifeAura after about 120 active ticks. The observation window ends at 360 ticks. This test alone cannot establish whether waiting is beneficial in real matches.

The SlashCross test uses normal movement and a full B charge. In 20 builds a middle release dealt at least 100 damage against each of six stationary enemy panels. The 66 outer starts are the subset where shooting immediately would miss the stationary target. The moving test starts the opponent crossing rows during the reaction delay and counts at least 100 damage as a hit. Builds contribute repeated trials. These are controlled comparisons, not match win rates.

## Training opportunities

The league trainer writes `iterN.exposure.json` automatically. For each situation it records distinct games and sampled decisions **before** the policy update. The counts describe what the learner could see. Gameplay comparisons above test the resulting behavior.

| Self-play sample | EXE6 games | Games with WindRack next | Last removal with both A choices | Of those, later visible aura | WindRack next vs aura | TenguCross vs aura | SlashCross with extra column |
|---|---:|---:|---:|---:|---:|---:|---:|
| Ordinary starts | 292 | 16 | 9 | 0 | 0 | 0 | 0 |

The ordinary run predates exact game lengths. Turn and clock resets identified all 960 legs across the three games. Both legs of every deal matched on opponent and paired result. Future runs store the game boundaries directly. A choice counts when both pressing and withholding A had more than 1% probability. “Last removal” refers to chips in hand that the probe identified as dispels.

## In progress

The ordinary self-play model went 65–55–0 (+29 Elo) against the reference, then 119–121–0 (−3 Elo) across both orders of those deals. Of 292 sampled BN6 games, none contained a recorded decision with both SlashCross and the extra column, or WindRack next against an active aura. A new run varies the initial forms, territory and legal opening chips. Check exposure, run both tactical tests and compare the model against the reference using unchanged search.

The reduced policy weight scored 67–53–0 (+41 Elo), then 138–102–0 (+53 Elo) across both orders. It lost nine net clears in the WindRack test. An experiment giving tactical decisions entirely to rollout scores went 118–122–0 (−6 Elo) across both orders. Keep the current controller until full results are available.

The chip measurement sandbox could retain collisions at a player's previous panel. An isolated trial also counts attack registrations directly. It changes 820 of 1,070 profiles across the three games, mostly the coverage feature, and preserves every aura-removal flag. Compare with identical weights before adopting it.

## Release and handoff

Use neural opponents only in training. Keep the eight-tick delay, public information only and independent simulation RNG. Heuristic Hard is for evaluation only. A release needs a win over the incumbent on SP120 and a full 1,200-game confirmation on HARD360, REST360 and UNSEEN480. Check the reversed policy order for sensitivity to random streams. The repeats use the same deals. Keep the model version aligned with published weights.

The [training guide](README.md) contains commands. The [controller diagram](../docs/design/nettai-ai.svg) shows the Transformer inputs, policy, rollouts and controller. The local experiment directory `training/runs/v035_work/` contains `NOTES.md`, `compare_controls.py`, `controls.txt`, `delay/anchor.log`, the scenario logs, the illustrated diagram `nettai-ai-v2.svg` and `bn5/lifeaura.patch`. That directory is ignored by Git. The table above preserves the measurements for other checkouts.
