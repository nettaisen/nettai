"""Report opportunities in EXE6 self-play. Never supply actions or rewards."""

import numpy as np


def exposure(batch, game_index):
    """Count recorded decisions and distinct legs for each public situation.

    Only sampled fight observations are available. A later aura in this report
    must actually appear in another sample from the same leg.
    """
    import nettai_gym

    spec = nettai_gym.hybrid_spec()
    lengths = batch["leg_lengths"].astype(np.int64)
    n = len(batch["phase"])
    if len(lengths) != batch["stats"]["completed"] or lengths.sum() != n:
        raise ValueError("incomplete paired leg lengths")
    ends = np.cumsum(lengths)
    sampled = (batch["phase"] == 1) & (batch["game"] == game_index)
    trainable = sampled & (batch["draw_scale"] > 0)

    def feature(group, field, index=0):
        start = 0
        for name, width in spec["sets"][group]["features"]:
            if name == field:
                if not 0 <= index < width:
                    raise ValueError(f"missing {field}[{index}]")
                return batch["x"][group][:, start + index]
            start += width
        raise ValueError(f"missing {group}.{field}")

    def count(group, mask):
        # Reduce only matching tokens. Empty rows may share the same offset.
        rows = np.searchsorted(batch["offsets"][group][1:], np.flatnonzero(mask), side="right")
        return np.bincount(rows, minlength=n)

    def current(group, name):
        ids = nettai_gym.name_ids(name)
        matches = (batch["ids"][group][:, :2] == ids).all(axis=1)
        return count(group, matches & (batch["pos"][group] == 0)) > 0

    opponent = feature("objects", "player", 1) > 0
    visible = count("objects", opponent) > 0
    aura = count("objects", opponent & (feature("objects", "barrier", 2) == 1)) > 0
    # A threshold of 200 is encoded as 1.0. Ignore ordinary HP barriers.
    last = np.full(len(lengths), -1)
    seen = np.flatnonzero(sampled & aura)
    np.maximum.at(last, np.searchsorted(ends, seen, side="right"), seen)
    later = np.arange(n) < np.repeat(last, lengths)

    rack = current("chips", "wind_racket")
    hand = feature("chips", "role") > 0
    dispel = feature("chips", "probe", 24) > 0
    only = rack & (count("chips", hand & dispel) == 1)
    before = only & visible & ~aura
    slash = current("forms", "slash_cross")
    tengu = current("forms", "tengu_cross")
    fourth = np.rint(feature("panels", "place") * 5) == 3
    extra = count("panels", fourth & (feature("panels", "owner") > 0)) == 3
    full = (feature("general", "own_charge", 2) > 0) & (feature("general", "own_charge", 5) > 0)
    front = (feature("objects", "player") > 0) & (np.rint(feature("objects", "panel") * 7) == 4)
    middle = np.rint(feature("objects", "panel", 1) * 4) == 2
    ready = slash & extra & full & (count("objects", front) > 0)

    # Fight actions encode direction, A and B. Draw logits are max-shifted.
    # A draw is a proposed input. It need not trigger the actual chip.
    choice = np.zeros(n, dtype=bool)
    rows = np.flatnonzero(trainable & rack)
    weights = np.exp(batch["draw_logits"][rows])
    a = weights[:, np.arange(weights.shape[1]) & 2 != 0].sum(axis=1) / weights.sum(axis=1)
    choice[rows] = (a > 0.01) & (a < 0.99)
    masks = {
        "sampled": trainable,
        "WindRack next": rack,
        "WindRack vs aura": rack & aura,
        "last dispel, A optional": before & choice,
        "same, aura later": before & choice & later,
        "TenguCross vs aura": tengu & aura,
        "SlashCross + column": slash & extra,
        "charged at front": ready,
        "charged at front middle": ready & (count("objects", front & middle) > 0),
    }
    result = {}
    for label, mask in masks.items():
        rows = np.flatnonzero(trainable & mask)
        legs = np.searchsorted(ends, rows, side="right")
        result[label] = (len(np.unique(legs)), len(rows))
    return result
