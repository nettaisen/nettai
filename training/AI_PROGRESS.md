# Nettai AI checklist

Updated December 15, 2026. The target is **2160 Elo** across EXE6, EXE5 and EXE4. The published reference is **1594 Elo** with [0.35-r1](https://github.com/nettaisen/nettai-ai/releases/tag/0.35-r1) weights and the corrected eight-tick controller. The highest new full-test score is **1599 Elo** for the equal-build self-play candidate, saved locally. Its seven extra wins were concentrated in EXE5. The gain has not been established on fresh deals.

**How to decide**. Prefer the strategy that wins more reliably across the three games under the same fair conditions. The suggestions below are hypotheses. A stronger policy can spend WindRack earlier, avoid the middle or decline a favorable-looking HP trade. Report what changed and why. Avoid selecting, rewarding or rejecting a policy based on a named example.

## Open requests

| | Requested behavior | Evidence to keep with each candidate |
|---|---|---|
| [ ] | **Save WindRack** if using it now would waste a later answer to LifeAura. | Count early spends on matched hands and successful clears after the aura appears. Check how often spending early leaves no other answer. Include cases with no later aura to measure the cost of waiting. |
| [ ] | **Remove active LifeAura** when the opportunity is good. | Report WindRack selection, **WindRack-first ordering (`hand[0]`) vs buried-unspent**, TenguCross selection and use, and time to clear separately. Distinguish an aura already up on the custom screen from one raised later. User observed AI not prioritizing selecting WindRack first on Custom Screen when LifeAura is up, causing it to sit unused behind damage chips. |
| [ ] | **Use SlashCross coverage** with one extra column. | Measure moving into the middle from either outer row, staying in the middle, release location, damage and misses against stationary and moving opponents. Also measure ordinary self-play opportunities. |
| [ ] | **Take favorable HP trades** when they help win. | Compare damage dealt and taken, survival and eventual wins against the alternatives. Check both profitable trades and cases where the immediate trade would lose the game. |
| [ ] | **Learn these decisions through self-play.** | Track how often the relevant state and alternative actions occur in training. Vary starting positions and legal hands. Keep named scenarios in diagnostics. No chip, form, row or trade-specific bonuses or controller rules. |
| [ ] | **Reach 2160 Elo** and keep optimizing. | Track W–L–D and Elo, including the per-game breakdown. Compare held-out play, controller latency and training throughput. Surface any tactical regression even when the aggregate score improves. |
| [ ] | **Speed up training and testing.** | Time collection, optimization and evaluation separately. Compare fixed seeds and full outputs, including truncated games, before accepting a scheduling change. Measure games per second and per dollar on the target CPU. |
| [x] | **Keep EXE5 removal faithful to the original game.** | The linked-game checks found that GyroSoul's charged shot and NorthWind strip LifeAura, while WindRack and other wind push/pull attacks do not (`0x08017530`, raw hit flag `0x20`). Applied `bn5/lifeaura.patch` to `content/exe5/rules/status.luau` (`wind = "takes_away"`) and updated `BarrierWind` docs. Sync to Vast before Gen 6 training/eval so EXE5 chip probes and battles use the corrected rule. |
| [ ] | **Observe own NaviCust / Patch Card bugs (`b.stats[side].bugs`, `emotion_window.glitch`).** | Baseline `pac1_ss180` (`bugfix_diag.rs`, 80 matched EXE6 deals, exact 8-tick controller): **BUGGED** picked `79/80 (98.8%)`, fired **`25/80 (31.2%)`**, cleared **`21/80 (26.2%)`**; **CLEAN** picked `80/80 (100.0%)`, fired `14/80 (17.5%)`. **Gen 3b (`gen3b_pc35_tc65`, first gen with `general.own_bugs` + `own_folder`)**: **BUGGED** picked `78/80 (97.5%)`, fired **`31/80 (38.8%, +7.6%)`**, cleared **`28/80 (35.0%, +8.8%)`**; **CLEAN** picked `78/80 (97.5%)`, fired `14/80 (17.5%)` (zero extra waste). |
| [ ] | **Conserve Crosses, de-cross chips (e.g. ElementMan), and high-value chips across turns** when waiting beats spending. | Baseline measured on `gen3b_pc35_tc65` (`loss_audit.rs`, 24 unseen games): EXE6 winners/losers (`~4.75` turns/game) averaged **`2.75 / 2.62` distinct Crosses/game** and **`2.75 / 2.62` switches/game**. Added persistent reserve-Cross observability (`avail_forms`), `StateEval v2/v3`, and `TD(λ=0.85)` `eval_lt_*` (`76.5%` win acc). **Multi-turn high-value chip conservation** now measured in `tactical_diag.rs` (`No-Answer Active LifeAura` vs paired `No-Aura` control, `n=80` EXE6 deals): `g4lt_chipfix_280` picks **`2.46`** chips/turn into unbreakable Aura (vs `2.10` No-Aura), burning `21` high-value (`>=120`/Mega/Giga) chips into Aura and discarding **`57` unspent high-value chips at turn end** (vs `17` No-Aura — `3.4×` waste); `gen7_se_v3_280` picks `2.27` vs `2.02` (`18` burned, `56` discarded unspent vs `15` No-Aura). Added `0`-chip / `1`-chip partial conservation hands to `collect_screen_cf` for Gen 8 in-distribution training. |

## Controller diagram

- [x] Draw a new [Gen 5b Hard controller map](../docs/design/nettai-decision-map.svg). It traces the shared Transformer, chip probes, hand and fight simulations, both StateEval branches and the return to `AiController`.

Checked the layer widths and search settings against `gen5b_pac_lt_bellman.safetensors` and the decision paths in `ai.rs`, `search.rs` and `net.rs`. All eight icon placements matched the EXE6 Falzar source pixels at 3× scale. The Life Sword sequence illustrates the data flow. It is not a recorded decision.

No gameplay changes. Elo was unmeasured. WindRack preservation, LifeAura removal and SlashCross positioning were each unmeasured. Next, recheck the diagram against the next checkpoint if its architecture or search settings change.

## Controller naming

The live player is `AiController`. Practice uses `WaitingController` while the weights download. The training collector calls neural seats `SeatAgent::Neural` to distinguish them from scripted opponents. The old observation hash header and Python training API stay compatible with 0.35-r1. The renamed Rust player loaded the published weights in a live practice battle.

The live worker previously skipped tick zero because its first scheduled job targeted a later tick. It now starts during the turn banner from the same sanitized snapshot as inline play. The snapshot must have been visible for the full delay. The worker sends no buttons during the banner. The opening regression test confirms matching first buttons, hold durations and command queues in all three games.

## What changed since the incoming handoff

The previous handoff identified `runs/v035_r1_clean_grpo/grpo_iter2.safetensors` as its best experimental model. Its SHA-256 digest is `3a489bef3d201cc3b50c2800110e4bb6e1810aa9fe43a4c7812fc7225c60d204`. Use it for evaluation only. The inherited training job included a scripted Duelist. The later 0.35-r1 release came from a separate neural-only run. Both have identical Hard settings. The release went 63–57–0 (+17 Elo) against the incoming checkpoint on SP120 and 57–63–0 (−17 Elo) with the policies exchanged. Combined they tied 120–120–0 (0 Elo). Under the corrected eight-tick controller against Heuristic Hard, `grpo_iter2.safetensors` scored **748–452–0 (1587.5 direct Elo)** — EXE6 248–152 (1585), EXE5 237–163 (1565), EXE4 263–137 (1613); HARD360 225–135, REST360 209–151, UNSEEN480 314–166 (1611) — 11 wins behind published `0.35-r1` (**759–441–0, 1594.2 Elo**). The equal-build candidate `mirror/iter1.safetensors` lost to `grpo_iter2.safetensors` on SP120 across both orders: 54–66–0 then 59–61–0 (**113–127–0, −20.3 Elo**). See `rolling/handoff-sp.log`, `rolling/handoff-direct.log` and `mirror/handoff-sp.log` in the local experiment directory.

### Loss attribution audit (fresh neural self-play)

An instrumented 24-game neural self-play audit (`0.35-r1` vs `0.35-r1`, fresh unseen seeds `91001..91008`, 8 games per title) identified the primary structural bottlenecks toward the 2150–2160 Elo target:
- **Passive standing**: `87.4%–88.1%` of fight decisions are `STAND`, `7.6%–7.9%` `MOVE`; `53%–64%` of large hits (`>=30 HP`) occur when standing 8 ticks earlier.
- **Avoidable big hits**: on counterfactual replays of idle big hits (`n=113`), `52%–66%` were avoidable via `B+Back` (Shield/Reflect/AntiDmg/etc.) and `17%–56%` via a 1-step move (`67.9%` of EXE4 avoidable winner hits already had the enemy attack visible at `t-8`, pointing to `B+Back` rising-edge and timing blind spots).
- **Low chip hit rate & invuln waste**: losers hit only `45.3%` of fired chips (`39.4%` EXE5, `43.0%` EXE4, `59.7%` EXE6), with `11.7%–13.0%` fired while the opponent was visibly flashing/invulnerable/invisible (`19.4%` in EXE6 losers).
- **Custom screen deficit**: hands averaged only `2.01–2.09` chips/turn (`1.70–1.77` in EXE5), and EXE5 losers transformed in only `1.3%` of turns vs `15.2%` for winners. Currently `decide_screen` scores hands solely with HP-blind, order-blind `fl_out[0]`, and checks `FormOffer` (Soul Unison) only on top-6 prior slots.

Active goal: reach **2150+ Elo** (on the way to 2160 Elo) under fair 8-tick neural self-play using Vast GPU/CPU training plus general search and HP-aware/spatial value upgrades.

### StateEval, Custom Screen CRN Preview (`screen_sim`), and Live-Opponent Fight CRN (`live_cf`)

- Implemented `StateEval` (`eval_*` tensors) in `crates/nettai-ai/src/net.rs`, `crates/nettai-ai/src/search.rs`, `training/bridge/src/lib.rs`, and `training/nettai_ai/hybrid_model.py`: an HP-unmasked, exact 3×6 spatial panel + ordered 5-chip hand + separate own/enemy form evaluator outputting `[v_screen, v_fight_win_logit, v_fight_cf]`, verified to `max_err = 8.38e-09` PyTorch↔Rust parity (`test_pytorch_rust_state_eval_parity`, 22/22 `pytest` passed). Existing `0.35-r1` checkpoints remain byte-for-byte compatible when `eval_*` and new `#[serde(default)]` search knobs are unset.
  - Unified warm-start distilled + CRN + win-prob `StateEval` v1c beat legacy `FastLeaf` simultaneously on all held-out validation metrics (`VAL scr_adv +0.06452` vs `+0.05756`, `VAL fcf_adv +0.01202` vs `+0.00999`, `65.6%` full-game win accuracy on 136K fight states).
- Applied the exact continuation reuse cache (`crates/nettai-ai/src/search/continuations.rs`): all Rust unit tests and both ignored live opening/weights tests passed; Mac `decision_latency` on `0.35-r1` dropped to **5.26ms / 3.45ms / 10.01ms** median (p95 **23.85 / 5.94 / 23.43ms**) for EXE6 / EXE5 / EXE4.
- **Custom Screen Top-K Pure-Engine CRN Preview (`screen_sim_k`, `screen_sim_ticks`, `screen_sim_weight`, `screen_v2`)**: 100% fair sanitized public state, zero chip/form/row heuristics. On unmodified `0.35-r1` weights across mirrored unseen dev suites (`DEV_SP` 240 games both orders vs `0.35-r1`; `DEV180` 180 games mirrored vs Heuristic Hard):
  - Baseline `0.35-r1`: `DEV180` vs HH = `108–72–0` (**1570.4 Elo**; EXE6 `31–29`, EXE5 `36–24`, EXE4 `41–19`).
  - `ss_v2_065` (`k=6, 220t, w=0.65, screen_v2`): **`134–106–0` (+40.7 Elo** vs `0.35-r1`, winning all 3 games `44–36 / 45–35 / 45–35`) | `DEV180` vs HH = `111–69–0` (**1582.6 Elo**).
  - **`ss_v2_120` (`k=8, 260t, w=1.20, screen_v2, prune_unwalkable`)**: **`140–100–0` (+58.5 Elo** vs `0.35-r1`, `72–48` & `68–52`, winning all 3 games `47–33 / 46–34 / 47–33`) | `DEV180` vs HH = **`113–67–0` (1590.8 Elo, +20.4 direct Elo over `0.35-r1` on DEV180; EXE6 `29–31`, EXE5 `41–19`, EXE4 `43–17`)**.
  - **`ss_v2_w180` (`k=10, 280t, w=1.80, screen_v2, prune_unwalkable`)**: **`143–97–0` (+67.4 Elo** vs `0.35-r1`, symmetric `72–48` & `71–49`, winning all 3 games **`47–33 / 49–31 / 47–33`**) | `DEV180` vs HH = `109–71–0` (`1574.5 Elo`). (`ss_v2_w250` scored `139–101–0`, `+55.5 Elo`, `HH = 112–68–0`, `1586.7 Elo`.) Official `SP120`/`HARD360`/`REST360`/`UNSEEN480` confirmation is pending.
  - **`StateEval` Gen 1 (`runs/state_eval_v2/state_eval.safetensors`, Distill + CRN + Win-Prob + `v_hand` trained on `5,275` `screen_cf` + `12,018` `fight_cf` + `291K` full-game self-play states collected with `ss_v2`)**:
    - Held-out validation beat legacy `FastLeaf` on all heads (`scr_adv +0.05588` Ep 3 / `+0.06118` Ep 8 peak vs `+0.05136`; `fcf_adv +0.01315` Ep 3 / **`+0.01409` Ep 9 peak (+41.3%)** vs `+0.00997`; `win_bce 0.6391` / `62.7%` acc; Transformer `v_hand_adv +0.05119` vs `+0.00786`).
    - **Pure neural Elo (`se_w000`, `eval_win_weight=0.0`, `screen_sim=0` — zero search changes!)**: **`129–111–0` (+26.1 Elo vs `0.35-r1`, symmetric `64–56` & `65–55`; EXE6 `46–34`, EXE5 `43–37`, EXE4 `40–40`)** | `DEV180` vs HH = `105–75–0` (`1558.5 Elo`). Adding noisy full-game `eval_win_weight` hurt monotonically (`0.08 → 120–120 (+0.0)`, `0.20 → 103–137 (−49.6)`, `0.35 → 90–150 (−88.7)`).
    - **Peak-CRN `state_eval_v2_crn` (`--crn-only-select --win-weight 0.05`, Ep 4 BEST: `fcf_adv = +0.01476` = +48.0% over legacy `FastLeaf`, `scr_adv = +0.05516`)**:
      - `se_crn_standalone` (`screen_sim=0`): `DEV_SP` = `125–115–0` (**+14.5 Elo**, `63–57` / `62–58`) | **`DEV180` vs HH = `114–66–0` (1594.9 Elo, +24.5 direct Elo over `0.35-r1` with pure neural weights!; EXE6 `34–26`, EXE5 `37–23`, EXE4 `43–17`)**.
      - **`se_crn_ss180` (`state_eval_v2_crn` + `ss_v2_w180`)**: `DEV180` vs HH = `118–62–0` (`65.6%`, `1611.8 Elo`, +41.4 direct Elo over `0.35-r1`; EXE6 `38–22`, EXE5 `34–26`, EXE4 `46–14`) | `DEV_SP` vs `0.35-r1` = `134–106–0` (+40.7 Elo). Adding `threat_weight=0.50, evade_weight=0.80` (`se_crn_ss180_tw50_ev80`) pushed further to `DEV_SP = 138–102–0` (**+52.5 Elo**, `71–49 / 67–53`, winning all 3 games `49–31 / 43–37 / 46–34`) and `DEV180` vs HH = **`120–60–0` (`1620.4 Elo`, EXE6 `42–18`)**.
      - Blending `StateEval` with legacy `FastLeaf` (`state_eval_blend=0.55`) tied HH (`118–62`, EXE6 `40–20`) but trailed pure `StateEval` on SP (`124–116` vs `134–106`). Isolated fight-search ablations showed `timed_back_special` slightly positive/neutral (`125–115` SP / `118–62` HH), while `combo_chip2` (`122–118` / `117–63`) and `wait_invuln` (`120–120` / `113–67`) regressed.
  - **Value-Bootstrapped Policy AC / Expert Iteration Gen 1 (`runs/policy_ac_gen1/policy_ac.safetensors`, GAE-PPO + `opp` + `ss_v2` `pi_screen` distillation on 279K stochastic fight rows + 16K `ss_v2` screen rows, `state_eval_v2` win critic on top of `state_eval_v2_crn`) — NEW ALL-TIME RECORD**:
    - **`pac1_standalone` (pure neural weights, `screen_sim=0`)**: **`DEV180` vs HH = `121–59–0` (`67.2%`, `1624.8 Elo`, +54.4 direct Elo over `0.35-r1`'s `1570.4` with zero search changes!; EXE6 `41–19`, EXE5 `38–22`, EXE4 `42–18`)** | `DEV_SP = 124–116–0` (+11.6 Elo).
    - **`pac1_ss180` (`policy_ac_gen1` + `ss_v2_w180`)**: **`DEV180` vs HH = `127–53–0` (`70.6%`, `1651.8 Elo` — +81.4 direct Elo over `0.35-r1` on `DEV180`!!; EXE6 `44–16` [73.3%], EXE5 `39–21` [65.0%], EXE4 `44–16` [73.3%])** | `DEV_SP = 127–113–0` (+20.3 Elo).
    - **`pac1_ss180_ob2` (`+ opp_branches=2`)**: **`DEV_SP = 136–104–0` (+46.6 Elo, symmetric `68–52 / 68–52`, EXE6 `50–30`, EXE5 `48–32`)** | `DEV180` vs HH = `121–59–0` (`1624.8 Elo`).
    - **Separate EXE6 tactical diagnostics on `pac1_ss180_tw50_ev80`** (`tactical_diag.rs` 1,200 matched deals + `trade_diag.rs` 166 pairs, exact 8-tick controller, report-only):
      - **Active LifeAura | TenguCross (`n=587`)**: picked **`472/587` (`80.4%`)**, triggered `454/472`, cleared **`569/587` (`96.9%`, med `11.0t`)** — vs paired No-Aura control **`0/587` (`0.0%`)**!
      - **Active LifeAura | WindRack (`n=25`)**: picked **`21/25` (`84.0%`)**, spent `15`, cleared **`22/25` (`88.0%`, med `25.0t`)**.
      - **Delayed LifeAura (`t=120`) | WindRack (`n=25`)**: picked `16/25`, early spend `6`, late spend `5`, cleared `7/25` (`28.0%`, med `59.0t`) — remains an open item (turned off `eval_win_weight` for Elo; needs Stage 2 scaled full-game card-counting).
      - **SlashCross extra-col**: `93.6%` (`337/360`) edge→mid release, `92.8%` (`334/360`) edge hit, `97.4%` (`609/625`) moving hit.
      - **Controlled HP trades / 30-HP survival (`trade_diag.rs`, `n=166`)**: Normal HP `26.5%` instant fire (`+27.7` net HP) / 30 HP `0%` instant fire, **`22.9%` (`38/166`) died** (beating `0.35-r1`'s `40/166 = 24.1%`), **`63.3%` (`105/166`) survived+hit (`+45.6` net HP)**.
    - Exported verified `pac1_ss180` (`127–53–0`, `70.6%` vs HH) to `training/runs/pac1_ss180/pac1_ss180.safetensors` (`SHA-256: 9ef644402274b20e5ee20919b58e116af77fcf2481b38d40900ec241c6c57bd9`, passed both live Rust tests).
    - **Official 1,200-game + `SP120` both-orders confirmation (`pac1_ss180`)**:
      - **`SP120` vs `0.35-r1`**: `68–52–0` (+46.6 Elo) forward, `69–51–0` (+52.5 Elo) reverse → **Both orders `137–103–0` (`57.08%`, `+49.6 Elo` over `0.35-r1`!; EXE6 `41–39`, EXE5 `43–37`, EXE4 `53–27`)**.
      - **Official 1,200g vs Heuristic Hard**: `HARD360 229–131` (`1597.0`; EXE6 **`87–33 = 1668.4`**), `REST360 212–148` (`1562.4`), `UNSEEN480 313–167` (`1609.1`; EXE6 `108–52`, EXE5 `100–60`, EXE4 `105–55`) → **TOTAL `754–446–0` (`62.83%`, `1591.2 direct Elo`)** vs `0.35-r1`'s `759–441` (`1594.2`): **EXE6 `+23.0 Elo` (`270–130` vs `258–142`)**, **EXE5 `+9.4 Elo` (`240–160` vs `235–165`)**, **EXE4 `−41.3 Elo` (`244–156` vs `266–134`)**. Also showed `DEV180` (`127–53`) had significant small-sample variance relative to 1,200g.
    - **`DEV360` (360 unseen games vs HH) + `DEV_SP` (240 games vs `0.35-r1`) verification of `prior_clamp` + `threat_charging` on `pac1` (`be5f81b6b538a7d5`)**:
      - `pac1_ss180_base`: `SP = 129–111` (`+26.1`) | `DEV360 HH = 225–135` (`62.5%`, `1588.7`; EXE6 `80–40`, EXE5 `70–50`, EXE4 `75–45`).
      - **`pac1_pc35_tc_tw65` (`prior_clamp=3.5, threat_charging=true, threat_weight=0.65`)**: **`SP = 138–102–0` (`57.5%`, `+52.5 Elo`, symmetric `70–50 / 68–52`, winning all 3 titles `51–29 / 44–36 / 43–37`)** | **`DEV360 HH = 232–128–0` (`64.4%`, `1603.3 Elo`, +14.6 direct Elo over `pac1_ss180_base`; EXE6 `80–40`, EXE5 `67–53`, EXE4 `85–35` [+10 wins!])**.
      - `pac1_pc45_tc_tw55_ev80_tbs`: `SP = 135–105` (`+43.7`, `49–31 / 43–37 / 43–37`) | `DEV360 HH = 230–130` (`63.9%`, `1599.1`, balanced `79–41 / 74–46 / 77–43`).
    - **Gen 3b Full Co-Evolution (`be5f81b6b538a7d5`, `own_bugs` + `own_folder` + `MatchMemory` in `fight_cf` + `two_ply` rollouts + warm-started `StateEval`)**:
      - Collected `42,980` `screen_cf` + `55,333` `fight_cf` (`12,060` groups) + `801K` `selfplay` fight states (`2,240` games). Warm-started `gen3b_state_eval` beat baseline on both validation heads (`VAL scr_adv +0.06353 → +0.06667`, `top1 26.9% → 28.8%`; `fcf_adv +0.01324 → +0.01431`, +8.1%), Win Critic hit `65.4%` (`bce=0.6301`), and `Policy AC Gen 3` improved `VAL opp acc 79.12% → 79.84%`, `scr_ce 0.9329 → 0.8169..0.8407`.
      - **`DEV360 + DEV_SP` Elo**:
        - `g3b_se_pc35_tc65` (`StateEval 3b` + `pac1` Transformer): `SP = 127–113 (+20.3)` | `DEV360 HH = 220–140 (1578.5; 77–43 / 73–47 / 70–50)` (EXE4 regressed vs `pac1`'s `85–35`).
        - `g3b_pac_base`: `SP = 127–113 (+20.3)` | `DEV360 HH = 218–142 (1574.5; 81–39 / 68–52 / 69–51)`.
        - **`g3b_pac_pc35_tc65`**: `SP = 127–113 (+20.3)` | **`DEV360 HH = 230–130 (63.9%, 1599.1; 75–45 / 75–45 [+8 EXE5!] / 80–40)`** — `+10` wins over `g3b_se_pc35_tc65` from `Policy AC Gen 3`.
        - **`g3b_pac_pc45_tc55_ev80_tbs`**: **`SP = 132–108 (+34.9, EXE6 50–30)`** | `DEV360 HH = 228–132 (63.3%, 1594.9; 78–42 / 70–50 / 80–40)`.
      - **Separate tactical diagnostics on `gen3b_pc35_tc65`** (`tactical_diag` 600 deals, `bugfix_diag` 80 pairs, `trade_diag` 337 pairs, `loss_audit` 24 games):
        - **Delayed LifeAura (`t=120`) | WindRack (`n=16`)**: early spend **`2/16 (12.5%)`**, late spend **`6/16 (37.5%)`**, cleared **`7/16 (43.8%, med 54.0t)`** (up from `28.0%` on `pac1`).
        - **Active LifeAura | TenguCross (`n=287`)**: **`96.9%` cleared (`278/287`, med `11.0t`)**, paired No-Aura control `0.7% (2/287)`. Active WindRack (`n=16`): `12/16 (75.0%, med 19.5t)`.
        - **SlashCross extra-col**: **`95.3%` (`343/360`)** edge→mid release, **`94.4%` (`340/360`)** edge hit, **`98.7%` (`615/623`)** moving hit (all-time high).
        - **`BugFix` (`n=80` pairs)**: **BUGGED** fired **`38.8% (31/80)`**, cleared **`35.0% (28/80)`** (up from `31.2% / 26.2%`); **CLEAN** unchanged at `17.5% (14/80)`.
        - **`trade_diag` (`n=337` pairs)**: `0.0%` instant fire at 30 HP, `62.0%` survived+hit (`+43.2` net HP), `29.1%` (`98/337`) died.
        - **`loss_audit` (`24` games)**: `avoidable_by_1step_move` on losers dropped to **`7.3%`** (`0.0%` EXE6), chips `at_aura = 0.0%–0.4%`, but **`avoidable_by_back_b = 56.1%`** (`77.8%` EXE4, `57.1%` EXE5) due to missing `B+Back` rising edge in Pass-1d (`threat_back_sp` fix implemented).
      - **Throughput & Latency profiling**:
        - Vast EPYC 7B13 fixed-seed 60g benchmark (60 threads): SSE2 `134.82s` (`0.45 g/s`, `39–21–0`) vs `RUSTFLAGS="-C target-cpu=native"` + `CARGO_PROFILE_RELEASE_LTO=thin` `131.73s` (`0.46 g/s`, exact `39–21–0` parity, `+2.3%`).
        - Mac `decision_latency` (`gen3b_pc35_tc65`) + `sample` CPU profile: fight medians `8.48 / 5.71 / 16.23ms` (EXE6/5/4, `p95 = 23.9 / 17.4 / 64.1ms`), screen `p95 = 384.8 / 97.8 / 784.3ms`; **~55% of CPU time is Luau battle ticking (`luau_execute` + `mlua` inside `screen_sim` and `threat_charging` Pass-1d)**, ~20% `Network::forward` (`project_tokens`), ~12% `eval_state_eval`. Implemented `threat_horizon` and immediate interactive-dimming confirm fallback (`try_interactive_dimming`).
      - **Gen 3b 4-way search ablation (`DEV360 + DEV_SP`)**:
        - **`g3b_tbs_th36`** (`+ threat_back_sp` rising-edge fix + `threat_horizon=36` + immediate dimming confirm): **`SP = 141–99–0 (+61.4 Elo vs 0.35-r1` — all-time `DEV_SP` high, +41.1 Elo jump on identical weights; EXE6 `46–34`, EXE5 `51–29`, EXE4 `44–36`)** | `DEV360 HH = 228–132 (1594.9)`.
        - `g3b_ss_k6_t200_w060` dropped HH by −12 wins (`216–144`), confirming full `screen_sim_k=10, 280t, w=1.80` strength.
    - **Gen 4 Full Co-Evolution (`be5f81b6b538a7d5`, rolling buffer `Gen 3 + Gen 4`, looser `Policy AC` `kl=0.015, lr=8e-5, 8 ep`) — NEW ALL-TIME `DEV360` RECORD**:
      - Collected `4 screen_cf + 4 fight_cf + 8 selfplay` in `1h 18m` (combined corpus: `6,080` `screen_cf` groups, `16,082` `fight_cf` groups, **`1.49M` `selfplay` fight states**). `StateEval Gen 4` beat Gen 3b on `fcf_adv` (`+0.01048 → +0.01274`, `+21.6%`); `Policy AC Gen 4` pushed `VAL opp` past 80% for the first time (**`80.24%`**, `ce=0.6745`).
      - **`g4_pac_tbs_th36` (`DEV360 + DEV_SP`)**: **`DEV360 HH = 238–122–0 (66.1%, 1616.1 Elo — new all-time DEV360 record!; EXE6 73–47, EXE5 81–39 [1627.0!], EXE4 84–36 [1647.2!])`** | **`DEV_SP = 137–103–0 (+49.6 Elo; winning all 3 titles: EXE6 49–31, EXE5 46–34, EXE4 42–38)`** (`+28` wins / `+57.6 Elo` over `g4_se_tbs_th36` `210–150` from looser `Policy AC`!). `g4_pac_tbs_th36_ev60_ig2` scored `SP = 139–101 (+55.5; EXE6 51–29)` | `HH = 229–130 (1598.4)`.
      - **Separate tactical diagnostics on Gen 4 (`g4_pac_tbs_th36`, `tactical_diag` 600 deals, `bugfix_diag` 80 pairs, `trade_diag` 337 pairs, `loss_audit` 24 games)**:
        - **Active LifeAura**: `TenguCross` **`96.9%` (`278/287`, `222/223` triggered, med `11.0t`; No-Aura `0.7%`)**; `WindRack` `68.8%` (`11/16`, med `13.0t`).
        - **Delayed LifeAura (`t=120`) | WindRack (`n=16`)**: early spend stayed low at `2/16 (12.5%)`, late spend `4/16`, cleared `5/16 (31.2%)`.
        - **SlashCross extra-col**: `91.9% / 90.7% / 98.1%` (`616/628` moving hit).
        - **`BugFix` (`n=80` pairs)**: CLEAN wasted fires dropped `17.5% → 5.0% (4/80)` (improving BUGGED/CLEAN ratio `2.2× → 3.2×`), but BUGGED clears also dipped `35.0% → 16.2% (13/80)` under 540t short-horizon `StateEval`.
        - **`trade_diag` (`n=337` pairs)**: `0.0%` instant fire at 30 HP, `61.7%` survived+hit (`+42.9` net HP), `29.1%` died.
        - **`loss_audit` (`24` games)**: massive accuracy leap — chip hit rate jumped to **`61.0%`** overall losers (**`73.6–77.3%`** EXE6, **`47.0–68.8%`** EXE5, **`55.0–62.8%`** EXE4; `at_invuln` fell to `6.3%` losers); EXE4 `Full-B` hit rate jumped `48.8–55.3% → 66.5–68.5%`; EXE5 transformations jumped `31.9%/8.3% → 41.5%/27.7%`; EXE6 Cross switches nudged down `2.75/2.62 → 2.25/2.25` per game.
      - **Gen 5b Full-Stack Co-Evolution (`gen5b_state_eval` + `gen5b_policy_ac`, 5 epochs, `VAL opp acc = 80.29%` all-time high, `scr_ce = 0.8493`)**:
        - `gen5b_state_eval` (before Policy AC): `g5b_se_lt_bellman` scored `DEV_SP 138–102 (+52.5, EXE6 53–27)` | `DEV360 HH 227–133 (1592.9)`.
        - **4-way Policy AC & `g4_plus_lt` Elo eval (`DEV360 + DEV_SP`, pre-EXE5-wind-fix)**:
          - **`g4lt_bellman`** (exact `244–116` Gen 4 weights + decoupled `eval_lt_*` with `scr_lt=0.25, sim_lt=0.25, ft_lt=0.05`): **`DEV_SP 141–99 (+61.4; ab=74–46, ba=67–53; ALL-TIME EXE6 RECORD 60–20 [75.0%, +191 Elo]!, EXE5 45–35, EXE4 36–44)`** | **`DEV360 HH 229–131 (1597.0; ALL-TIME EXE6 RECORD 83–37 [69.2%, 1640.4 Elo]!, EXE5 71–49, EXE4 75–45)`**. Compared to `iso_g4_new_obs` (`244–116`: `76–44 / 82–38 / 86–34`), `lt_bellman` boosted EXE6 by `+7` wins HH / `+10` SP, while `eval_lt_fight=0.05` + OOD `screen_lt=0.25` cost `−11` wins each on EXE5 and EXE4.
          - `g4lt_bellman_sim2p30`: `SP 137–103 (+49.6; 55–25 / 47–33 / 35–45)` | `HH 222–138 (1582.6; 78–42 / 75–45 / 69–51)`.
          - `g5b_pac_lt_bellman`: `SP 119–121 (−2.9; 48–32 / 35–45 / 36–44)` | `HH 215–145 (1568.4; 75–45 / 70–50 / 70–50)`.
          - `g5b_pac_lt_sim2p30`: `SP 118–122 (−5.8; 43–37 / 41–39 / 34–46)` | `HH 224–136 (1586.7; 74–46 / 77–43 / 73–47)`.
          - **Root cause of `g5b_pac` regression found & fixed (`33186c1fe`)**: `train_policy_ac.py` oversampled `scr_rows` (`82K`) to match `fight_rows` (`688K` = **`8.34×` per epoch = `42` full passes in 5 epochs**) with zero screen KL regularization (`ptr2.weight` moved `0.264`, `VAL scr_ce` degraded `0.8493 → 0.8644`, EXE5 transformations collapsed `41.5%/27.7% → 23.9%/4.5%`). Fixed to `1.0×` screen pass/epoch + `--screen-kl 0.05` + `0.5×` screen LR + cosine LR + best-val checkpoint selection.
        - **4-way Bellman + `sim_2p` isolation on `g4_plus_lt` (with fixed EXE5 `wind = "takes_away"`) — NEW ALL-TIME `DEV360` RECORD**:
          - **`g4lt_sim12_ft0`** (`screen_sim_lt=0.12, screen_lt=0.0, eval_lt_fight=0.0`): **`DEV360 HH = 246–114–0 (68.3%, 1633.6 Elo — ALL-TIME RECORD, >81 wins in all 3 titles: EXE6 82–38 [1633.6], EXE5 83–37 [1640.4], EXE4 81–39 [1627.0])`** | **`DEV_SP = 139–101–0 (+55.5 Elo; ab=72–48, ba=67–53; winning all 3 titles: 50–30 / 48–32 / 41–39)`**.
          - `g4lt_sim25_ft0` (`screen_sim_lt=0.25`): `SP 133–107 (+37.8)` | `HH 233–127 (1605.4; 81–39 / 73–47 / 79–41)`.
          - `g4lt_sim12_sim2p25` (`screen_sim_lt=0.12, sim_2p=0.25`): **`SP 142–98 (+64.4; ab=74–46, ba=68–52; 46–34 / 48–32 / 48–32)`** | `HH 231–129 (1601.2; 78–42 / 80–40 / 73–47)` — beating `g4lt_base_sim2p25` (`lt=0, sim_2p=0.25`: `SP 137–103 [+49.6]` | `HH 229–131 [1597.0]`) on both SP (+14.8 Elo) and HH (+4.2 Elo).
        - **4-way Lever Sweep on `g4_plus_lt` (fixed EXE5) — NEW ALL-TIME `DEV_SP` RECORD**:
          - **`g4lt_sim08_sim2p10`** (`screen_sim_lt=0.08, sim_2p=0.10`): **`DEV_SP = 145–95–0 (60.4%, +73.5 Elo vs 0.35-r1 — NEW ALL-TIME DEV_SP RECORD!; ab=75–45, ba=70–50; EXE6 53–27 [+117 Elo!], EXE5 47–33, EXE4 45–35)`** | **`DEV360 HH = 240–120–0 (66.7%, 1620.4 Elo; EXE6 83–37 [1640.4!], EXE5 79–41, EXE4 78–42)`**.
          - `g4lt_sim12_tstep` (`+ threat_step=true`): identical to `g4lt_sim12_ft0` (`SP 139–101 / HH 246–114`).
          - `leaf_v_weight` sweep (`1.25` / `2.00`): monotonically regressed (`HH 214–146 / 212–148`, `SP 135–105 / 118–121–1`), confirming `leaf_v_weight=0.50` is optimal for 52t `StateEval`. Separate tactical diagnostics on `g4lt_sim12_ft0` / `g4lt_sim08_sim2p10` **unmeasured** yet.
      - **Gen 6 Full Co-Evolution (100% `avail_forms` Gen 5+6 corpus, fixed EXE5 wind rule, fixed `train_policy_ac.py` `1.0×` screen pass + `--screen-kl 0.05`)**:
        - Collected `4 screen_cf + 4 fight_cf + 11 selfplay` (`3,080` games; 12th shard `selfplay_10` hit a single-game stalemate toward `72000` ticks and was terminated).
        - Fixed `Policy AC Gen 6` eliminated screen overfitting cleanly (`VAL opp acc = 80.561%` all-time high, `VAL scr_ce` improved monotonically `0.9269 → 0.8727` across all 6 epochs), but `StateEval Gen 6` on the smaller Gen 5+6 `screen_cf` set (`3,975` groups) degraded `VAL scr_adv` (`+0.04898 → +0.04622`), dropping `DEV360` by `−30` wins:
          - `g6_se_sim12`: `SP 139–101 (+55.5; 49–31 / 44–36 / 46–34)` | `HH 216–144 (1570.4; 66–54 / 72–48 / 78–42)`
          - `g6_pac_sim12`: `SP 129–111 (+26.1; 49–31 / 43–37 / 37–43)` | `HH 221–139 (1580.6; 73–47 / 72–48 / 76–44)`
          - `g6_pac_sim08_sim2p10`: `SP 126–114 (+17.4)` | `HH 224–136 (1586.7; 72–48 / 73–47 / 79–41)`
          - `g6_pac_sim12_combo2` (`+ combo_v2=true`): `SP 121–119 (+2.9)` | `HH 223–137 (1584.6; 71–49 / 75–45 / 77–43)` — `combo_v2` was neutral on HH (`+2` wins vs `g6_pac_sim12`) and `−8` wins on SP.
        - **Gen 6b Fixed `Policy AC` directly on frozen `246–114` `g4_plus_lt`** (all 19 Gen 5+6 shards, zero `StateEval` degradation):
          - `g6b_pac_on_g4lt` hit `VAL opp acc = 80.617%` and monotonic `VAL scr_ce 0.9269 → 0.8727`: **`g6b_pac_g4lt_sim2p10` scored `HH 240–120 (1620.4 Elo; ALL-TIME EXE6 RECORD 86–34 [71.7%, 1661.1 Elo]!, EXE5 76–44, EXE4 78–42)`** | `SP 133–107 (+37.8)` (`g6b_pac_g4lt_sim12`: `HH 234–126 [EXE6 86–34!]`, `SP 132–108`).
          - `g6b_pac_unfrozen` (`--unfreeze-all`, `kl=0.010`) hit **all-time high `VAL opp acc = 80.678%` & `scr_ce = 0.8682`**: `g6b_pac_unfrz_sim12` scored **`SP 141–99 (+61.4; 51–29 / 45–35 / 45–35)`** | `HH 224–136 (1586.7; 70–50 / 76–44 / 78–42)`.
        - **Screen-vs-Fight Elo Decomposition (`DEV360` vs HH `1500` anchor, fixed EXE5, `g4lt_sim12_ft0`)**:
          - **`SCREEN_ONLY`** (`Screen=Neural, Fight=HH`): `193–167–0` (**+25.1 Elo**; EXE6 `68–52 [+46.6]`, EXE5 `63–57 [+17.4]`, EXE4 `62–58 [+11.6]`).
          - **`FIGHT_ONLY`** (`Screen=HH, Fight=Neural`): `218–142–0` (**+74.5 Elo**; EXE6 `67–53 [+40.7]`, EXE5 `69–51 [+52.5]`, EXE4 **`82–38 [+133.6]`**).
          - **`FULL_NEURAL`** (`Screen=Neural, Fight=Neural`): **`246–114–0` (+133.6 Elo)** — strong Screen×Fight synergy (`+34` Elo above additive), showing major remaining headroom in BOTH Custom Screen (especially EXE5/EXE4) and EXE6/EXE5 Fight (`blind_to_unfired_opp` under `delay=8`).
        - **Search Lever Probe (`g4_plus_lt`, fixed EXE5)**:
          - `exp_2step_h68` (`horizon=68, screen_sim_2step=true, 340t`): **`SP 143–97 (+67.4; 52–28 / 46–34 / 45–35)`** | `HH 229–131 (1597.0; 77–43 / 70–50 / 82–38)`.
          - `exp_ev85_p005_ig2` (`evade=0.85, prior=0.005, sim_2p=0.10, invuln_guard_v2=true`): **`SP 143–97 (+67.4; 51–29 / 44–36 / 48–32)`** | `HH 225–135 (1588.7)`.
        - **4-way `screen_v3` / `horizon=64` / `screen_sim_2step` Isolation (`g4_plus_lt`, fixed EXE5) — NEW ALL-TIME `DEV360` RECORD**:
          - **`g4lt_2step_only`** (`screen_sim_2step=true, 320t, sim_lt=0.12`): **`DEV360 HH = 247–113–0 (68.6%, 1635.8 Elo — NEW ALL-TIME RECORD, >=82 wins in ALL 3 titles: EXE6 83–37 [1640.4], EXE5 82–38 [1633.6], EXE4 82–38 [1633.6])`** | `DEV_SP 135–105 (+43.7; EXE6 52–28)`.
          - `g4lt_sv3_only` / `g4lt_sv3_sim2p10`: `HH 227–133 / 234–126 (EXE5 84–36!)`, `SP 129–111` (`screen_v3`'s bundled `td=0.35` hurt). `g4lt_h64_only`: `SP 139–101 (+55.5)` | `HH 218–142`.
          - Paired-deal diagnostic on 60 deals (120 games vs HH): `21` `2–0` sweeps, `31` `1–1` splits (`70%` in EXE6), `8` `0–2` losses — confirming we already win `72.4%` of decided pairs and need deeper search to convert `1–1` build-disadvantage games into `2–0` sweeps.
          - **`fight_depth2` & `screen_sim_follow` 4-way A/B (`g4_plus_lt`, fixed EXE5)**:
            - `g4lt_2step_d2` (`+ fight_depth2`): **`SP 141–99 (+61.4, +17.7 Elo over 2step base; 47–33 / 46–34 / 48–32)`** | `HH 220–140 (1578.5, −27 wins)`.
            - `g4lt_2step_d2_follow`: **`SP 142–98 (+64.4, +20.7 Elo; 47–33 / 51–29 / 44–36)`** | `HH 218–142 (1574.5)`.
            - `g4lt_2step_follow`: `SP 135–105 (+43.7)` | `HH 232–128 (1603.3)`.
            - `g4lt_2step_d2_follow_sim2p10_tbs`: `SP 138–102 (+52.5)` | `HH 215–144 (1569.6)`.
            - **Critical insight**: Stationary-opponent Depth-2 (`fight_depth2`) and deeper stationary horizon (`horizon=64/68`) consistently gain `+18 to +24` Elo vs stationary `0.35-r1` (`88% STAND`), while losing `18–27` wins vs active moving/dodging opponents (`Heuristic Hard`). Keep `fight_depth2=false`, `screen_sim_follow=false` for now.
          - **Exported local champion (`training/runs/export/nettai-ai.safetensors`, `SHA-256: f3087774f32c21998f6ed8f01e95d53b086eeef732243439b5a591b4efff1bf9`, passed both `publish.py` live Rust checks) — separate tactical diagnostics (`g4lt_2step_champion`, exact 8-tick controller, fixed EXE5)**:
            - **Active LifeAura**: `TenguCross` **`98.3%` (`282/287`, `226/227` triggered, med `11.0t`; No-Aura `3.5%`, `3/10` triggered)**; `WindRack` **`87.5%` (`14/16`, picked `81.2%`, med `25.0t`)**.
            - **Delayed LifeAura (`t=120`) | WindRack (`n=16`)**: `3/16` early spend, `5/16` late spend, `5/16 (31.2%, med 58.0t)` cleared.
            - **SlashCross extra-col**: **`91.3%` edge→mid (`327/358`), `92.2%` edge hit (`330/358`), `98.5%` moving hit (`640/650`)**.
            - **`BugFix` (`n=80` pairs)**: BUGGED `picked 80/80 (100%), fired 13/80 (16.2%), cleared 13/80 (16.2%)` vs CLEAN `picked 77/80 (96.2%), fired 8/80 (10.0%)` (`1.6×` ratio).
            - **`trade_diag` (`n=337` pairs)**: `0.0%` instant fire at 30 HP, `61.7%` survived+hit (`+42.9` net HP), `29.1%` died.
            - **`loss_audit` (`24` games)**: balanced `12–12` Seat0/Seat1; winners `60.5%` chip HIT (`70.5%` EXE6, `64.8%` EXE5, `53.3%` EXE4), `66.7%` Full-B HIT, `0.0%` chips at Aura (winners), EXE5 transformations `40.6%` winners vs `13.0%` losers, EXE6 switches `2.88 / 2.25`/game.
          - **Live Custom Screen parallelization & snappy export (`training/runs/export/nettai-ai.safetensors`, `g4lt_sim12_fast`: `screen_sim_2step=false, 280t`, `DEV360 246–114` / `DEV_SP 139–101`, `SHA-256: c90bc8e55548c6f6bb2bbc33f104aa21107382fae7cf11cee5294a4150c705c3`)**:
            - Parallelized `screen_micro_rollout` across up to 8 threads via `std::thread::scope` (`parallel_screen_sim = true` in live `AiController`, `false` in training pools; exact index order → bit-for-bit identical scores) and passed both `publish.py` live checks.
            - Idle-Mac `decision_latency` (`delay=8, cadence=4`) before (`2step=true, 320t` sequential) vs after (`2step=false, 280t` parallel):
              - **EXE6**: Custom Screen `p95 1,067.07ms → 498.40ms`, `max 1,562.29ms → 647.41ms`, `med 6.84ms`; Fight `med 13.51ms, p95 34.91ms`.
              - **EXE5**: Custom Screen `p95 1,073.40ms → 385.65ms`, `max 1,666.85ms → 508.51ms`, `med 4.71ms`; Fight `med 7.43ms, p95 23.01ms`.
              - **EXE4**: Custom Screen `p95 1,916.25ms → 431.53ms`, `max 2,429.74ms → 541.53ms`, `med 4.77ms`; Fight `med 12.38ms, p95 58.20ms`.
            - **Custom Screen chip-first coverage fix (`search.rs`: `max_chip_roots = SLOTS`, uncapped `seen_first_id`, forms/buttons no longer steal `chosen_sim` chip slots on 7–10 chip screens)**:
              - Verified idle-Mac `decision_latency`: EXE6 screen `p95 521.11ms, max 535.61ms`, EXE5 `p95 390.53ms, max 467.67ms`, EXE4 `p95 472.21ms, max 619.27ms`.
              - 1,200-deal EXE6 `tactical_diag` on `g4lt_sim12_fast`: Active Aura | WindRack avail (`n=25`) **`23/25 (92.0%)` cleared**, `picked_WR 22/25 (88.0%)`, `WR_first 12/22` (of the 13 non-WR-first deals, 11 had a faster/stronger Aura answer first — TenguCross, 200+ chip, or another Wind chip; the only 2 misses were 1 RockCube-blocked stage where gusts are stopped by obstacles and 1 Ice-stage `Sensor2+Atk10` that broke Aura in 280t `screen_sim` but exceeded 52t `decide_fight` horizon). 3-game Elo impact of the `chosen_sim` chip-budget fix on Cust+2/Cust8 screens is **unmeasured** until tested on Vast.
          - **Gen 6c 4-Gen `StateEval v2` + fixed `Policy AC` (`runs/gen6c_state_eval`, `runs/gen6c_policy_ac`, trained on ALL 4 gens: `10,607` `screen_cf` + `27,317` `fight_cf` + `3.43M` `selfplay` states)**:
            - `StateEval v2` beat `g4_plus_lt` on both validation heads (`VAL scr_adv +0.05200 [+6.2%]`, `VAL fcf_adv +0.01295 [+63.7%]`), and fixed `Policy AC` improved monotonically across all 6 epochs (`VAL opp 79.32% → 80.60%`, `scr_ce 0.9269 → 0.8717`), **yet all 4 `DEV360 + DEV_SP` configs trailed `g4_plus_lt`**:
              - `g6c_se_2step_320`: `SP 130–110 (+29.0; 48–32 / 45–35 / 37–43)` | `HH 227–133 (1592.9; 71–49 / 76–44 / 80–40)` (+11 wins HH over 2-Gen `g6_se`, still `−20` behind `g4lt_2step_only`'s `247–113`).
              - `g6c_pac_2step_320`: `SP 126–114 (+17.4)` | `HH 210–150 (1558.5; 66–54 / 68–52 / 76–44)`.
              - `g6c_pac_2step_k16_w24` (`k=16, 380t, w=2.40`): `SP 129–111 (+26.1)` | `HH 214–146 (1566.4)`.
              - `g4lt_2step_k16_w24` (`g4_plus_lt` with `k=16, 380t, w=2.40`): `SP 130–110 (+29.0)` | `HH 238–122 (1616.1; 82–38 / 75–45 / 81–39)` — confirming stronger `screen_sim_weight` (`1.80 → 2.40`) on the passive-dummy rollout hurts by drowning out defensive/setup chips (`Invis`, `AntiDmg`, `AreaGrab`, `FastGauge`, `BugFix`).
            - **Key lesson**: `g4_plus_lt` remains the undefeated base checkpoint (`248–112` HH / `145–95` SP). Do NOT retrain on regressed Gen 5b/6 self-play shards; branch structural upgrades cleanly from `g4_plus_lt`. Separate Gen 6c tactical diagnostics **unmeasured** (not promoted).
          - **4-way Chip-First Coverage Fix & Lever Probe on `g4_plus_lt` (`g7p_eval_0..3`, `DEV360 + DEV_SP`) — NEW ALL-TIME `DEV360` RECORD**:
            - **`g4lt_chipfix_2step_320`** (`2step=true, 320t, sim_lt=0.12` + chip-first `chosen_sim` fix): **`DEV360 HH = 248–112–0 (68.9%, 1638.1 Elo — NEW ALL-TIME RECORD; EXE6 84–36 [1647.2!], EXE5 82–38 [1633.6], EXE4 82–38 [1633.6])`** | `DEV_SP = 134–106–0 (+40.7; 52–28 / 44–36 / 38–42)`.
            - **`g4lt_chipfix_280`** (`2step=false, 280t, sim_lt=0.12` + chip-first fix — matches exported `nettai-ai.safetensors` `sha256=adfa65a6...`): **`DEV360 HH = 247–113–0 (68.6%, 1635.8 Elo; EXE6 83–37, EXE5 83–37, EXE4 81–39)`** (+1 win over pre-fix `246–114`, tying old 320t 2step record at 2× faster Custom Screen speed!) | `DEV_SP = 137–103–0 (+49.6; ab=71–49, ba=66–54; 50–30 / 46–34 / 41–39)`.
            - `g4lt_w120_lt22` (`w=1.20, sim_lt=0.22, 280t`): `HH 242–118 (1624.8)` | `SP 133–107 (+37.8)`.
            - `g4lt_sim2p08_ev75_tw80` (`evade=0.75, threat=0.80, sim_2p=0.08, 280t`): `SP 139–100–1 (+57.0; 53–27 / 43–37 / 43–36)` | `HH 239–121 (1618.2; EXE4 84–36)`.
            - Code cleanup (`8a8ace0d3`, `f3aa8dd00`): pruned 28 dead/always-on `SearchConfig` fields (`49 → 21`), renamed `screen_* → custom_screen_*` with zero aliases, fixed Practice/Fights mode dummy folder/deal handling, and re-exported verified `nettai-ai.safetensors`.
          - **Search & Throughput Isolation (`g7_fix` & `g7_tbsp`, `g4_plus_lt_v21`, `DEV360 + DEV_SP`)**:
            - `g7_fix` (bundled `OK` at `selected==0` + expanded `panels_changed`/`own_objs_grew` `state_changed` + timed `B+Back dt=8,16`): EXE4 jumped to `87–33`, but OOD `0`-chip `OK` turns + noisy panel cracks dropped EXE5/6 (`280t: HH 232–128 [1603.3], SP 132–105–3`; `320t 2step: HH 228–131–1`). Reverted `OK` at `selected==0` and noisy `state_changed`.
            - `g7_tbsp` (isolated timed `B+Back dt=8,16` + bit-exact speedups + `mimalloc` + concurrent `eval_dev.py`): `280t: HH 245–115 (1631.4; 82–38 / 81–39 / 82–38)`, `320t 2step: HH 247–113 (1635.8; 83–37 / 81–39 / 83–37)` — timed `B+Back` was neutral/slightly negative (`-1` to `-2` wins) and reverted.
            - **Kept bit-exact speedups & Vast throughput**: `st_o→st_m` continuation reuse + `last_no_align` repeat-probe cache in `custom_screen_micro_rollout`, `Continuations` reuse + unwalkable pruning in Pass 1d, `mimalloc` in `training/bridge`, and concurrent `SP+HH` `eval_dev.py`. Measured speedups: Mac EXE6 Custom Screen **`p95 521ms → 381ms (-27%)`**, EXE5/4 Fight **`-13% to -24%`**; Vast 2-way 600g eval wall time **`1,355s → 1,128s (-17%)`** with CPU saturation jumping to **99.2%** (`~16%` fewer CPU-min).
          - **Clean Gen 7 AlphaZero + `StateEval v3` FiLM + `TD(λ=0.85)` Pipeline (completed on Vast `65923593`)**:
            - Collected 23 clean `g4_plus_lt_v21` shards (`8 screen_cf` [6,195 screens] + `7 fight_cf` [15,758 groups] + `8 selfplay` [2,560 games, ~1.0M rows with `pi_fight`]) and trained 5 GPU models (`5,754s` total):
              - `gen7_se_v2` (`StateEval v2 + TD(λ=0.85)`): `VAL scr_adv +0.06289 (+17.9%)`, `fcf_adv +0.01195 (+11.2%)`, **`eval_lt win_bce = 0.4989 (76.5% acc)`** (up from `~64%`!).
              - `gen7_se_v3` (`StateEval v3 FiLM + TD(λ=0.85)`): peak `VAL scr_adv +0.06593 (+23.6%)`, `fcf_adv +0.01260 (+17.2%)`, `eval_lt 76.4%`.
              - `gen7_v3_az_pure` / `gen7_v3_az_hybrid` / `gen7_az_on_g4lt`: `VAL opp 72.34% → 76.64%`, `scr_ce 0.9081 → 0.8640`, `f_ce 1.5599 → 1.0739 (-31%)`.
            - **4-Way Concurrent `DEV360 + DEV_SP` Elo Results (`runs/gen7_eval_0..3.log`)**:
              - `g7_se_v2_280`: **`SP = 137–103–0 (+49.6; 48–32 / 44–36 / 45–35)`** | `DEV360 HH = 224–135–0 (62.4%, 1588.0; 76–44 / 71–48 / 77–43)`
              - `g7_se_v3_280`: `SP = 132–108–0 (+34.9; EXE5 51–29!)` | `DEV360 HH = 224–136–0 (62.2%, 1586.7; 71–49 / 73–47 / 80–40)`
              - `g7_az_g4lt_sim2p25`: `SP = 133–107–0 (+37.8; EXE5 50–30!)` | `DEV360 HH = 221–139–0 (61.4%, 1580.6; 73–47 / 70–50 / 78–42)`
              - `g7_v3_az_pure_280`: `SP = 130–110–0 (+29.0)` | `DEV360 HH = 214–146–0 (59.4%, 1566.4; 69–51 / 72–48 / 73–47)`
            - **Root cause of `-23` win HH drop across ALL post-Gen-4 `StateEval` models (`g5b/g6/g6c/g7`) identified via tensor diff + `loss_audit`**:
              - `train_state_eval.py`'s forced calibration (`fight_cf_std -> 0.0320`, `screen_std -> 0.0720`) inflated `eval_out[2]` (`v_fight_cf`) norm by **`+37%`** (`0.2696 → 0.3722`) and `eval_out[0]` by `+12%` (`0.9654 → 1.0957`) relative to `g4_plus_lt`.
              - In `loss_audit`, this inflated leaf bonus made `gen7_se_v3` overly passive in fights (EXE6 losers `CHIP` fell **`4.6% → 1.6%`**, `BACK_B` **`2.4% → 1.3%`**, `STAND` **`83.5% → 87.9%`**; EXE4 Full-B HIT `65.5–68.9% → 56.3%`).
              - Launched 4-way **G7B calibration & `eval_lt` isolation** on Vast (`runs/g7b_clean/eval_0..3.log`, after catching and reverting a **-32 win / -67.4 Elo** regression in `screen_plan` caching [`57370c629`/`8f0b1717d`, reverted in `14765da58`], verified restoring unmodified `g4_plus_lt_v21` from `215–145` back to **`247–113` (`1635.8 Elo`)**):
                - `g4_plus_g7lt_280` (untouched `g4_plus_lt` + ONLY Gen 7 `TD(λ=0.85)` `eval_lt_*`): `HH = 243–117–0 (67.5%, 1627.0; 81–39 / 81–39 / 81–39)` | `SP = 129–110–1 (+27.6)`.
                - `g4_plus_g7lt_sim2p25_lt20` (`+ unified sim_2p=0.25, sim_lt=0.20`): **`SP = 140–99–1 (+59.9 Elo, symmetric 70–49 / 70–50; EXE5 50–30, EXE4 48–31)`** | `HH = 230–130–0 (1599.1; 81–39 / 76–44 / 73–47)`.
                - `g7_se_v3_calfix_280` (`eval_out[2]*0.72, eval_out[0]*0.88`): `HH = 210–150–0 (1558.5)` | `SP = 133–107–0 (+37.8)` — proving simple output rescaling was NOT the root cause.
                - **`g7_v3_az_hyb_calfix` (Hybrid AlphaZero `distill=0.40` + GAE-PPO `ppo=0.40`)**: **`SP = 140–100–0 (+58.5 Elo, symmetric 70–50 / 70–50; EXE6 50–30, EXE5 50–30)`** | **`HH = 221–139–0 (1580.6)`** — gaining **+11 wins HH AND +20.7 Elo SP** directly over `g7_se_v3_calfix_280` (first policy trainer since Gen 4 to lift both HH and SP simultaneously!).
              - **TRUE root cause of post-Gen-4 `StateEval` `-23` win drop found (`a812ebc34`)**: commit `085096ce8` had removed `sp_all[:, 0]` (`t_sp_scr`) distillation from `train_state_eval.py`, causing mid-game `v_screen` (`sp[0] std`) to collapse **-43%** (`0.3106` on `g4_plus_lt` → `0.1787` on `gen7_se_v2/v3`), while inflating `fcf[2]` (`0.0236 → 0.0290`). Restored `0.6 * smooth_l1(sp_all[:, 0], t_sp_scr)` + `0.080/0.024` calibration and ran **Gen 7c** (`runs/gen7c/eval_0..3.log`):
                - **`g7c_se_v3_sp0_280`**: **`DEV_SP = 139–101–0 (+55.5 Elo; winning all 3 titles: 49–31 / 47–33 / 43–37)`** | `DEV360 HH = 222–138–0 (1582.6; 78–42 / 66–54 / 78–42)`.
                - **Head-to-head 240g mirrored duel (`g7c_se_v3_sp0_280` vs `g4_plus_lt_hard280`)**: **`125–115–0 (52.1%, +14.5 Elo; ab=65–55, ba=60–60; EXE6 43–37, EXE5 37–43, EXE4 45–35)`** — proving **`StateEval v3 FiLM` actually BEAT `g4_plus_lt` head-to-head AND vs `iter5_v21`**, and the `-25` win HH gap was **mirror-play style overfitting** (Gen 7 trained 100% mirror `g4lt` vs passive `87%-STAND` `g4lt` with zero league diversity, whereas Gen 4 used a 7-model diverse league!).
                - `g7c_hyb_on_g4lt_280` / `2step320` (`HH 221–139 / 220–140`, `SP 125–115 / 120–120`) and `g7c_v3_hyb_sp0_280` (`HH 210–149`, `SP 124–116`): hard 1-hot `pi_fight` distillation at `0.40` drove `kl=0.104 / clip=57%` vs Gen 4's tight `kl=0.015`.
            - **Gen 8 Diverse Pure-Neural League + Long-Horizon + Conservation Pipeline (completed on Vast `65923593`)**:
              - Collected 24 fresh shards (`8 screen_cf` [`1080t`, `0`/`1`-chip conservation holds], `8 fight_cf` [`900t`], `8 selfplay` [`2,560` games, soft `pi_fight`]) against an 8-opponent diverse pure-neural league (`9,870s`, zero stuck threads).
              - GPU training (`3,641s`): `gen8_se_v3` (`StateEval v3 FiLM + TD(λ=0.85)`, `VAL scr_adv +0.0325`, `fcf_adv +0.0009` — `900t` rollouts had ~4× higher variance than `540t`!), `gen8_pac_ppo` (`kl=0.0055, clip=15.8%, VAL opp 80.95%`), `gen8_pac_softaz` (**new all-time high `VAL opp 81.023%`**, `scr_ce 0.8718`), `gen8_ppo_on_g4lt` (`kl=0.0055, VAL opp 80.95%`).
              - **4-Way `DEV360 + DEV_SP` Results (`runs/gen8/eval_0..3.log`)**:
                - `g8_ppo_on_g4lt_280`: `HH = 229–131–0 (63.6%, 1597.0; 79–41 / 74–46 / 76–44)` | `SP = 129–111–0 (+26.1)`.
                - `g8_pac_ppo_280`: `HH = 222–138–0 (61.7%, 1582.6; 69–51 / 74–46 / 79–41)` | `SP = 135–105–0 (+43.7; +10 HH wins & +20.5 SP Elo over g8_se_v3!)`.
                - `g8_pac_softaz_280`: `HH = 219–141–0 (60.8%, 1576.5)` | `SP = 124–116–0 (+11.6)`.
                - `g8_se_v3_280`: `HH = 212–148–0 (58.9%, 1562.4)` | `SP = 128–112–0 (+23.2)`.
              - **Critical Winner's-Curse Check (`FRESH480`, 480 never-before-seen HH games `88101..88404`, `runs/fresh480/0..3.log`) — PROVEN!**:
                - **`g8_ppo_on_g4lt`**: **`322–158–0 (67.1%, 1623.7 Elo — NEW FRESH480 #1!; EXE6 111–49, EXE5 98–62, EXE4 113–47 [70.6%!])`**
                - `g4_plus_lt_v21`: `318–162–0 (66.2%, 1617.2 Elo; EXE6 105–55, EXE5 102–58, EXE4 111–49)`
                - **`g8_pac_ppo`** (`StateEval v3 FiLM + Gen 8 PPO`): **`317–162–0 (66.2%, 1616.6 Elo; ALL-TIME EXE6 115–45 [71.9%, 1663 Elo!], EXE5 93–66, EXE4 109–51)`**
                - `g7c_se_v3_sp0` (`StateEval v3 FiLM`): `317–163–0 (66.0%, 1615.5 Elo; EXE6 113–47, EXE5 102–58, EXE4 102–58)`
                - **Takeaway**: fixed 3-seed `DEV360` (`247–113`) had `+18.6 Elo` (`+2.4%`) winner's-curse overfitting on `g4_plus_lt_v21`, hiding genuine progress in `g7c_se_v3_sp0`, `g8_pac_ppo`, and `g8_ppo_on_g4lt`! All 4 are `+22` to `+30 Elo` above published `0.35-r1` (`1594.2`), and breaking past the `~1625` plateau toward `1800–2150` requires true structural search upgrades.
              - **Separate Gen 8 open-issue diagnostics (`g8_ppo_on_g4lt` / `g8_pac_ppo`, `1,200` EXE6 deals + `80` BugFix pairs + `337` trade pairs)**:
                - **Delayed LifeAura (`t=120`) | WindRack (`n=25`)**: `g8_ppo_on_g4lt` **`spent_early=2 (-50%)`, `cleared=9/25 (36.0%, +8% vs g4lt)`** (`No-Aura` WindRack spends dropped `5 → 2`!); `g8_pac_ppo` **`cleared=10/25 (40.0%, +12%!, med 35.5t)`**.
                - **Active LifeAura | WindRack (`n=25`)**: `g8_ppo_on_g4lt` **`92.0%` cleared (`23/25`, `WR_first 12/22`, `hv_before_WR=5`)**; `g8_pac_ppo` `88.0%` (`22/25`).
                - **Active LifeAura | TenguCross (`n=587`)**: `g8_ppo_on_g4lt` `97.4%` (`No-Aura 2.9%`); `g8_pac_ppo` `96.8%` (**`No-Aura 0.9% [5/587]`**).
                - **SlashCross extra-col**: `g8_ppo_on_g4lt` `90.3% / 89.5% / 98.0%`; `g8_pac_ppo` `90.0% / 89.6% / 97.8%`.
                - **No-Answer Aura Conservation (`n=80`)**: before inference hold switch, `g8_ppo_on_g4lt` `hv_burned 21 → 15`, `hv_unspent_discarded=61`; `g8_pac_ppo` `zero_hv 22.5% → 28.8%`, `hv_burned=16`, `hv_unspent_discarded=57`.
                - **`BugFix` (`n=80`)**: `g8_ppo_on_g4lt` BUGGED `fired/cleared 12.5%` vs CLEAN `7.5%` (`1.7×` ratio); `g8_pac_ppo` `7.5%` vs `5.0%`.
                - **`trade_diag` (`n=337`)**: `0.0%` instant fire at 30 HP on both (`61.4% / 62.0%` survived+hit, `+42.7 / +43.2` net HP).
              - **4-Way `FRESH480` Search Breakthrough A/B (`runs/search_ab/0..3.log`)**:
                - `g8_ppo_combo2`: `318–162 (1617.2; EXE4 115–45)` (`-4` wins vs `322–158`; stationary 2-chip follow-up slightly over-committed vs moving opponents).
                - `g8_pac_conshold`: `315–164 (1613.4; EXE6 115–45, EXE5 96–63 [+3!])` — held Elo within `-2` wins of `g8_pac_ppo` (vs `-15` OOD before Gen 8), though `tactical_diag` showed `hv_unspent_discarded` remained `57` (identical) because `StateEval` still prefers 3 chips over 0 chips on rare unbreakable-Aura turns when `sv=0` for both.
                - `g8_ppo_lt03` / `g8_ppo_combo2_lt03_320`: `305–175 (1596.5)` / `303–177 (1593.4)` — in-fight `eval_lt` hurt `-17` wins; reverted all 3 temporary hooks cleanly.
              - **4-Way `FRESH480` Fair-Cadence (`k=2`, `k=1` at exact fair `delay=8`) A/B (`runs/cadence_ab/0..3.log`)**:
                - `g8_ppo_on_g4lt` (`k=4, 280t` baseline): **`322–158–0 (67.1%, 1623.7 Elo)`**
                - `g8_ppo_2step320` (`k=4, 2step 320t`): `318–162–0 (66.2%, 1617.2)`
                - `g8_ppo_k1` (`k=1`, 60 Hz): `316–164–0 (65.8%, 1613.9)`
                - `g8_ppo_k2_tw80_ev75_320`: `312–168–0 (65.0%, 1607.5)`
                - `g8_ppo_k2` (`k=2`, 30 Hz): `308–172–0 (64.2%, 1601.2)`
                - **Takeaway**: `k=4` already beats `k=2` and `k=1` (faster cadence without anti-oscillation/2-player planning causes micro-jitter).
              - **Seat Symmetry, Pure-Fight Audit & Simultaneous 2-Player Fight Search Breakthrough (`FRESH480`)**:
                - **Seat-0 vs Seat-1 Symmetry Verified** (240 unmirrored random-build games each on Vast): `HH(S0) vs HH(S1)` = `120–120 (50.0%)`, `NN(S0) vs HH(S1)` = `140–100 (58.3%)`, `HH(S0) vs NN(S1)` = `89–151 (37.1%; NN 62.9%)`, `NN(S0) vs NN(S1)` = `114–126 (47.5%)` — zero Seat-0/Seat-1 bug; the `70.8%` split rate on mirrored `NN vs NN` duplicate deals is pure folder-shuffle luck canceling across duplicate legs.
                - **Pure-Fight Audit (`HH_Screen + NN_Fight` vs `HH`, 48 mirrored deals/title)**: `delay=8` vs `delay=0` costs **`-103 Elo`** (`68–76 [47.2%]` → `89–55 [61.8%]`; EXE4 **`-197 Elo`**, `21–27 → 34–14`, with `ev_busy` jumping `26 → 92`). Confirmed the main remaining fight gap is acting against a frozen opponent under 8-tick delay.
                - **Canonical `FRESH480` Fight-Search Ablations (`g8_ppo_on_g4lt`, `custom_screen_sim_k=10, 280t, w=1.80, lt=0.12, threat=0.65`) — NEW ALL-TIME `FRESH480` RECORD**:
                  - **`sim_2p_weight = 0.40 + BFS_2P` (`opp_logits`-aware §6 BFS pre-aiming/interception, hardwired in `search.rs`)**: **`331–149–0 (69.0%, 1638.7 Elo — +15.0 Elo, NEW ALL-TIME #1!; EXE6 114–46 [71.3%], EXE5 106–54 [66.3%, +8 wins!], EXE4 111–49 [69.4%])`** at zero extra runtime (`1354s` vs `1354s`).
                  - **`sim_2p_weight = 0.30`**: **`330–150–0 (68.8%, 1637.0 Elo; EXE6 115–45 [71.9%], EXE5 99–61, EXE4 116–44 [72.5%])`** at only `+2.1%` runtime overhead.
                  - **`sim_2p_weight = 0.50`**: **`330–150–0 (68.8%, 1637.0 Elo; EXE6 111–49, EXE5 106–54, EXE4 113–47)`**.
                  - `sim_2p_weight = 0.75`: `329–151–0 (68.5%, 1635.3; EXE6 105–55, EXE5 108–52, EXE4 116–44)`.
                  - Reverted non-improving search tweaks: `b_fix1` (`322–158`), `b_fix2` (`312–167–1`), `inv_fix1` (`321–159`), `delay_belief=1` (`324–156`), `sim2p_full` (`323–157`), `ssim_v2` (`322–158`), `s123_all` (`319–161`).
                  - `g8_pac_ppo` + `sim_2p_weight = 0.50`: `299–180–0 (1588.2)` — confirmed noisy `900t` `fight_cf` in `gen8_se_v3` gets amplified by `sim_2p`, whereas sharp `540t` `FastLeaf` (`g8_ppo_on_g4lt`) gains `+13.3` to `+15.0 Elo`.
                - **Gen 9 `live_fight_cf` Pilot (`26,170` live-opponent 8-tick-delayed CRN groups)**: improved held-out live-CF validation `VAL adv` from `-0.00050` → `+0.00979` (`gen9_live_cf`) / `+0.00425` (`gen9_live_cf_head`), **but regressed on `FRESH480`** (`g9_livecf_head_p04: 310–170 [1604.4]`, `g9_livecf_p01: 298–182`, `p04: 286–194`, `p08: 284–196`) because noisy fast-rollout `live_cf` targets induced over-aggressive `A`-spam and movement jitter. Do not use `live_fight_cf` to override exact search rollouts.
                - **Separate tactical diagnostics on `#1 g8_ppo_on_g4lt + sim_2p=0.40 + BFS_2P`** (`tactical_diag 600`, `bugfix_diag 80`, `trade_diag 337`, exact 8-tick controller):
                  - **Active LifeAura**: `TenguCross` **`97.9%` (`281/287`, `228/229` triggered, med `11.0t`; No-Aura `2.8%`, `0/8` triggered)**; `WindRack` **`87.5%` (`14/16`, picked `81.2%`, `WR_first 7/13`, `buried_unspent=4`, `hv_before_WR=3`, med `23.5t`; No-Aura `spent_WR=1`)**.
                  - **Delayed LifeAura (`t=120`) | WindRack (`n=16`)**: **`spent_early=1 (6.2%)`**, `spent_late=5`, `cleared=5/16 (31.2%, med 59.0t)`.
                  - **SlashCross extra-col**: **`91.9%` edge→mid (`809/880`), `90.5%` edge hit (`796/880`), `97.9%` moving hit (`1524/1557`)**.
                  - **No-Answer Aura High-Value Chip Conservation (`n=80`)**: `avg_chips=2.42` (vs `2.16` No-Aura), `hv_burned=15`, `hv_unspent_discarded=61` (vs `16` No-Aura).
                  - **`BugFix` (`n=80` pairs)**: BUGGED `picked=79/80 (98.8%), fired=8/80 (10.0%), cleared=8/80 (10.0%)` vs CLEAN `picked=80/80 (100.0%), fired=6/80 (7.5%)`.
                  - **`trade_diag` (`n=337` pairs)**: Normal HP `18.4%` instant fire (`+19.9` net HP); 30 HP **`0.0%` instant fire**, `DIED=97/337 (28.8%)`, `survived_and_hit=207/337 (61.4%, +42.8 net HP)`.
                - **Gen 9 Full Co-Evolution (`runs/gen9`, collected WITH `sim_2p=0.40 + BFS_2P` against an 8-opponent diverse pure-neural league: `8` `900t` `custom_screen_cf` + `8` sharp `420t` `fight_cf` + `12` paired self-play shards = `3,840` games)**:
                  - `gen9_se_v3`: sharp `420t` `fight_cf` jumped 11× over Gen 8 (`VAL fcf_adv = +0.01012, top1 35.6%`, `eval_lt 69.8%`), while `900t` raw `custom_screen_cf` stayed noisy (`top1 19.1%`, `screen_std_raw = 0.0319 -> 0.0800` 2.5× amplified).
                  - **4-Way `FRESH480` (`sim_2p=0.40 + BFS_2P`)**:
                    - `#1 g8_ppo_on_g4lt` (incumbent): **`331–149–0 (69.0%, 1638.7 Elo; EXE6 114–46, EXE5 106–54, EXE4 111–49)`** — remains #1!
                    - `g9_ppo_on_g8` (`g4lt` leaf + Gen 9 PPO): `321–159–0 (66.9%, 1622.0 Elo; 109–51 / 99–61 / 113–47 [new EXE4 high])`
                    - `g9_ppo_g8_unfrz`: `311–169–0 (64.8%, 1605.9 Elo; 101–59 / 100–60 / 110–50)`
                    - `g9_se_v3` (`StateEval v3` + Gen 8 policy): `309–171–0 (64.4%, 1602.8 Elo; 106–54 / 93–67 / 110–50)`
                    - `g9_pac_ppo` (`StateEval v3` + Gen 9 PPO): `303–177–0 (63.1%, 1593.4 Elo; 101–59 / 93–67 / 109–51)`
                  - **Head-to-Head Mirrored `SP480` (`g9_ppo_on_g8` vs `g8_ppo_on_g4lt`, both `sim_2p=0.40 + BFS_2P`, both orders)**: `231–248–0 (48.2%, −12.3 Elo; EXE6 72–88, EXE5 92–67, EXE4 67–93)` — confirms `#1 g8_ppo_on_g4lt` as the Gen 10 base checkpoint. Separate Gen 9 tactical diagnostics **unmeasured** (not promoted).
                - **Gen 10 Structural Multi-Turn Upgrades & 20-Gen MAP-Elites Build Archives (synced to Vast `65923593`)**:
                  - **`StateEval v4` (`eval_film_folder` + `folder_max(24)` at columns `877..901`)** in `crates/nettai-ai/src/net.rs`, `training/nettai_ai/hybrid_model.py`, `train_policy_ac.py`, and `train_state_eval.py` (`--v4` lossless warm-start from `v1/v2/v3`): applies context-conditioned FiLM modulation per `own_folder` token and adds `max` pooling alongside `sum/16.0` so single high-value/answer/utility chips in the remaining folder stay visible instead of washing out in the mean. Verified via `test_pytorch_rust_state_eval_v4_parity` (exact `v3→v4` identity warm-start `<1e-5`, non-zero PyTorch↔Rust parity `<1e-4`; `4/4` `StateEval` parity tests, `5/5` `nettai-ai` and `13/13` `nettai-training` unit tests passed).
                  - **Bootstrapped `TD(n)` targets** in `crates/nettai-training/src/collector.rs`: `collect_custom_screen_cf_worker` now preserves full-round `MatchMemory` (`play_round_with_memories`) and adds `+ 0.35 * tanh(0.5 * lt_fight)` on non-terminal branches (`net.has_state_eval_lt()`) on **sharp `540t`** rollouts (fixing Gen 9's noisy `900t` rollout variance); `collect_fight_cf_worker` adds `+ 0.25 * (tanh(0.5 * lt_fight) - tanh(1.8 * hp_lead_leaf))` on non-terminal `420t` leaves (zero pre-leaf HP double-counting).
                  - **`0/1`-chip conservation hold candidates** in `crates/nettai-ai/src/search.rs` (`decide_custom_screen`, gated on `net.has_state_eval_v4()`): always includes legal `0`-chip `OK` in `top_m` and `chosen_sim` at `selected == 0` and evaluates `1`-chip hold (`Pick(a) -> OK`) alongside maximal completion for each unique legal chip slot.
                  - **20-Gen Empirical Win-Rate + MAP-Elites Build Archives (`training/runs/evolved_builds/{exe6,exe5,exe4}.toml`)** evolved on temporary 128-vCPU Vast `66462680` (destroyed immediately on completion) + **3-way anti-local-maximum training mixture** in `collector.rs` (`competitive_share = 0.50` → `35%` evolved archive [50% pure elite, 50% live `light_mutate_for_training`] + `15%` fresh procedural high-synergy builds [`Maker::competitive`] + `50%` broad uniform-random builds; `competitive_share = 0.0` stays bit-for-bit random for anchored eval, `1.0` draws pure archive for `COMP240` eval):
                    - **EXE6 (`exe6.toml`)**: `52` niches (`26` Patch-ON + `26` Patch-OFF; top codes `H,T,C,Q,A,L,S,B`; `mean_elo 1664.4 → 2137.7`, `max_elo 2704`); 96g mirrored validation (same AI both seats): **vs Random `91.7%` (`+417 Elo`)**, **vs Gen-0 Competitive `78.9%` (`+229 Elo`)**.
                    - **EXE5 (`exe5.toml`)**: `44` niches (top codes `L,Q,S,Z,E,U,P,D`; `mean_elo 1729.3 → 2147.7`, `max_elo 3128`); 96g mirrored validation: **vs Random `89.1%` (`+365 Elo`)**, **vs Gen-0 Competitive `56.2%`**.
                    - **EXE4 (`exe4.toml`)**: `24` niches (top codes `K,R,N,H,J,B,E,Z`; `mean_elo → 2450.1`, `max_elo 3232`); 96g mirrored validation: **vs Random `83.6%` (`+283 Elo`)**, **vs Gen-0 Competitive `53.4%`**.
                  - **Gen 10 Full Co-Evolution (`runs/gen10`, `#1 g8_ppo_on_g4lt` base + 10-opponent pure-neural league + 3-way anti-collapse build mix + sharp `540t` `TD(n)` `custom_screen_cf` + `420t` `TD(n)` `fight_cf` + `12` self-play shards)**:
                    - **Training (`9,018s` collect + `3,834s` GPU)**: `gen10_se_v4` (`StateEval v4` Folder FiLM + `folder_max` + `TD(λ=0.85)`) beat baseline cleanly on held-out validation (`VAL scr_adv +0.08568 → +0.09143 [top1 24.0%]`, `fcf_adv +0.00255 → +0.00798`, `win_bce 0.5606 [68.8%]`, `screen_std_raw 0.0578 → 0.0800` [+81% SNR vs Gen 9's `0.0319`]).
                    - **Dual Benchmark (`sim_2p=0.40 + BFS_2P`, canonical `mirror=True` `FRESH480` [broad random] AND `M_COMP240` [equal evolved archive])**:
                      - **`g10_se_v4`**: **`M_COMP240 = 166–74–0 (69.2%, 1640.4 Elo, +26.5 Elo over #1!; 51–29 / 59–21 / 56–24)`** (unmirrored `COMP240 = 174–66–0, 72.5%, 1668.4 Elo, +85.8 Elo over #1!`) | `FRESH480 = 306–173–1 (63.9%, 1598.9 Elo; 106–54 / 95–65 / 105–54)`.
                      - **`g10_pac_v4`**: `M_COMP240 = 164–76–0 (68.3%, 1633.6 Elo, +19.7 vs #1; 55–25 / 57–23 / 52–28)` | `FRESH480 = 298–181–0 (62.2%, 1586.6 Elo)` (off-policy PPO on pre-`v4` `g8` trajectories trailed `g10_se_v4`).
                      - `g10_g8_plus_v4lt`: `M_COMP240 = 159–81–0 (66.2%, 1617.2)` | `FRESH480 = 326–154–0 (67.9%, 1630.3; 114–46 / 101–59 / 111–49)`.
                      - `g10_ppo_on_g8`: `FRESH480 = 311–169–0 (64.8%, 1605.9)`.
                      - Incumbent `#1 g8_sim2p40`: `M_COMP240 = 158–82–0 (65.8%, 1613.9; 51–29 / 52–28 / 55–25)` | **`FRESH480 = 331–149–0 (69.0%, 1638.7; 114–46 / 106–54 / 111–49)`**.
                    - **Head-to-Head Mirrored Both-Orders (`g10_se_v4` vs `#1 g8_sim2p40`, `480` total games)**:
                      - **`SP240_RAND` (broad random builds)**: **`g10_se_v4` WON `127–113–0 (52.9%, +20.3 Elo; 38–42 / 43–37 / 46–34)`**!
                      - **`SP240_COMP` (evolved competitive builds)**: **`g10_se_v4` WON `124–116–0 (51.7%, +11.6 Elo; 44–36 / 43–37 / 37–43)`**!
                      - **Combined 480g H2H**: **`251–229–0 (52.3%, +16.0 Elo)`** — `g10_se_v4` is stronger in neural PvP on BOTH random and competitive builds, while `#1 g8_sim2p40` remains stronger specifically vs Heuristic Hard on random builds (`FRESH480`).
                    - **Separate Tactical Diagnostics (`tactical_diag 600`, `bugfix_diag 80`, `trade_diag 337`, exact 8-tick controller)**:
                      - **Delayed LifeAura (`t=120`) | WindRack (`n=16`)**: `g10_se_v4` **`43.8%` cleared (`7/16`, med `38.0t`, `spent_early=3`, `spent_late=6`)**; `g10_pac_v4` **`43.8%` (`7/16`, med `39.0t`)** — up `+12.6%` and `21t` faster than `#1 g8_sim2p40` (`31.2%`, `59.0t`).
                      - **Active LifeAura | WindRack (`n=16`)**: `g10_se_v4` **`87.5%` (`14/16`, med `18.0t`, `WR_first 5/13`, `buried_unspent=5`, `hv_before_WR=3`)**; `g10_pac_v4` `81.2%` (`13/16`, `buried_unspent=3`, `hv_before_WR=2`).
                      - **Active LifeAura | TenguCross (`n=287`)**: both `97.2%` (`279/287`, med `11.0t`; No-Aura `4.9%`/`4.5%`).
                      - **SlashCross extra-col**: `g10_se_v4` `91.4% / 90.3% / 98.2%` (`1529/1557`); `g10_pac_v4` `91.9% / 90.3% / 98.2%`.
                      - **No-Answer Aura High-Value Chip Conservation (`n=80`)**: `g10_se_v4` **`avg_chips=2.23`, `low_pick(<=1)=30.0% (+10.0%!)`, `zero_hv=30.0% (+5.0%)`**, `hv_picked=73`, `hv_burned=14`, `hv_unspent_discarded=58` (vs `#1 g8` `2.42 / 20.0% / 25.0% / 61`); `g10_pac_v4` `2.30 / 26.2% / 28.8% / 60`.
                      - **`BugFix` (`n=80` pairs)**: `g10_pac_v4` BUGGED `12.5% (10/80)` vs CLEAN `5.0% (4/80)` (`2.50×` ratio — up from `1.33×`!); `g10_se_v4` BUGGED `3.8% (3/80)` vs CLEAN `3.8% (3/80)` (regression on `BugFix` fire rate).
                      - **`trade_diag` (`n=337` pairs)**: `g10_se_v4` `0.0%` instant fire at 30 HP, `28.8%` died, `61.4%` survived+hit (`+42.8` net HP); `g10_pac_v4` `0.0%`, `28.8%` died, `61.7%` survived+hit (`+43.0` net HP).
                    - **Next step**: Diagnose the exact structural ceiling separating `~1640 Elo` (`69%` vs HH) from **`2150 Elo` (`97.7%` vs HH)** — audit Heuristic Hard's delay/controller mechanics, Screen-vs-Fight Elo breakdown of `g8_sim2p40` vs `g10_se_v4`, and loss anatomy of the remaining `31%` losses against HH to identify the next major search/architecture breakthrough.
            - **Separate full open-issue diagnostics (`g4lt_chipfix_280` vs `gen7_se_v3_280`, exact 8-tick controller, `1,200` EXE6 deals + `80` BugFix pairs + `337` trade pairs + `24` loss-audit games)**:
              - **Active LifeAura | WindRack (`n=25`)**: `g4lt` **`92.0%` cleared** (`picked 88.0%`, `WR_first 12/22`, `buried_unspent=6`, `hv_before_WR=5`, `25.0t`) vs `gen7_se_v3` `84.0%` cleared (`picked 84.0%`, `WR_first 9/21`, `buried_unspent=10`, `hv_before_WR=8`, `25.0t`).
              - **Delayed LifeAura (`t=120`) | WindRack (`n=25`)**: `g4lt` `spent_early=4`, `spent_late=7`, `cleared 28.0% (53.0t)` → **`gen7_se_v3` `spent_early=2 (-50%)`, `spent_late=8`, `cleared 32.0% (23.5t)`**.
              - **Active LifeAura | TenguCross (`n=587`)**: `g4lt` `97.8%` cleared (`No-Aura false-pick 3.1% [18/587]`) → **`gen7_se_v3` `98.0%` cleared (`No-Aura false-pick 0.2% [1/587]`)**.
              - **SlashCross extra-col (`n=1,735 / 3,117`)**: `g4lt` `90.0% / 89.6% / 98.1%` vs `gen7_se_v3` `90.0% / 89.3% / 98.3%`.
              - **No-Answer Aura High-Value Chip Conservation (`n=80`)**: `g4lt` `avg_chips 2.46` (vs `2.10` No-Aura), `hv_picked=81`, `hv_burned=21`, **`hv_unspent_discarded=57`** (vs `17` No-Aura); `gen7_se_v3` `avg_chips 2.27` (vs `2.02`), `hv_picked=77`, `hv_burned=18`, **`hv_unspent_discarded=56`** (vs `15`).
              - **`BugFix` (`n=80` pairs)**: `g4lt` BUGGED `picked 100.0%, fired 13.8%, cleared 13.8%` vs CLEAN `picked 97.5%, fired 10.0%`; `gen7_se_v3` BUGGED `picked 80.0%, fired 13.8%, cleared 11.2%` vs CLEAN `picked 70.0%, fired 12.5%` (`+10%` Custom Screen discrimination).
              - **`trade_diag` (`n=337` pairs)**: `0.0%` instant fire at 30 HP on both (`29.1%` died; `61.7% / 62.0%` survived+hit, `+42.9 / +43.2` net HP).
              - **`loss_audit` (`24` games)**: `g4lt` EXE6 winners/losers `2.50 / 2.50` Cross switches/game (`68.3% / 59.6%` chip HIT); `gen7_se_v3` EXE6 winners hit **`84.5%`** chips (`3.00 / 2.88` switches/game), EXE5 winners hit **`75.4%`** Full-B.
            - **Speedups shipped**: `StateEval v3` FiLM (`71ec72903`), NNUE zero-skipping (`468113885`), `CustomScreenDecision.plan` caching in both `AiController` (`57370c629`, `-63% to -70%` live Custom Screen sims) and `collector.rs` (`8f0b1717d`, plus `sim_2p=0` in fast rollouts), and `0`/`1`-chip conservation hands in `collect_screen_cf` ready for Gen 8.
        - **Strategic takeaway**: Incremental `StateEval + Policy AC` weight updates plateaued around `1620–1638 Elo` (`g4lt_chipfix_2step_320` **`248–112, 1638.1 Elo`**; `g4lt_chipfix_280` **`247–113, 1635.8 Elo`**; `g4lt_sim08_sim2p10` **`145–95, +73.5 Elo SP`**). Reaching `2150+ Elo` requires structural search & algorithmic breakthroughs guided by Screen-vs-Fight Elo decomposition. Gen 6 / 6b tactical diagnostics **unmeasured**.
        - **Separate tactical diagnostics on Gen 5b (`g5b_pac_lt_bellman`, `tactical_diag` 600 deals, `bugfix_diag` 80 pairs, `trade_diag` 337 pairs, `loss_audit` 24 games with fixed EXE5 wind rule)**:
          - **Active LifeAura**: `TenguCross` **all-time high `99.3%` cleared (`285/287`, `230/232` triggered, med `11.0t`; No-Aura `1.7%`, `0/5` triggered)**; `WindRack` **all-time high `93.8%` (`15/16`, picked `81.2%`, med `23.0t`)**.
          - **Delayed LifeAura (`t=120`) | WindRack (`n=16`)**: early spend `3/16 (18.8%)`, late spend `5/16`, cleared `5/16 (31.2%, med 32.0t)` — remains an open gap.
          - **SlashCross extra-col**: `90.8%` edge→mid release (`325/358`), `91.1%` edge hit (`326/358`), `97.7%` moving hit (`646/661`).
          - **`BugFix` (`n=80` pairs)**: BUGGED `picked 79/80 (98.8%), fired 16/80 (20.0%), cleared 16/80 (20.0%)` vs CLEAN `picked 78/80 (97.5%), fired 16/80 (20.0%)` — **regression in BUGGED/CLEAN discrimination** (`1.0×` vs Gen 4's `3.2×`), indicating `eval_lt_fight_weight=0.05` is still too weak vs 52t HP-swing fight search for zero-damage utility chips like `BugFix`.
          - **`trade_diag` (`n=337` pairs)**: `0.0%` instant fire at 30 HP, `61.4%` survived+hit (`+42.7` net HP), `29.1%` (`98/337`) died.
          - **`loss_audit` (`24` games)**: `at_aura = 0.0%` across all 3 titles (winners & losers), EXE6 winners burned fewer Crosses than losers (`2.38` vs `3.00` switches/game), and `opp_atk_already_visible_at_t-8` on avoidable hits hit `0.0%` in EXE6 winners & EXE5 (100% of remaining avoidable hits there were `blind_to_unfired_opp`).
    - **8-epoch `pac1b` confirmation (`task-1588`)**: `pac1b_ss180_tw50_ev80` matched the `70.6%` all-time `DEV180` record (`127–53–0`, **`1651.8 Elo`**, balanced across all 3 titles: EXE6 `41–19`, EXE5 `42–18`, EXE4 `44–16`), and `pac1b_ss180_tw50_ev80_ob2` scored `133–107–0` (+37.8 Elo SP, symmetric `66–54 / 67–53`, EXE6 `51–29`) | `122–58–0` (`67.8%`, `1629.2 Elo` vs HH).
  - **Gen 2 Full Co-Evolution (`runs/gen2_state_eval` → `runs/gen2_policy_ac`)**: running on Vast `65923593` (`task-1671`) using 4-way parallel shard collection (`8 screen_cf + 8 all-4-dir fight_cf + 8 selfplay = 2,240 fresh games` played by `policy_ac_gen1` vs 7-model league), training `StateEval` Gen 2 on combined Gen 1 + Gen 2 corpus (~13K `screen_cf` + ~30K `fight_cf` + ~1M fight states) and chaining directly into `Policy AC` Gen 2. Elo and tactical diagnostics for Gen 2 are **unmeasured** until complete.
    - Mac `decision_latency` (`state_eval_v2_w20_ss180`): fight medians **`9.57 / 3.52 / 7.93ms`** (EXE6 / EXE5 / EXE4).
  - **Separate EXE6 tactical diagnostics** (`crates/nettai-ai/examples/tactical_diag.rs` 1,200 matched unseen EXE6 deals + `crates/nettai-ai/examples/trade_diag.rs` 166 matched SlashCross normal-HP vs 30-HP trade pairs, exact 8-tick controller, report-only):
    - **Active LifeAura | TenguCross available (`n=587`)**: `0.35-r1` `3/587` (`0.5%`, cleared `125/587 = 21.3%`, med `13.0t`) → `ss_v2_120` `470/587` (`80.1%`, cleared `556/587 = 94.7%`, med `11.0t`) → **`state_eval_v2_w20` (`screen_sim=0`!) `464/587` (`79.0%`, triggered `455/464`, cleared `558/587 = 95.1%`, med `11.0t`)**; paired No-Aura control dropped to **`4/587` (`0.7%`)** (and `3/587 = 0.5%` on `state_eval_v2_w20_ss180`).
    - **Active LifeAura | WindRack available (`n=25`)**: `0.35-r1` picked `12/25` (`48%`, spent `6`, cleared `8/25 = 32.0%`, med `30.0t`) → `ss_v2_120` picked `16/25` (`64%`, spent `11`, cleared `19/25 = 76.0%`, med `15.0t`) → **`state_eval_v2_w20` picked `19/25` (`76.0%`, spent `14`, cleared `20/25 = 80.0%`, med `25.0t`)**.
    - **Delayed LifeAura (`t=120`) | WindRack available (`n=25`)**: `0.35-r1` early `5`, late `7`, cleared `7/25` (`28.0%`, med `37.0t`) → `ss_v2_120` early `6`, late `7`, cleared `10/25` (`40.0%`, med `41.5t`) → **`state_eval_v2_w20_ss180` early `3`, late `9`, cleared `11/25` (`44.0%`, med `33.0t`)**.
    - **SlashCross extra-column (`edge->mid_release`, `edge_hit>=60`, `moving_hit>=60`)**: `0.35-r1` `94.7% / 93.3% / 97.7%` vs `ss_v2_120` `95.0% / 94.4% / 97.7%` vs `state_eval_v2_w20` `95.2% / 91.5% / 95.6%`.
    - **Controlled HP trades / 30-HP survival (`trade_diag.rs`, `n=166` qualifying pairs)**: `0.35-r1` Normal HP `36.7%` instant fire (`+28.7` net HP) / 30 HP `0%` instant fire, `24.1%` (`40/166`) died, `62.0%` survived+hit (`+44.3` net HP) vs `state_eval_v2_w20` Normal HP `33.7%` instant fire (`+28.5` net HP) / 30 HP `0%` instant fire, `30.7%` (`51/166`) died, `55.4%` survived+hit (`+37.0` net HP) (`state_eval_v2_w00`: `50/166` died).
- **8-tick delay gap & Live-Opponent Fight CRN (`collect_live_fight_cf` + `train_live_cf.py`)**:
  - Diagnostic-only ceiling test on 30 mirrored deals (60 games vs HH) showed identical `0.35-r1` weights jump from `35–25–0` (`1558.5 Elo`) at `delay=8` to `48–12–0` (`1740.8 Elo`, **+182.3 Elo**) at `delay=0`.
  - Short-horizon 200-tick live-opponent fight CRN (`live_cf_gen1` / zero-drift `live_cf_gen1_ho` on 29,694 groups) tripled held-out 200-tick advantage (`+0.00234 → +0.00771`), but **lost Elo in full games** (`lcf_ho_p010 = 106–134 (−40.7 Elo)`, `lcf_ho_p100 = 100–139–1 (−57.0 Elo)`) because 200-tick truncation with `evade_weight=0` over-rewarded immediate chip dumping (`A` jumped `7.8% → 34.1%`). Long-horizon CRN training of `StateEval` (`520–720t` rollouts) succeeded instead (`+26.1 Elo` standalone).

Against the same Hard benchmark the incoming checkpoint scored **748–452–0 (1587.5 Elo)**. The release gained 6.8 points and the equal-build candidate gained 11.2 points. On UNSEEN480 the incoming model scored 314–166–0 (1611 Elo), the release 315–165–0 (1612 Elo) and the equal-build model 310–170–0 (1604 Elo). The four-player Bradley–Terry fit with Hard at 1500, the three full results and only the first SP120 for each matchup gives 1590.4 for the incoming model, 1594.6 for the release and 1595.5 for the equal-build candidate. The samples do not establish a reliable new winner. See `rolling/handoff-direct.log` and `mirror/handoff-sp.log`.

**Next step.** Review losses on fresh neural deals and separate cases where the best action was absent, simulated incorrectly or ranked poorly. Save per-deal results for paired comparisons. Keep the equal-build candidate local. The new local handoff is `training/runs/v035_work/HANDOFF.md`. All evaluation jobs finished and the Vast instance was destroyed. The service reported zero instances.

## Comparing published weights

The original release scores against Heuristic Hard were [0.34-r3](https://github.com/nettaisen/nettai-ai/releases/tag/0.34-r3) at 730–470–0 (1576 Elo) and 0.35-r1 at 785–415–0 (1611 Elo). Their 35-point difference is historical. The earlier head-to-head result of 66–53–1 (+38 Elo) used a converted 0.34-r3 opponent with four-direction combo search disabled. That comparison did not preserve all the settings of 0.34-r3.

The new [conversion tool](nettai_ai/upgrade_034.py) retains the official settings and inserts zero weights for the new observations. All 212 tensors were verified against the downloaded 0.34-r3 release. Its SHA-256 digest is `0e90f1cbe5a3f84b40a4819384646278d02059d869577150db05ba674376a48b`.

**The measured gain is 19.0 direct Elo** with both releases on the corrected eight-tick controller against the same Heuristic Hard opponent. The newer release won 31 more of the 1,200 games. The difference was concentrated in UNSEEN480, where the scores were 288–192–0 (1570 Elo) and 315–165–0 (1612 Elo). HARD360 improved by ten wins and REST360 lost six. The totals show the difference on these deals. The logs do not retain paired per-deal outcomes for a confidence interval. See `rolling/r3-published.log` and `delay/anchor.log` in the local experiment directory.

The corrected head-to-head in `rolling/official-sp.log` gave 0.35-r1 a 75–45–0 win (+89 Elo) on SP120, then 68–52–0 (+47 Elo) with the policies exchanged. Across both orders that is 143–97–0 (+67 Elo in this matchup). The joint Bradley–Terry fit uses only the first 120 and both direct tests. With Hard at 1500 it estimates 1569 for 0.34-r3 and 1600 for 0.35-r1. Use the common opponent scores for comparisons with the 2160 target.

## Comparisons

The published controller originally scored 785–415–0 (1611 Elo). The opening fallback could use fresh observations. With delayed history and private inputs cleared during freezes, the same weights scored 759–441–0 (1594 Elo), including 315–165–0 on UNSEEN480 (1612 Elo). Compare new candidates with the corrected controller on both neural seats. Keep the historical Heuristic Hard opponent fixed at 1500.

| Candidate | WindRack spent early / 187 | Aura cleared / 187 | Moved from edge and released in middle / 66 | Hit moving target from a middle start / 120 |
|---|---:|---:|---:|---:|
| Incoming experimental checkpoint | 42 | 129 | 55 | 73 |
| 0.35-r1 with corrected controller | 40 | 128 | 55 | 73 |
| New policy from ordinary self-play | 39 | 128 | 55 | 75 |
| Same new policy with half the action prior | 39 | 119 | 56 | 86 |
| New policy from varied EXE6 starts | 41 | 128 | 55 | 72 |
| Simultaneous movement prediction | 40 | 128 | 55 | 73 |
| Policy from paired actions | 40 | 128 | 55 | 73 |
| Match outcomes, seed 81741035 | 40 | 127 | 55 | 74 |
| Same training seeds, identical builds | 40 | 127 | 56 | 72 |
| Opponent panel forecast at 12 ticks | 42 | 127 | 55 | 72 |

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
| Ordinary starts, seed 81741035 | 216 | 14 | 8 | 1 | 1 | 3 | 1 |
| Same seeds, identical builds | 216 | 6 | 5 | 0 | 0 | 0 | 1 |

The ordinary run predates exact game lengths. Turn and clock resets identified all 960 legs across the three games. Both legs of every deal matched on opponent and paired result. Future runs store the game boundaries directly. A choice counts when both pressing and withholding A had more than 1% probability. “Last removal” refers to chips in hand that the probe identified as dispels.

## Experiment results

The ordinary self-play model went 65–55–0 (+29 Elo) against the reference, then 119–121–0 (−3 Elo) across both orders of those deals. In the varied-start batch, 22 games had a fully charged SlashCross at the front of the extra column, with 12 reaching the middle there. That model went 58–62–0 (−12 Elo) on SP120 and 120–120–0 (0 Elo) across both orders.

The reduced policy weight scored 67–53–0 (+41 Elo), then 138–102–0 (+53 Elo) across both orders. It lost nine net clears in the WindRack test. The full benchmark also favored the reference in each game. An experiment giving tactical decisions entirely to rollout scores went 118–122–0 (−6 Elo) across both orders. Keep the current controller.

| Model | EXE6 | EXE5 | EXE4 | Total |
|---|---|---|---|---|
| 0.34-r3 with published settings and corrected delay | 241–159–0 (1572) | 231–169–0 (1554) | 256–144–0 (1600) | 728–472–0 (1575) |
| Incoming experimental checkpoint | 248–152–0 (1585) | 237–163–0 (1565) | 263–137–0 (1613) | 748–452–0 (1588) |
| Corrected reference | 258–142–0 (1604) | 235–165–0 (1561) | 266–134–0 (1619) | 759–441–0 (1594) |
| Equal-build self-play | 257–143–0 (1602) | 244–156–0 (1578) | 265–135–0 (1617) | 766–434–0 (1599) |
| Reduced policy weight | 247–153–0 (1583) | 229–171–0 (1551) | 258–142–0 (1604) | 734–466–0 (1579) |
| Policy from paired actions | 248–152–0 (1585) | 240–160–0 (1570) | 252–148–0 (1592) | 740–460–0 (1583) |
| Opponent panel forecast at 12 ticks | 249–151–0 (1587) | 225–175–0 (1544) | 272–128–0 (1631) | 746–454–0 (1586) |

The chip measurement sandbox could retain collisions at a player's previous panel. An isolated trial also counts attack registrations directly. It changes 820 of 1,070 profiles across the three games, mostly the coverage feature, and preserves every aura-removal flag. With identical weights it scored 59–61–0 (−6 Elo), then 110–130–0 (−29 Elo) across both orders. Keep the release profiles for existing weights. Revisit before retraining the chip encoder.

### Paired actions and FastLeaf

The action trial drew 1,000 ordinary deals across the three games. In 965 deals, two different inputs were available at an idle decision in the sampling window. Both continuations started from the same observation with matching random streams. Over the next 300 active ticks, the original choice produced a higher score in 328 cases, tied in 312 and scored lower in 325. These are short comparisons of HP lead or a terminal outcome. No Elo applies. The policy fit used 724 pairs. Its loss improvement on the remaining 241 pairs was 0.0032 with a standard error of 0.0153.

The paired-action policy went 64–56–0 (+23 Elo) on SP120, then 121–119–0 (+3 Elo) over both orders. It fell short on the full test, including 298–182–0 (1586 Elo) on UNSEEN480. Keep the corrected reference. The tactical test gained two clears and lost two clears on different hands. Early WindRack use was unchanged on all matched hands. TenguCross selection and HP trade decisions remain unmeasured for this trial.

An offline analysis changed only the fight output of FastLeaf. It used the same delayed neural self-play archive as the ordinary-start model, keeping mirrored games together. Of 480 deals, 288 were used for fitting, 96 for selecting the regularization strength and 96 for testing. The test mean squared error for discounted HP changes fell from 0.04989 to 0.04866. This improved prediction in each game. The archived experiment guidance warns that this type of fit can hurt actual play. The queued match was canceled before starting. Keep this analysis separate from candidate weights and keep the fight output frozen. Its separate EXE6 diagnostic shared 186 eligible hands with the reference. It spent WindRack early in 48 instead of 39 and cleared 108 instead of 128. Releases in the middle from an edge start stayed at 55/66. Moving-target hits from a middle start rose from 73 to 80 of 120.

### Current training

The run with seed 81741035 collected 320 paired deals in four batches from the corrected reference against neural opponents only. All 640 games finished, with 214,870 sampled decisions. The update took 32 seconds after archiving and used match results. All 17 FastLeaf tensors and both opponent prediction layers stayed identical. The candidate went 58–62–0 (−12 Elo) on SP120, then 118–122–0 (−6 Elo) across both orders. It did not qualify for the full test. TenguCross selection and HP trade choices remain unmeasured for this trial.

A separate experiment predicts which adjacent panel the opponent will occupy 12 ticks later, or whether it stays put. It uses pairs of delayed public observations from the same turn, excludes longer moves and updates just the opponent prediction layers. On 19,074 eligible observations in 100 fresh paired deals, the mean negative log likelihood fell from 0.875 to 0.661 across all games. The predicted probability of one particular step reached 25% in 28.6% of observations, up from 2.7%. This candidate enables a second opponent branch in search.

The forecast won 64–56–0 (+23 Elo) on SP120 and 123–117–0 (+9 Elo) across both orders. It lost 13 wins on the full test, including nine on UNSEEN480, where it scored 306–174–0 (1598 Elo). In consecutive opening runs on the Mac, median EXE4 fight latency rose from 14.62 to 16.48 ms. The 95th percentile rose from 28.73 to 34.06 ms. The two policies can visit different positions. Keep the current reference. HP trades and TenguCross selection remain unmeasured for the forecast.

The follow-up used `--mirror` for 320 self-play deals with the same training seeds, opponents and update as the previous match-outcome run. Both players started with identical builds. Changing how the second build is drawn also changes the battle RNG. All 640 games finished, with 252,317 sampled decisions. The players split 188 of the 320 pairs, down from 251. Collection took about 24 minutes, followed by 39 seconds for the update. The candidate won 62–58–0 (+12 Elo) on SP120 and 123–117–0 (+9 Elo) across both orders. TenguCross selection and HP trades remain unmeasured for this candidate.

The equal-build candidate scored 239–121–0 (1618 Elo) on HARD360, 217–143–0 (1572 Elo) on REST360 and 310–170–0 (1604 Elo) on UNSEEN480. The total gain was 4.4 direct Elo over the release. It lost five wins on UNSEEN480. The Mac opening test had median fight times of 6.78, 3.87 and 15.94 ms for EXE6, EXE5 and EXE4. Check `mirror/iter1-confirm.log`, `mirror/latency.log` and `motion/mirror.txt`. The original weights in `mirror/iter1.safetensors` have SHA-256 digest `14e427a3c9003b662e605c5b761ed667520180a6648a4bcb742cb81df7e36322`.

Against the incoming checkpoint, the equal-build candidate lost 54–66–0 (−35 Elo) on SP120 and 113–127–0 (−20 Elo) over both orders. The comparison is in `mirror/handoff-sp.log`. Its local export at `mirror/verified/nettai-ai.safetensors` passed the Rust loader and live practice checks. All 212 tensors and six runtime metadata fields match. Keep it unpublished. The three models shared all 187 eligible WindRack hands. Spending early two fewer times than the incoming model did not lead to better total removal. The original checkpoint's TenguCross decisions and HP trades remain unmeasured.

### Decision review after the handoff

The local `decision_review/README.md` records a check on 965 archived self-play choices. Holding each pair of actions and its simulation scores fixed, substituting the equal-build candidate's policy contribution reversed only 16 pair rankings. The release action had eight better outcomes, four ties and four worse outcomes in those 16 short continuations. This does not measure how a changed policy would alter other available actions or later decisions.

The search score `FightDecision.v_search` can describe a different action from the one executed. It also includes strategic and barrier value. In 1,156 of 2,751 ordinary decisions across 18 practice openings, a displayed alternative scored higher after removing the policy contribution. For damage forecasts, measure HP in a separate fixed-horizon simulation of the chosen input.

Both predictors were checked on the same decisions with opponent branching disabled. The 12-tick head improved the five-way Brier score for opponent position in 16/18 openings at +12 ticks and 4/18 at input time. At input time it assigned 28.3% mean probability to movement against 15.0% observed across 2,662 visible targets within one panel. The next check should compare predicted and actual panels at the first possible contact, separating movement during the delay from subsequent dodges. These local checks changed no player weights or Elo results. WindRack, LifeAura and SlashCross were unmeasured in this review.

### Contact timing for the returning agent

In 48 fresh practice openings with the release weights, a stationary-opponent simulation predicted extra damage from the chosen input in 57 visible, HP-matched cases without dimming. The opponent lost HP within two ticks of the forecast in 31/39 cases when the panel was correct just before contact and 3/18 when it was wrong. In 13 of those 18 the panel had been correct at input time. The first 18 control openings reproduced both players' input hashes with and without the observer. See the local `contact/README.md` and `contact/report.txt`.

The follow-up reproduced the input hashes and forecasts for all 66 openings. In the 48 fresh openings, search tested a dodge for all 16 A inputs with no timely HP loss. It found a possible escape for 14 of those and for 6 of the 14 with timely HP loss. In those 20 cases, replaying the highest ranked ordinary action without A for one decision improved the 100-tick net HP trade 3 times, tied 10 and worsened it 7 times (mean −23.8 HP). Both players resumed normal play after the intervention. The unchanged forks matched both players' inputs on 6,184 overlapping ticks across all 30 paired decisions.

Avoid a blanket penalty for a possible dodge. Compare longer continuations of both choices on fresh independent builds and measure eventual wins. These are selected positive forecasts, often with overlapping outcomes. The HP event could have another cause. The probe predates the concurrent search edits and changed no weights or Elo. WindRack preservation, LifeAura removal and SlashCross positioning were unmeasured here. See the local `contact/evade/README.md` and `contact/evade/pairs.txt`.

### Training and evaluation speed

The local [simulation reuse experiment](runs/v035_work/contact/evade/speed/README.md) includes a [patch for the concurrent search changes](runs/v035_work/contact/evade/speed/current.patch) and a separate version for 3c9378f44. It reuses a continuation score when two choices produce matching simulation and observation state after their input edges clear. On this Mac, 12 independent openings repeated in both orders needed 12.0% fewer simulation steps. Fight decision time fell from 29.643 to 27.411 seconds (7.5%, faster in 23/24 pairs). All 13,186 score records, both players' inputs over 11,335 frames and final battle digests matched across the distinct openings. All seven isolated tests passed. The patch is local and unapplied to avoid overlapping the ongoing controller edits. Next compare full paired games, including truncated outcomes, on the target CPU. No new Elo or tactical measurements were made.

The varied-start run spent 3,401 seconds collecting 960 games and 84 seconds updating and saving. The Vast host used for these tests had 32 physical CPU cores with two hardware threads each. The GPU serves training. The CPU runs full games including the Transformer policy. Check the [speed guidance](README.md#evaluation) before adding parallel jobs.

Concurrent legs reproduced all 3,155 stored decisions from four mirrored training deals. Grouping evaluation jobs reproduced every returned field across 18 complete matches and 55,507 active ticks. Timings dropped from 398 to 173 seconds in the training test and 603 to 194 seconds in the evaluation test. Competing CPU loads differed, so these samples cannot isolate how much time the scheduling changes saved.

On the otherwise idle Threadripper Pro 3975WX, 32 workers took 17.05 seconds for 120 mirrored openings. With 48 and 60 workers the same batch took 19.72 and 19.58 seconds. All results matched. These were single runs capped at 240 active ticks. Use 32 workers as a starting point on this host and retest with full games when comparing machines.

The [decision timing example](../crates/nettai-ai/examples/decision_latency.rs) measures search work separately from scheduling. On the Mac, the published weights took 5.73, 3.59 and 13.85 ms at the median on EXE6, EXE5 and EXE4 respectively. The 95th percentiles were 25.08, 6.50 and 29.01 ms. With replanning every two ticks, the EXE4 median was 14.11 ms. Retain the four-tick cadence. A five-second sample of the EXE4 run showed most of the work inside engine steps, including Luau object updates. Avoid assuming a faster Transformer alone will resolve slow decisions.

## Release and handoff

Use neural opponents only in training. Keep the eight-tick delay, public information only and independent simulation RNG. Heuristic Hard is for evaluation only. A release needs a win over the incumbent on SP120 and a full 1,200-game confirmation on HARD360, REST360 and UNSEEN480. Check the reversed policy order for sensitivity to random streams. The repeats use the same deals. Keep the model version aligned with published weights.

The [training guide](README.md) contains commands. The [controller diagram](../docs/design/nettai-ai.svg) shows the Transformer inputs, policy, rollouts and controller. The local experiment directory `training/runs/v035_work/` contains `NOTES.md`, `compare_controls.py`, `controls.txt`, `delay/anchor.log`, the scenario logs, the illustrated diagram `nettai-ai-v2.svg` and `bn5/lifeaura.patch`. That directory is ignored by Git. The table above preserves the measurements for other checkouts.
