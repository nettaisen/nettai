# Nettai AI checklist

Updated December 14, 2026. The target is **2160 Elo** across EXE6, EXE5 and EXE4. The working reference is **1594 Elo** with [0.35-r1](https://github.com/nettaisen/nettai-ai/releases/tag/0.35-r1) weights and the corrected eight-tick controller. No new weights have replaced the reference.

**How to decide**. Prefer the strategy that wins more reliably across the three games under the same fair conditions. The suggestions below are hypotheses. A stronger policy can spend WindRack earlier, avoid the middle or decline a favorable-looking HP trade. Report what changed and why. Avoid selecting, rewarding or rejecting a policy based on a named example.

## Open requests

| | Requested behavior | Evidence to keep with each candidate |
|---|---|---|
| [ ] | **Save WindRack** if using it now would waste a later answer to LifeAura. | Count early spends on matched hands and successful clears after the aura appears. Check how often spending early leaves no other answer. Include cases with no later aura to measure the cost of waiting. |
| [ ] | **Remove active LifeAura** when the opportunity is good. | Report WindRack selection, TenguCross selection and use, and time to clear separately. Distinguish an aura already up on the custom screen from one raised later. |
| [ ] | **Use SlashCross coverage** with one extra column. | Measure moving into the middle from either outer row, staying in the middle, release location, damage and misses against stationary and moving opponents. Also measure ordinary self-play opportunities. |
| [ ] | **Take favorable HP trades** when they help win. | Compare damage dealt and taken, survival and eventual wins against the alternatives. Check both profitable trades and cases where the immediate trade would lose the game. |
| [ ] | **Learn these decisions through self-play.** | Track how often the relevant state and alternative actions occur in training. Vary starting positions and legal hands. Keep named scenarios in diagnostics. No chip, form, row or trade-specific bonuses or controller rules. |
| [ ] | **Reach 2160 Elo** and keep optimizing. | Track W–L–D and Elo, including the per-game breakdown. Compare held-out play, controller latency and training throughput. Surface any tactical regression even when the aggregate score improves. |
| [ ] | **Speed up training and testing.** | Time collection, optimization and evaluation separately. Compare fixed seeds and full outputs, including truncated games, before accepting a scheduling change. Measure games per second and per dollar on the target CPU. |
| [ ] | **Keep EXE5 removal faithful to the original game.** | The linked-game checks found that GyroSoul's charged shot and NorthWind strip LifeAura. WindRack and several other wind attacks did not. The proposed EXE5 content correction is separate and has not been applied to the content repository. |

## Controller naming

The live player is `AiController`. Practice uses `WaitingController` while the weights download. The training collector calls neural seats `SeatAgent::Neural` to distinguish them from scripted opponents. The old observation hash header and Python training API stay compatible with 0.35-r1. The renamed Rust player loaded the published weights in a live practice battle.

## Comparisons

The published controller originally scored 785–415–0 (1611 Elo). The opening fallback could use fresh observations. With delayed history and private inputs cleared during freezes, the same weights scored 759–441–0 (1594 Elo), including 315–165–0 on UNSEEN480 (1612 Elo). Compare new candidates with the corrected controller on both neural seats. Keep the historical Heuristic Hard opponent fixed at 1500.

| Candidate | WindRack spent early / 187 | Aura cleared / 187 | Moved from edge and released in middle / 66 | Hit moving target from a middle start / 120 |
|---|---:|---:|---:|---:|
| 0.35-r1 with corrected controller | 40 | 128 | 55 | 73 |
| New policy from ordinary self-play | 39 | 128 | 55 | 75 |
| Same new policy with half the action prior | 39 | 119 | 56 | 86 |
| New policy from varied EXE6 starts | 41 | 128 | 55 | 72 |
| Simultaneous movement prediction | 40 | 128 | 55 | 73 |

Read early spending alongside clears, HP exchanges and wins. Clearing can use any method. The 187 hands are drawn from 202 delayed-aura cases where the stationary opponent raises LifeAura after about 120 active ticks. The observation window ends at 360 ticks. This test alone cannot establish whether waiting is beneficial in real matches.

### What early WindRack use cost the reference

In 38 of 40 early spends the AI had no other chip flagged as a dispel when LifeAura went up. In 35 it also lacked TenguCross and a remaining chip with at least 200 listed damage. Of those 35, it failed to clear 23. A pending attack can still clear, and these checks do not cover every combination.

Replaying the same 40 starts while blocking A only when WindRack was next before tick 120 changed the results below. The player never used this restriction in training or rated matches. Net HP is damage dealt minus damage taken through tick 360.

| Stationary opponent | Normal clears | Clears with early hold | Normal mean net HP | Mean net HP with early hold |
|---|---:|---:|---:|---:|
| Raised LifeAura later | 14/40 | 36/40 | +290.2 | +320.8 |
| Never raised LifeAura | — | — | +412.7 | +413.8 |

Holding gained 23 clears and lost one. With no aura it improved net damage in 14 starts and hurt it in 18, so the small average difference hides individual costs. The normal player spent WindRack at the same tick in both versions of all 40 starts.

### When LifeAura was already visible

In 195 paired custom screens with WindRack available, the reference took it 181 times against an active aura and 180 times with no opening aura. It spent WindRack in 100 of the active cases and cleared by any method in 134, with a median of 29.5 active ticks among clears. In a separate 54 matched TenguCross offers it picked TenguCross three times with the aura and seven without. In all three active-aura picks it triggered the back special and cleared within four ticks. The selection sample is small. Only pairs reaching the opening banner in both conditions count. See the local `answers/control.log` and `answers/report.py`.

The SlashCross test uses normal movement and a full B charge. In 20 builds a middle release dealt at least 100 damage against each of six stationary enemy panels. The 66 outer starts are the subset where shooting immediately would miss the stationary target. The moving test starts the opponent crossing rows during the reaction delay and counts at least 100 damage as a hit. Builds contribute repeated trials. These are controlled comparisons, not match win rates.

### HP trades and survival

In 48 EXE6 neural self-play games, seven had a qualifying choice in the stationary-opponent rollouts. The reference chose the costlier line in five. Replaying those five games with the cheaper first action changed two wins to losses and one loss to a win. Only one realized exchange cost more HP and improved net damage over the alternative during the following 52 ticks. This small sample cannot establish a general preference.

The controlled SlashCross test gave both players full B charge, set the player at the front middle with an extra column and varied the opposing release by 0, 4 or 8 ticks. In 71 paired starts across 16 builds, immediate fire won the net HP trade over a dodge at normal health but was lethal at 30 HP, with a survivable dodge available. The reference fired immediately in 14 at normal health and one at 30 HP. It still died in 22 of the low-HP sequences. The trial measures 52 ticks with no more inputs after release. See `trades/control.log` and `exchange/base.log`.

## Training opportunities

The league trainer writes `iterN.exposure.json` automatically. For each situation it records distinct games and sampled decisions **before** the policy update. The counts describe what the learner could see. Gameplay comparisons above test the resulting behavior.

| Self-play sample | EXE6 games | Games with WindRack next | Last removal with both A choices | Of those, later visible aura | WindRack next vs aura | TenguCross vs aura | SlashCross with extra column |
|---|---:|---:|---:|---:|---:|---:|---:|
| Ordinary starts | 292 | 16 | 9 | 0 | 0 | 0 | 0 |
| Varied starts, EXE6 only | 960 | 205 | 119 | 39 | 50 | 2 | 30 |

The ordinary run predates exact game lengths. Turn and clock resets identified all 960 legs across the three games. Both legs of every deal matched on opponent and paired result. Future runs store the game boundaries directly. A choice counts when both pressing and withholding A had more than 1% probability. “Last removal” refers to chips in hand that the probe identified as dispels.

## In progress

The ordinary self-play model went 65–55–0 (+29 Elo) against the reference, then 119–121–0 (−3 Elo) across both orders of those deals. In the varied-start batch, 22 games had a fully charged SlashCross at the front of the extra column, with 12 reaching the middle there. That model went 58–62–0 (−12 Elo) on SP120 and 120–120–0 (0 Elo) across both orders. The next experiment compares two possible actions from the same observation on ordinary deals across all three games.

The reduced policy weight scored 67–53–0 (+41 Elo), then 138–102–0 (+53 Elo) across both orders. It lost nine net clears in the WindRack test. The full benchmark also favored the reference in each game. An experiment giving tactical decisions entirely to rollout scores went 118–122–0 (−6 Elo) across both orders. Keep the current controller.

| Model | EXE6 | EXE5 | EXE4 | Total |
|---|---|---|---|---|
| Corrected reference | 258–142–0 (1604) | 235–165–0 (1561) | 266–134–0 (1619) | 759–441–0 (1594) |
| Reduced policy weight | 247–153–0 (1583) | 229–171–0 (1551) | 258–142–0 (1604) | 734–466–0 (1579) |

The chip measurement sandbox could retain collisions at a player's previous panel. An isolated trial also counts attack registrations directly. It changes 820 of 1,070 profiles across the three games, mostly the coverage feature, and preserves every aura-removal flag. With identical weights it scored 59–61–0 (−6 Elo), then 110–130–0 (−29 Elo) across both orders. Keep the release profiles for existing weights. Revisit before retraining the chip encoder.

The varied-start run spent 3,401 seconds collecting 960 games and 84 seconds updating and saving. The current Vast host has 32 physical CPU cores with two hardware threads each. The GPU serves training. The CPU runs full games including the Transformer policy. Check the [speed guidance](README.md#evaluation) before adding parallel jobs.

## Release and handoff

Use neural opponents only in training. Keep the eight-tick delay, public information only and independent simulation RNG. Heuristic Hard is for evaluation only. A release needs a win over the incumbent on SP120 and a full 1,200-game confirmation on HARD360, REST360 and UNSEEN480. Check the reversed policy order for sensitivity to random streams. The repeats use the same deals. Keep the model version aligned with published weights.

The [training guide](README.md) contains commands. The [controller diagram](../docs/design/nettai-ai.svg) shows the Transformer inputs, policy, rollouts and controller. The local experiment directory `training/runs/v035_work/` contains `NOTES.md`, `compare_controls.py`, `controls.txt`, `delay/anchor.log`, the scenario logs, the illustrated diagram `nettai-ai-v2.svg` and `bn5/lifeaura.patch`. That directory is ignored by Git. The table above preserves the measurements for other checkouts.
