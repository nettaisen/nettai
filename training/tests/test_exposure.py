import numpy as np
import pytest

from nettai_ai.exposure import exposure


def test_matched_hand_and_territory_across_legs():
    gym = pytest.importorskip("nettai_gym")
    sets = gym.hybrid_spec()["sets"]
    # The first leg ends with an early choice. The second has no samples.
    # Only the last leg has a choice followed by an aura in that same game.
    n = 5
    batch = dict(leg_lengths=np.array([1, 0, 1, 3]), stats=dict(completed=4),
                 game=np.zeros(n), phase=np.ones(n), draw_scale=np.ones(n),
                 draw_logits=np.zeros((n, 20)), offsets={}, ids={}, pos={}, x={})
    for name, size in [("general", 1), ("objects", 2), ("panels", 3), ("chips", 2), ("forms", 1)]:
        batch["offsets"][name] = np.arange(n + 1) * size
        batch["pos"][name] = np.tile(np.arange(size), n)
        batch["ids"][name] = np.zeros((n * size, sets[name]["ids"]), dtype=int)
        batch["x"][name] = np.zeros((n * size, sets[name]["width"]))

    x = batch["x"]
    batch["ids"]["chips"][::2] = gym.name_ids("wind_racket")
    x["chips"][::2, [0, -1]] = 1
    # A previously used chip has a dispel flag but isn't in hand.
    x["chips"][1::2, -1] = 1
    batch["pos"]["chips"][1::2] = 6
    x["objects"][::2, 11:15] = [1, 0, 4 / 7, 2 / 4]
    x["objects"][1::2, 12] = 1
    x["objects"][[3, 9], 101] = 1
    x["objects"][1, 100] = 1  # HP barrier, no threshold
    batch["ids"]["forms"][1] = gym.name_ids("tengu_cross")
    batch["ids"]["forms"][2:4] = gym.name_ids("slash_cross")
    x["panels"][:, 0] = 3 / 5
    x["panels"][:, 14] = 1
    x["panels"][6, 14] = 0  # one panel missing
    x["general"][:, [23, 26]] = 1
    report = exposure(batch, 0)
    assert report["WindRack vs aura"] == (2, 2)
    assert report["last dispel, A optional"] == (2, 3)
    assert report["same, aura later"] == (1, 2)
    assert report["TenguCross vs aura"] == (1, 1)
    assert report["SlashCross + column"] == (1, 1)
    assert report["charged at front middle"] == (1, 1)
    assert exposure(batch, 1)["sampled"] == (0, 0)
    batch["leg_lengths"][0] = 0
    with pytest.raises(ValueError, match="leg lengths"):
        exposure(batch, 0)
