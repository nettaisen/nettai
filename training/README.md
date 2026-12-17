# Training the Nettai opponent

See the [AI checklist and latest measurements](AI_PROGRESS.md) for the open gameplay requests and the current rating reference.

The controller runs a Rust implementation of the model in `crates/nettai-ai`. Python trains and evaluates the weights through the `nettai_gym` bridge. The [Gen 5b Hard controller map](../docs/design/nettai-decision-map.svg) shows how the Transformer proposes choices, the battle engine tests them and StateEval scores the results. Follow either the Custom Screen or fight path back to `AiController`.

## Setup

Use a checkout with the game content submodules. The headless simulator uses the battle definitions without a graphics or audio pack. From the repository root, run

```sh
cd training
uv sync
uv run maturin develop --release --uv --manifest-path bridge/Cargo.toml
uv run --no-sync pytest -q
```

Rebuild the bridge after changing the engine or observation layout. Use `--no-sync` after building to keep the local extension installed. On a fresh Ubuntu training machine, `training/cloud/setup_hybrid.sh` handles the build and checks the Python and Rust model outputs.

## Paired self-play

Start with safetensors files matching the bridge's observation hash. In the examples, `BASE` is the incumbent and `OLDER` is an earlier neural checkpoint on the same observation layout. Use a fresh output directory.

```sh
uv run --no-sync python -m nettai_ai.paired_grpo "$BASE" runs/league \
  --league "$OLDER" --threads 16 --deals 320 --iterations 3 --terminal
```

Each deal runs twice with the same builds and the learner in opposite seats. Both agents play with an eight-tick delay. Workers can run the two games concurrently. The collector rejoins them in seat order before calculating paired outcomes. Each opponent keeps its own sequence of seeds so a single matchup can be reproduced separately. A rejected iteration restarts from the incumbent. The league uses neural opponents only. The separate `hybrid_train` bootstrap workflow can use scripted opponents.

By default the two players have independently drawn builds. Pass `--mirror` to give them the same build, as in the rating suites. Both modes still exchange seats. With identical training seeds the first build matches across modes, but drawing a second build changes the subsequent battle RNG. The exposure report records which mode was used.

After each custom screen, the neural controller predicts the turn opening from the first turn banner frame. It clears the opponent's hand and inputs, replaces the random streams and simulates the banner with neutral buttons. If that frame is too recent or absent, it waits. Once fight observations are old enough it uses the exact delayed frame and replays its own inputs. The live worker can schedule its first decision during the banner once the snapshot is old enough. It sends that decision on the first fight tick. Later decisions use the delay measured at the tick when the buttons are due. The benchmark keeps the historical Heuristic Hard controller fixed.

With `--terminal`, the trainer uses the final match result for both tactical and neutral decisions. The collector records the sampled action and its distribution before the controller can override it with a command sequence. The optimizer holds the simulated outcomes fixed and updates the policy's contribution to that distribution. It estimates how much the other leg explains the result using separate seeds. This lets a split deal contribute evidence about each game's decisions.

Without `--terminal`, the trainer updates neutral decisions using a paired outcome and discounted HP changes, with an auxiliary opponent prediction loss. The HP target tracks changes in the difference between both players' remaining HP fractions over the next 300 active ticks, including a finishing hit. Each successive change gets 0.992 times the previous weight. Both modes freeze FastLeaf.

If a training game is interrupted by a simulator limit or error, the collector drops both legs. It tries up to three fresh deals against the same opponent and reports any discarded games. An incomplete batch stops the update. Evaluation always uses the original deals.

Each league iteration writes `iterN.exposure.json` alongside its checkpoint. Each pair counts distinct games and sampled decisions in the incumbent's EXE6 self-play data. The report checks WindRack, visible 200-threshold auras, TenguCross and charged SlashCross positions. “A optional” means the sampled distribution assigned more than 1% each to pressing and withholding A. “Last dispel” counts chips identified by the removal probe in the current hand. Other ways to clear the aura can still exist. Only a later observation in the same game counts as a later aura. These counts measure training opportunities. Use the [separate gameplay comparisons](AI_PROGRESS.md) to judge how the resulting policy plays.

