import math

import numpy as np
import pytest
import torch

from nettai_ai.evaluate import CONFIRM, GAMES, SP, evaluate_groups, ratings, reciprocal_sp
from nettai_ai.hybrid_model import HybridModel, MODEL_SIZES, parse_hybrid_spec
from nettai_ai.paired_grpo import collect, draw_logprob, paired_returns, update, update_terminal
from nettai_ai.custom_screen_cf import center, check_seeds, fit, merge
from test_hybrid_model import _mock_csr_batch, _mock_raw_spec


def test_ratings_anchor_and_draws():
    fits = ratings([("a", "hard", 7, 1, 2), ("a", "b", 5, 5, 0)])
    assert fits["hard"] == 1500
    assert fits["a"] == pytest.approx(1500 + 400 * math.log10(4))
    assert fits["b"] == pytest.approx(fits["a"])
    with pytest.raises(ValueError):
        ratings([("a", "b", 5, 5, 0)])


def test_reciprocal_preserves_the_gate_and_cancels_player_order():
    calls = []

    class Pool:
        def duel_seeds(self, deals, a, b, seeds, mirror):
            assert (deals, seeds, mirror) == (10, SP, True)
            calls.append((a, b))
            return [dict(game=g, a_wins=15, b_wins=24, draws=1, truncated=0) for g in GAMES]

    a, b = dict(kind="hybrid", weights="a"), dict(kind="hybrid", weights="b")
    first, combined = reciprocal_sp(Pool(), a, b)
    assert calls == [(a, b), (b, a)]
    assert first == [45, 72, 3]
    assert combined == [117, 117, 6]


def test_pooled_suites_preserve_order_sizes_and_truncation_checks():
    class Pool:
        truncated = False

        def duel_groups(self, deals, candidate, opponent, groups, mirror):
            assert mirror and not any(swapped for _, swapped in groups)
            return [[dict(game=g, a_wins=deals * len(seeds), b_wins=deals * len(seeds),
                          draws=0, truncated=self.truncated and i == 2) for g in GAMES]
                    for i, (seeds, _) in enumerate(groups)]

    pool = Pool()
    suites = [(label, seeds, False) for label, seeds in CONFIRM]
    args = (pool, dict(kind="hybrid"), dict(kind="heuristic"), suites, 20)
    assert evaluate_groups(*args) == [[180, 180, 0], [180, 180, 0], [240, 240, 0]]
    pool.truncated = True
    with pytest.raises(RuntimeError, match="incomplete UNSEEN480"):
        evaluate_groups(*args)


@pytest.mark.parametrize("terminal", [False, True])
@pytest.mark.parametrize("mirror", [False, True])
def test_league_collection_uses_neural_opponents_and_complete_pairs(terminal, mirror):
    class Pool:
        completed = 14

        def collect_paired_selfplay(self, deals, learner, opponent, *, extra_opponents, **opts):
            assert deals == 7 and opts["delay"] == (8, 8) and opts["seed"] == 41
            assert opts["judged_cost"] == (0.0 if terminal else 0.75)
            assert opts["mirror"] is mirror
            assert len(extra_opponents) == 4
            for policy in [learner, opponent, *extra_opponents]:
                assert policy["kind"] == "hybrid"
                assert policy["overrides"]["delay"] == 8
            return {"stats": {"completed": self.completed}, "shard": np.arange(7) % 5}

    pool = Pool()
    league = ["first", "second", "third", "fourth"]
    options = {"mirror": True} if mirror else {}
    batch = collect(pool, "base", league, 41, 7, 4, terminal=terminal, **options)
    np.testing.assert_array_equal(batch["shard"], [0, 1, 2, 3, 4, 0, 1])
    pool.completed = 12
    with pytest.raises(RuntimeError, match="incomplete paired deals"):
        collect(pool, "base", league, 41, 7, 4, terminal=terminal, **options)


def test_screen_fit_is_within_group_and_calibrated():
    x = np.array([[2.], [11.], [1.], [12.]])
    group = np.array([0, 1, 0, 1])
    y = np.array([1., -1., -1., 1.])
    assert np.allclose(center(x, group).ravel(), y / 2)
    shard = x, y, group
    data = merge([shard, shard])
    assert len(np.unique(data[2])) == 4
    w, bias = fit(data, np.zeros(1), 1.)
    pred = x @ w + bias
    assert pred.std() == pytest.approx(0.059)
    assert pred.mean() == pytest.approx(0.)
    assert pred[0] > pred[2] and pred[3] > pred[1]