On CUDA, the trainer reuses sparse observations on the GPU across epochs when the data and lookup tables fit within half of the free memory. Larger collections use the same minibatch packing as CPU training. The cache lasts for one policy update.

## Custom Screen

```sh
uv run --no-sync python -m nettai_ai.custom_screen_cf "$BASE" runs/screen.safetensors \
  runs/first.npz runs/second.npz runs/validation.npz --collect 310000 --threads 16
```

The collector tries alternative hands with the same random stream. The model sees its own new form after the turn-start sequence and the opponent's pre-screen form. Each branch plays out against the real hidden choice to estimate the return. Only the FastLeaf screen output is fitted. The last file is reserved for validation. The trainer writes weights only when the chosen hands improve on that seed.

## Evaluation

```sh
uv run --no-sync python -m nettai_ai.evaluate "$CANDIDATE" \
  --against "$BASE" --both-orders --threads 16
```

To compare a 0.34 release with the current controller, first run `uv run --no-sync python -m nettai_ai.upgrade_034 "$OLD_WEIGHTS" "$BASE"` with a new output path. This gives the extra observation columns zero weight while preserving the original search settings, including `combo_4way`. Both policies then use the current simulator and delay rules. Record that distinction when comparing scores with historical releases.

The first comparison uses 120 mirrored games across EXE6, EXE5 and EXE4. Swapping policies again with `--both-orders` checks whether the random streams favor one ordering. The repeated deals are dependent. Use `--suite sp` to stop after the head-to-head comparison.

With the current bridge, both player orders share one work queue. After the candidate wins, a separate queue interleaves all three confirmation suites. Each suite keeps its own seeds, game counts and scores. Rebuild the bridge to enable this. Older builds run the groups in sequence.

The CPU runs the battle engine, search and per-move neural inference. CUDA handles the model update. On a dedicated training host, build the release bridge with `RUSTFLAGS="-C target-cpu=native"` for that host. Budget `--threads` across concurrent jobs and measure completed games per second on fixed deals. Start with one worker per physical core and compare with the logical CPU count. Keep a single job's worker count within the available CPU quota.

For example, on a 32-core host with 60 CPU threads available, run the following on an otherwise idle machine. Supply the current hourly price to compare rental costs.

```sh
uv run --no-sync python -m nettai_ai.benchmark "$BASE" --threads 32 48 60 --hourly 0.56
```

The benchmark times a fixed batch of 120 mirrored game openings with a 240-tick cap. Unfinished rounds are expected. It never produces Elo or training samples. Use `--repeats 3` for a median, or `--ticks 72000` to compare full games. Compare hosts with identical weights, content, seeds and limits. The cloud setup script enables native CPU instructions by default when `RUSTFLAGS` is unset.

The full evaluation plays 360 HARD, 360 REST and 480 held-out games against Heuristic Hard. Artificial tick limits invalidate a score. Report wins, losses and draws with the rating. Heuristic Hard anchors the ladder at 1500. A head-to-head Elo difference describes one matchup. Use `nettai_ai.evaluate.ratings` for a joint fit across opponents, counting each result once.

To check practice search latency with a release build, run this from the repository root with an absolute path to the weights.

```sh
NETTAI_CONTENT="$PWD/content" NETTAI_AI_WEIGHTS="$BASE" cargo run --release -p nettai-ai --features live --example decision_latency
```

This uses both sides of three fixed openings per game. It reports the controller’s recorded thinking times for up to 300 active ticks per opening. It runs inline, so the timings exclude queue waits, rendering and pacing. The sample covers decisions that publish telemetry.

Set `NETTAI_AI_WEIGHTS` to an exported file to test it locally. The publishing tool runs the Rust loading and live battle checks before creating a release with `--release`.