def test_screen_validation_cannot_reuse_a_training_seed(tmp_path):
    paths = [tmp_path / name for name in ("train.npz", "validation.npz")]
    for path in paths:
        np.savez(path, seed=123)
    with pytest.raises(ValueError, match="duplicate self-play seed"):
        check_seeds(paths)


def test_paired_update_freezes_leaf():
    import copy

    torch.manual_seed(123)
    raw = _mock_raw_spec()
    model = HybridModel(parse_hybrid_spec(raw), MODEL_SIZES["tiny"])
    anchor = copy.deepcopy(model).eval().requires_grad_(False)
    batch = _mock_csr_batch(raw, 8)
    batch.update(phase=np.ones(8), opp_action=np.arange(8, dtype=np.int8),
                 safe_fight_mask=np.full(8, 3, dtype=np.uint32),
                 pi_fight=np.eye(20)[np.arange(8) % 2], hp_delta=np.zeros(8, dtype=np.float32),
                 outcome=np.tile(np.array([-1., 1.], dtype=np.float32), 4))
    update(model, anchor, batch, 12, epochs=1, size=4)
    assert not torch.equal(model.fight2.weight, anchor.fight2.weight)
    for key, tensor in model.state_dict().items():
        if key.startswith("fl_"):
            assert torch.equal(tensor, anchor.state_dict()[key])


def test_other_leg_reduces_variance_without_erasing_splits():
    # Each coefficient uses only the other shard. In the second shard results
    # are independent, so the first shard's two split results survive intact.
    leg = torch.tensor([1., -1., 1., 1., -1., -1.])
    other = torch.tensor([-1., 1., 1., -1., 1., -1.])
    shard = torch.tensor([0, 0, 1, 1, 1, 1])
    result = paired_returns(leg, (leg + other) / 2, shard)
    torch.testing.assert_close(result, torch.tensor([1., -1., 2., 0., 0., -2.]))


def test_search_draw_logprob_matches_recomputed_q_distribution():
    old = torch.tensor([[0.4, 0.6, 1.3]])
    new = torch.tensor([[0.9, 0.5, 2.0]], requires_grad=True)
    leaf = torch.tensor([[0.25, 0.24, -torch.inf]])
    action = torch.tensor([1])
    prior, temperature = 0.01, 0.012
    scores = (leaf + prior * old.log_softmax(1)) / temperature
    scale = torch.tensor([[prior / temperature]])
    lp = draw_logprob(scores - scores.amax(1), action, scale, new, old)
    expected = ((leaf + prior * new.log_softmax(1)) / temperature).log_softmax(1)[:, 1]
    torch.testing.assert_close(lp, expected)
    lp.sum().backward()
    assert new.grad[0, 1] > 0 and new.grad[0, 2] == 0


def test_terminal_update_trains_tactical_draws_without_hp_targets():
    torch.manual_seed(42)
    raw = _mock_raw_spec()
    model = HybridModel(parse_hybrid_spec(raw), MODEL_SIZES["tiny"])
    before = {key: p.clone() for key, p in model.state_dict().items()}
    batch = _mock_csr_batch(raw, 8)
    draws = np.full((8, 20), -np.inf, dtype=np.float32)
    draws[:, :2] = 0
    result = np.tile([1., -1.], 4)
    batch.update(phase=np.ones(8), draw_action=np.arange(8) % 2, draw_logits=draws,
                 draw_scale=np.ones(8), safe_fight_mask=np.zeros(8, dtype=np.uint32),
                 shard=np.repeat([0, 1], 4), leg_result=result, outcome=result)
    update_terminal(model, batch, 41, epochs=1, size=4)
    assert not torch.equal(model.fight2.weight, before["fight2.weight"])
    for key, tensor in model.state_dict().items():
        if key.startswith(("fl_", "opp")):
            assert torch.equal(tensor, before[key])


def test_benchmark_reuses_the_same_workload_without_counting_a_cutoff_as_a_draw():
    from nettai_ai.benchmark import benchmark

    calls = []

    class Pool:
        def __init__(self, games, threads, max_fight_ticks):
            assert games == GAMES and max_fight_ticks == 240
            self.threads = threads

        def duel(self, deals, a, b, seed, mirror):
            assert a == b and a["overrides"]["delay"] == 8 and mirror
            calls.append((self.threads, seed))
            return [dict(game=g, a_wins=0, b_wins=0, draws=0, truncated=deals * 2) for g in GAMES]

    assert set(benchmark(Pool, "base", [1, 4], 3, 240, 2, 100)) == {1, 4}
    assert calls == [(n, seed) for n in (1, 4) for seed in (103, 100, 100)]
